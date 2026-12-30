//! A test app that misbehaves on request. The first argument is the mode.
//!
//! `good` draws one colour, changes it for each WHEEL and KEY down, and on CLOSE
//! adds 1 to `$HOME/counter`. `crash` aborts on WELCOME. `freeze` never reads.
//! `badmsg`, `reuse` and `badbuffer` misbehave on WELCOME; `early` and
//! `badversion` misbehave at once. `nohello` sends nothing. `fork` leaves a
//! sleeping child, whose id is in `$HOME/child`.
//!
//! `sound` does as `good` does, and writes a quiet 440 Hz tone to the pipe
//! named by `MOGRIX_SOUND_FD` until Select, then zeros until Select again.
//!
//! `reads` does as `good` does, and looks at the SD card: it lists the top,
//! opens the first 40 files and holds them until the card goes. What it sees is
//! in `$HOME/card`. `keeps` is the same but never lets go of a card.
//!
//! `near` does as `good` does, sends the other arguments to the socket for what
//! is near, a message each, and writes what it is told there to `$HOME/near`.
//!
//! `report` writes what it was started with to `$HOME/report`, puts 1, 2, 3 at
//! the start of buffer 0, sends HELLO and exits 0. If it was handed a document,
//! what is still to be read of it goes to `$HOME/document`.
//!
//! `calls` asks the kernel for what an app may not have, writes what it was
//! answered, 0 or the error's number, to `$HOME/calls`, and exits 0.
//!
//! Every mode but `freeze` appends each host message to `$HOME/messages`. All
//! but `freeze` and `crash` exit 0 on CLOSE; all but `freeze`, `crash` and
//! `fork` also exit 0 when the socket closes.

use mogrix_apphost::files::MAX_MESSAGE;
use mogrix_apphost::proto::{FromApp, ToApp};
use mogrix_apphost::sys::{
    fork_sleeper, inherited_fd, receive_with_files, wait_readable, AppSocket, SharedMemory,
};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::f64::consts::TAU;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

const BUFFER_BYTES: usize = 480 * 360 * 4;
const SOUND_RATE: u32 = 44100;
const TONE_HZ: u32 = 440;
/// A tenth of full scale: -20 dBFS.
const TONE_PEAK: f64 = 3277.0;
/// How many files `reads` has open at once.
const FILES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Good,
    Crash,
    Freeze,
    BadMessage,
    NoHello,
    Fork,
    Reuse,
    Early,
    BadBuffer,
    BadVersion,
    Report,
    Sound,
    Reads,
    Keeps,
    Near,
    Calls,
}

impl Mode {
    fn parse(name: &str) -> Option<Mode> {
        Some(match name {
            "good" => Mode::Good,
            "crash" => Mode::Crash,
            "freeze" => Mode::Freeze,
            "badmsg" => Mode::BadMessage,
            "nohello" => Mode::NoHello,
            "fork" => Mode::Fork,
            "reuse" => Mode::Reuse,
            "early" => Mode::Early,
            "badbuffer" => Mode::BadBuffer,
            "badversion" => Mode::BadVersion,
            "report" => Mode::Report,
            "sound" => Mode::Sound,
            "reads" => Mode::Reads,
            "keeps" => Mode::Keeps,
            "near" => Mode::Near,
            "calls" => Mode::Calls,
            _ => return None,
        })
    }
}

/// The screen of the `good` mode.
struct Screen {
    memory: SharedMemory,
    /// Which buffers the app may draw in.
    owned: [bool; 2],
    welcomed: bool,
    visible: bool,
    /// The colour has changed since the last frame.
    dirty: bool,
    shade: i32,
}

impl Screen {
    fn new(memory: SharedMemory) -> Screen {
        Screen {
            memory,
            owned: [true; 2],
            welcomed: false,
            visible: true,
            dirty: true,
            shade: 0,
        }
    }

    fn change(&mut self, by: i32) {
        self.shade = self.shade.wrapping_add(by);
        self.dirty = true;
    }

    /// Sends a frame if there is something to show and a buffer to draw it in.
    fn draw(&mut self, socket: &AppSocket) -> io::Result<()> {
        if !(self.welcomed && self.visible && self.dirty) {
            return Ok(());
        }
        let Some(buffer) = self.owned.iter().position(|&owned| owned) else {
            return Ok(());
        };
        // Odd factors, so that each of 256 shades has its own colour.
        let low = self.shade.to_le_bytes()[0];
        let colour = [low.wrapping_mul(53), low.wrapping_mul(97), 128, 255];
        let pixels = colour.repeat(BUFFER_BYTES / 4);
        self.memory.copy_in(buffer * BUFFER_BYTES, &pixels)?;
        self.owned[buffer] = false;
        self.dirty = false;
        let buffer = u16::from(buffer != 0);
        socket.send(&FromApp::Frame { buffer }.encode())
    }
}

fn log_line(message: ToApp) -> String {
    match message {
        ToApp::Welcome => "WELCOME 1".to_owned(),
        ToApp::Release { buffer } => format!("RELEASE {buffer}"),
        ToApp::Key { key, down } => format!("KEY {key} {}", u8::from(down)),
        ToApp::Wheel { clicks } => format!("WHEEL {clicks}"),
        ToApp::Close => "CLOSE".to_owned(),
        ToApp::Visible { visible } => format!("VISIBLE {}", u8::from(visible)),
        ToApp::Quiet => "QUIET".to_owned(),
    }
}

/// Adds 1 to the number in `$HOME/counter`, which is 0 if there is no file.
fn count_a_close(home: &Path) -> io::Result<()> {
    let path = home.join("counter");
    let old = match fs::read_to_string(&path) {
        Ok(text) => text.parse::<u64>().map_err(io::Error::other)?,
        Err(error) if error.kind() == ErrorKind::NotFound => 0,
        Err(error) => return Err(error),
    };
    let new = old
        .checked_add(1)
        .ok_or_else(|| io::Error::other("the counter is full"))?;
    fs::write(path, new.to_string())
}

/// The environment, open files, ids, limits and process flags, one to a line.
fn describe_process() -> io::Result<String> {
    let mut lines = Vec::new();
    for (name, value) in std::env::vars_os() {
        lines.push(format!("env {}={}", name.display(), value.display()));
    }

    // The listing has a file open too: the one that is this folder.
    let listing = PathBuf::from(format!("/proc/{}/fd", std::process::id()));
    for entry in fs::read_dir("/proc/self/fd")? {
        let entry = entry?;
        let target = fs::read_link(entry.path())?;
        if target != listing {
            let number = entry.file_name();
            lines.push(format!("fd {} {}", number.display(), target.display()));
        }
    }

    let stat = fs::read_to_string("/proc/self/stat")?;
    let group = stat
        .rsplit_once(") ")
        .and_then(|(_, rest)| rest.split(' ').nth(2))
        .ok_or_else(|| io::Error::other("no group in /proc/self/stat"))?;
    lines.push(format!("pid {}", std::process::id()));
    lines.push(format!("group {group}"));

    let limits = fs::read_to_string("/proc/self/limits")?;
    for (name, title) in [
        ("nofile", "Max open files"),
        ("core", "Max core file size"),
        ("nproc", "Max processes"),
    ] {
        let mut values = limits
            .lines()
            .find_map(|line| line.strip_prefix(title))
            .ok_or_else(|| io::Error::other(format!("no limit {title}")))?
            .split_whitespace();
        let (soft, hard) = (values.next(), values.next());
        let (Some(soft), Some(hard)) = (soft, hard) else {
            return Err(io::Error::other(format!("no values for {title}")));
        };
        lines.push(format!("limit {name} {soft} {hard}"));
    }

    for line in fs::read_to_string("/proc/self/status")?.lines() {
        if let Some((name @ ("NoNewPrivs" | "SigIgn" | "SigBlk"), value)) = line.split_once(':') {
            lines.push(format!("{name} {}", value.trim()));
        }
    }
    Ok(lines.join("\n") + "\n")
}

fn report() -> io::Result<()> {
    // Before anything here opens another file.
    let text = describe_process()?;
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    let home = Path::new(&home);
    if std::env::var_os("MOGRIX_DOCUMENT_FD").is_some() {
        let mut document = File::from(inherited_fd("MOGRIX_DOCUMENT_FD")?);
        io::copy(&mut document, &mut File::create(home.join("document"))?)?;
    }
    fs::write(home.join("report"), text)?;
    let socket = AppSocket::new(inherited_fd("MOGRIX_HOST_FD")?);
    let mut memory = SharedMemory::open(inherited_fd("MOGRIX_FB_FD")?, 2 * BUFFER_BYTES)?;
    memory.copy_in(0, &[1, 2, 3])?;
    socket.send(&FromApp::Hello { version: 1 }.encode())
}

fn sleep_for_ever() -> ! {
    loop {
        thread::park();
    }
}

/// Writes S16LE stereo for as long as the pipe is read: the tone, or zeros
/// while `silent` is set. A write blocks while the pipe is full.
fn play(mut pipe: File, silent: &AtomicBool) -> io::Result<()> {
    // One second holds a whole number of waves, so it joins up with itself.
    let second: Vec<u8> = (0..SOUND_RATE)
        .flat_map(|n| {
            let turns = f64::from(n * TONE_HZ % SOUND_RATE) / f64::from(SOUND_RATE);
            let sample = (turns * TAU).sin() * TONE_PEAK;
            let [low, high] = (sample.round() as i16).to_le_bytes();
            [low, high, low, high]
        })
        .collect();
    let zeros = [0; 4096];
    loop {
        for tone in second.chunks(zeros.len()) {
            let chunk = if silent.load(Ordering::Relaxed) {
                zeros.get(..tone.len()).unwrap_or_default()
            } else {
                tone
            };
            pipe.write_all(chunk)?;
        }
    }
}

/// Starts playing on a thread of its own, which the process ends with. It is
/// never waited for, as it can be blocked for ever.
fn start_sound() -> io::Result<Arc<AtomicBool>> {
    let pipe = File::from(inherited_fd("MOGRIX_SOUND_FD")?);
    let silent = Arc::new(AtomicBool::new(false));
    let theirs = Arc::clone(&silent);
    thread::Builder::new().spawn(move || {
        // A Rust program ignores SIGPIPE, so a host that has stopped reading
        // is an error here, and the app goes on without sound.
        if let Err(error) = play(pipe, &theirs) {
            eprintln!("mogrix-testapp: sound: {error}");
        }
    })?;
    Ok(silent)
}

/// The app's side of the SD card.
struct CardReader {
    socket: OwnedFd,
    log: File,
    asked: u64,
    /// What was told while an answer was waited for.
    told: VecDeque<String>,
}

impl CardReader {
    /// The next message, and the file that came with it.
    fn receive(&self) -> io::Result<(Value, Option<File>)> {
        wait_readable(&[Some(self.socket.as_fd())], None)?;
        let mut bytes = vec![0; MAX_MESSAGE];
        let packet = receive_with_files(self.socket.as_fd(), &mut bytes)?
            .ok_or(ErrorKind::ConnectionReset)?;
        let message = serde_json::from_slice(bytes.get(..packet.length).unwrap_or_default())?;
        Ok((message, packet.files.into_iter().next().map(File::from)))
    }

    fn send(&self, message: &Value) -> io::Result<()> {
        AppSocket::new(self.socket.try_clone()?).send(message.to_string().as_bytes())
    }

    fn ask(&mut self, mut request: Value) -> io::Result<(Value, Option<File>)> {
        self.asked += 1;
        if let Some(request) = request.as_object_mut() {
            request.insert("n".to_owned(), self.asked.into());
        }
        self.send(&request)?;
        loop {
            let (message, file) = self.receive()?;
            if message.get("n").and_then(Value::as_u64) == Some(self.asked) {
                return Ok((message, file));
            }
            self.told.extend(text(&message, "tell"));
        }
    }

    /// Lists the card and opens its files. Ends early if it goes meanwhile.
    fn look(&mut self) -> io::Result<Vec<File>> {
        let mut held = Vec::new();
        let (answer, _) = self.ask(json!({"ask": "card"}))?;
        let Some(card) = text(&answer, "card") else {
            writeln!(self.log, "card none")?;
            return Ok(held);
        };
        writeln!(self.log, "card {card}")?;
        let mut after = String::new();
        let mut more = true;
        while more {
            let list = json!({"ask": "list", "card": card, "path": "", "after": after});
            let (answer, _) = self.ask(list)?;
            more = answer.get("more") == Some(&Value::Bool(true));
            let entries = answer.get("entries").and_then(Value::as_array);
            for entry in entries.into_iter().flatten() {
                let name = text(entry, "name").unwrap_or_default();
                let kind = text(entry, "kind").unwrap_or_default();
                after.clone_from(&name);
                if kind != "file" {
                    writeln!(self.log, "{kind} {name}")?;
                } else if held.len() < FILES {
                    let open = json!({"ask": "open", "card": card, "path": name});
                    let (answer, file) = self.ask(open)?;
                    let Some(file) = file else {
                        writeln!(self.log, "failed {name} {answer}")?;
                        continue;
                    };
                    let size = entry.get("size").and_then(Value::as_u64);
                    let size = size.unwrap_or_default();
                    let mut start = Vec::new();
                    Read::take(&file, 20).read_to_end(&mut start)?;
                    let start = String::from_utf8_lossy(&start);
                    writeln!(self.log, "file {name} {size} {start}")?;
                    held.push(file);
                }
            }
        }
        writeln!(self.log, "held {}", held.len())?;
        Ok(held)
    }

    fn run(&mut self, keeps: bool) -> io::Result<()> {
        let mut kept = Vec::new();
        let mut held = self.look()?;
        loop {
            let told = match self.told.pop_front() {
                Some(told) => told,
                None => text(&self.receive()?.0, "tell").unwrap_or_default(),
            };
            writeln!(self.log, "{told}")?;
            match told.as_str() {
                "card_going" | "card_gone" if keeps => kept.append(&mut held),
                "card_going" | "card_gone" => {
                    held.clear();
                    self.send(&json!({"tell": "card_released"}))?;
                }
                "card_here" => held = self.look()?,
                _ => {}
            }
        }
    }
}

fn text(message: &Value, key: &str) -> Option<String> {
    Some(message.get(key)?.as_str()?.to_owned())
}

/// Looks at the card on a thread of its own, which the process ends with.
fn start_reading(home: &Path, keeps: bool) -> io::Result<()> {
    let mut reader = CardReader {
        socket: inherited_fd("MOGRIX_FILES_FD")?,
        log: File::create(home.join("card"))?,
        asked: 0,
        told: VecDeque::new(),
    };
    thread::Builder::new().spawn(move || {
        if let Err(error) = reader.run(keeps) {
            eprintln!("mogrix-testapp: card: {error}");
        }
    })?;
    Ok(())
}

/// Asks what is near on a thread of its own, which the process ends with.
fn start_looking(home: &Path) -> io::Result<()> {
    let socket = AppSocket::new(inherited_fd("MOGRIX_NEAR_FD")?);
    let mut log = File::create(home.join("near"))?;
    for message in std::env::args().skip(2) {
        socket.send(message.as_bytes())?;
    }
    thread::Builder::new().spawn(move || {
        let mut bytes = vec![0; MAX_MESSAGE];
        while let Ok(length @ 1..) = socket.receive(&mut bytes) {
            let told = bytes.get(..length).unwrap_or_default();
            if log.write_all(&[told, b"\n"].concat()).is_err() {
                return;
            }
        }
    })?;
    Ok(())
}

/// Reads host messages until CLOSE or until the host hangs up.
fn serve(
    mode: Mode,
    socket: &AppSocket,
    screen: &mut Screen,
    home: &Path,
    log: &mut File,
    silent: Option<&AtomicBool>,
) -> io::Result<()> {
    let send = |message: FromApp| socket.send(&message.encode());
    loop {
        let mut bytes = [0u8; 8];
        let length = socket.receive(&mut bytes)?;
        if length == 0 {
            if mode == Mode::Fork {
                sleep_for_ever();
            }
            return Ok(());
        }
        let message = bytes
            .get(..length)
            .and_then(|bytes| ToApp::decode(bytes).ok())
            .ok_or_else(|| io::Error::other("a bad message from the host"))?;
        writeln!(log, "{}", log_line(message))?;

        match message {
            ToApp::Welcome => match mode {
                Mode::Crash => std::process::abort(),
                Mode::BadMessage => socket.send(&[0; 7])?,
                Mode::BadBuffer => send(FromApp::Frame { buffer: 2 })?,
                Mode::Reuse => {
                    send(FromApp::Frame { buffer: 0 })?;
                    send(FromApp::Frame { buffer: 0 })?;
                }
                Mode::Good | Mode::Sound | Mode::Reads | Mode::Keeps => screen.welcomed = true,
                _ => {}
            },
            ToApp::Release { buffer } => {
                *screen
                    .owned
                    .get_mut(usize::from(buffer))
                    .ok_or_else(|| io::Error::other("RELEASE of no buffer"))? = true;
            }
            ToApp::Key { key, down: true } => {
                // Key 1 is Select.
                if let (1, Some(silent)) = (key, silent) {
                    silent.fetch_xor(true, Ordering::Relaxed);
                }
                screen.change(1);
            }
            ToApp::Key { down: false, .. } => {}
            ToApp::Wheel { clicks } => screen.change(clicks),
            ToApp::Visible { visible } => {
                // Draw again on coming back, whatever changed meanwhile.
                screen.dirty |= visible && !screen.visible;
                screen.visible = visible;
            }
            ToApp::Close => {
                if matches!(mode, Mode::Good | Mode::Sound) {
                    count_a_close(home)?;
                }
                return Ok(());
            }
            ToApp::Quiet => {}
        }
        screen.draw(socket)?;
    }
}

fn run(mode: Mode) -> io::Result<()> {
    if mode == Mode::Report {
        return report();
    }
    let socket = AppSocket::new(inherited_fd("MOGRIX_HOST_FD")?);
    let memory = SharedMemory::open(inherited_fd("MOGRIX_FB_FD")?, 2 * BUFFER_BYTES)?;
    let home =
        PathBuf::from(std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?);

    if mode == Mode::Fork {
        let child = fork_sleeper()?;
        // Written before HELLO, so the host can read it once that arrives.
        fs::write(home.join("child"), child.to_string())?;
    }
    if mode != Mode::NoHello {
        let version = if mode == Mode::BadVersion { 2 } else { 1 };
        socket.send(&FromApp::Hello { version }.encode())?;
    }
    if mode == Mode::Early {
        socket.send(&FromApp::Frame { buffer: 0 }.encode())?;
    }
    if mode == Mode::Freeze {
        sleep_for_ever();
    }

    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("messages"))?;
    let silent = match mode {
        Mode::Sound => Some(start_sound()?),
        _ => None,
    };
    if matches!(mode, Mode::Reads | Mode::Keeps) {
        start_reading(&home, mode == Mode::Keeps)?;
    }
    if mode == Mode::Near {
        start_looking(&home)?;
    }
    serve(
        mode,
        &socket,
        &mut Screen::new(memory),
        &home,
        &mut log,
        silent.as_deref(),
    )
}

/// Asks the kernel for what an app may not have. Each is asked for in a way that does
/// nothing where it is allowed.
fn calls() -> io::Result<()> {
    let mut lines = String::new();
    let none: libc::c_long = 0;
    let mut ask = |name: &str, call: libc::c_long, [first, second]: [libc::c_long; 2]| {
        // SAFETY: every pointer among the arguments is null, which the kernel refuses. A
        // socket that opens is closed when this ends.
        let error = match unsafe { libc::syscall(call, first, second, none, none, none, none) } {
            -1 => io::Error::last_os_error().raw_os_error().unwrap_or(-1),
            _ => 0,
        };
        lines.push_str(&format!("{name} {error}\n"));
    };
    for (name, family) in [
        ("unix", libc::AF_UNIX),
        ("inet", libc::AF_INET),
        ("inet6", libc::AF_INET6),
        ("netlink", libc::AF_NETLINK),
        ("packet", libc::AF_PACKET),
        ("bluetooth", libc::AF_BLUETOOTH),
    ] {
        let kind = libc::SOCK_DGRAM | libc::SOCK_CLOEXEC;
        ask(
            &format!("socket-{name}"),
            libc::SYS_socket,
            [family as libc::c_long, kind as libc::c_long],
        );
    }
    for (name, kind) in [
        ("stream", libc::SOCK_STREAM),
        ("seqpacket", libc::SOCK_SEQPACKET),
        ("dgram", libc::SOCK_DGRAM | libc::SOCK_CLOEXEC),
        ("raw", libc::SOCK_RAW),
    ] {
        // With nowhere to put the two.
        ask(
            &format!("socket-pair-{name}"),
            libc::SYS_socketpair,
            [libc::AF_UNIX as libc::c_long, kind as libc::c_long],
        );
    }
    for (name, call, first) in [
        // Of a process that is not there.
        ("ptrace", libc::SYS_ptrace, 16),
        ("process_vm_readv", libc::SYS_process_vm_readv, none),
        ("perf_event_open", libc::SYS_perf_event_open, none),
        ("add_key", libc::SYS_add_key, none),
        ("keyctl", libc::SYS_keyctl, none),
        ("bpf", libc::SYS_bpf, 9999),
        ("userfaultfd", libc::SYS_userfaultfd, 9999),
        ("io_uring_setup", libc::SYS_io_uring_setup, none),
        ("mount", libc::SYS_mount, none),
        ("chroot", libc::SYS_chroot, none),
        ("unshare", libc::SYS_unshare, none),
        ("setns", libc::SYS_setns, -1),
        ("open_tree", libc::SYS_open_tree, -1),
        ("name_to_handle_at", libc::SYS_name_to_handle_at, -1),
        ("quotactl", libc::SYS_quotactl, none),
        ("adjtimex", libc::SYS_adjtimex, none),
    ] {
        ask(name, call, [first, none]);
    }
    let home = std::env::var_os("HOME").ok_or(ErrorKind::NotFound)?;
    fs::write(Path::new(&home).join("calls"), lines)
}

fn main() -> ExitCode {
    let Some(mode) = std::env::args().nth(1).and_then(|name| Mode::parse(&name)) else {
        eprintln!(
            "usage: mogrix-testapp good|crash|freeze|badmsg|nohello|fork|reuse|early|badbuffer|badversion|report|sound|reads|keeps|near|calls"
        );
        return ExitCode::from(2);
    };
    match if mode == Mode::Calls {
        calls()
    } else {
        run(mode)
    } {
        Ok(()) => ExitCode::SUCCESS,
        // The host hanging up with messages still unread is also a closed socket.
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
            ) =>
        {
            if mode == Mode::Fork {
                sleep_for_ever();
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("mogrix-testapp: {error}");
            ExitCode::FAILURE
        }
    }
}
