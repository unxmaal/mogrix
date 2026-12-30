//! Runs apps in a `Session`: `mogrix-testapp`, and short Python peers where a
//! test needs exact control of what an app does.

use mogrix_apphost::card::Card;
use mogrix_apphost::files::Files;
use mogrix_apphost::proto::ProtoError;
use mogrix_apphost::session::{Event, Fault, Key, Reason, Session};
use mogrix_apphost::spawn::SpawnSpec;
use mogrix_apphost::sys;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const BUFFER: usize = 480 * 360 * 4;
/// The longest any wait may take.
const LIMIT: Duration = Duration::from_secs(5);
/// Long enough for what an app sends back to back to have arrived.
const SETTLE: Duration = Duration::from_millis(300);
/// The longest one `poll` of a frozen app may take.
const POLL_LIMIT: Duration = Duration::from_millis(5);
/// The longest one `poll` that also copies a frame may take. The copy alone can
/// take more than `POLL_LIMIT` in an unoptimised build, so this only catches a
/// `poll` that waits for the app.
const COPY_LIMIT: Duration = Duration::from_millis(100);

/// A folder for one test, removed when dropped. Processes whose ids are written
/// to files here that end in `pid` are killed first.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("session-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    fn wait_for(&self, name: &str) {
        let path = self.0.join(name);
        until(name, || path.exists().then_some(()));
    }

    fn pid(&self, name: &str) -> u32 {
        self.wait_for(name);
        self.read(name).parse().unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // Only the one that leaves its app's group can outlive the `Session`.
        if let Ok(text) = fs::read_to_string(self.0.join("orphan_pid")) {
            if let Ok(pid) = text.parse::<u32>() {
                if !is_dead(pid) {
                    let pid = libc::pid_t::try_from(pid).unwrap();
                    // SAFETY: kill takes no pointer.
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                }
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + LIMIT;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        sleep(Duration::from_millis(2));
    }
}

fn state_of(pid: u32) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")?.1.chars().next()
}

fn is_dead(pid: u32) -> bool {
    matches!(state_of(pid), None | Some('Z' | 'X'))
}

fn spec(folder: &Folder, program: &str, args: &[&str]) -> SpawnSpec {
    SpawnSpec {
        program: program.into(),
        args: args.iter().map(OsString::from).collect(),
        app_dir: folder.0.join("app"),
        state_dir: folder.0.clone(),
        log: folder.0.join("app.log"),
        user: None,
        max_processes: None,
        sound: false,
        reads: false,
        near: false,
        network: false,
        document: None,
    }
}

/// What every Python peer starts with.
const PEER: &str = r#"
import mmap, os, socket, struct, time
s = socket.socket(fileno=3)
fb = mmap.mmap(4, 1382400)
home = os.environ['HOME']

def note(name, text=''):
    with open(home + '/new', 'w') as f:
        f.write(text)
    os.rename(home + '/new', home + '/' + name)

def send(t, a=0):
    s.send(struct.pack('<HHi', t, a, 0))

def receive():
    t, a, b = struct.unpack('<HHi', s.recv(16))
    return '%d %d\n' % (t, a)

def fill(buffer, shade):
    fb[buffer * 691200:(buffer + 1) * 691200] = bytes([shade, 2, 3, 7]) * 172800

def welcome():
    send(1, 1)
    assert receive() == '101 1\n'

note('pid', str(os.getpid()))
"#;

fn testapp(folder: &Folder, mode: &str) -> Session {
    let spec = spec(folder, env!("CARGO_BIN_EXE_mogrix-testapp"), &[mode]);
    Session::start(spec, Instant::now()).unwrap()
}

#[test]
fn an_app_of_our_own_reads_its_document() {
    let folder = Folder::new();
    fs::write(folder.0.join("book"), "Chapter 1").unwrap();
    let mut spec = spec(&folder, env!("CARGO_BIN_EXE_mogrix-testapp"), &["report"]);
    spec.document = Some(mogrix_apphost::spawn::Document {
        name: "A Book.txt".to_owned(),
        file: std::sync::Arc::new(fs::File::open(folder.0.join("book")).unwrap()),
    });
    let mut session = Session::start(spec, Instant::now()).unwrap();
    let events = to_the_end(&mut session);
    assert_eq!(events, [Event::Ended(Reason::Exited(0))]);
    assert_eq!(folder.read("document"), "Chapter 1");
}

/// `reads` is an app as it should be, and `keeps` one that never lets go.
#[test]
fn an_app_of_our_own_reads_the_card() {
    for mode in ["reads", "keeps"] {
        let folder = Folder::new();
        let sd = folder.0.join("sd");
        fs::create_dir_all(sd.join("dir")).unwrap();
        for n in 0..50 {
            fs::write(sd.join(format!("{n:02}")), format!("track {n}")).unwrap();
        }
        let card = |id: &str| Card {
            id: id.to_owned(),
            root: sd.clone(),
            mount: None,
        };
        let mut spec = spec(&folder, env!("CARGO_BIN_EXE_mogrix-testapp"), &[mode]);
        spec.reads = true;
        let mut session = Session::start(spec, Instant::now()).unwrap();
        let files = Files::start(session.take_files().unwrap(), Some(card("one"))).unwrap();
        greet(&mut session);
        let read = || fs::read_to_string(folder.0.join("card")).unwrap_or_default();
        let log = until("the files", || {
            Some(read()).filter(|log| log.contains("held"))
        });
        assert!(log.starts_with("card one\nfile 00 7 track 0\n"), "{log}");
        assert!(log.contains("\nfile 39 8 track 39\n") && log.ends_with("\nheld 40\n"));
        assert!(
            log.contains("\ndir dir\n") && !log.contains("track 40"),
            "{log}"
        );
        assert!(!files.is_free());

        files.card_going();
        until("the news", || {
            read().contains("\ncard_going\n").then_some(())
        });
        if mode == "keeps" {
            sleep(SETTLE);
            assert!(!files.is_free(), "it let go");
        } else {
            until("a free card", || files.is_free().then_some(()));
            files.card_here(card("two"));
            until("the next", || read().contains("\ncard two\n").then_some(()));
            files.card_gone();
            until("the news", || {
                read().contains("\ncard_gone\n").then_some(())
            });
        }
        // It runs on, and ends as asked.
        assert_eq!(
            session.poll(Instant::now()).last().copied().filter(is_end),
            None
        );
        session.close(Instant::now());
        let events = to_the_end(&mut session);
        assert_eq!(events.last(), Some(&Event::Ended(Reason::Exited(0))));
    }
}

fn is_end(event: &Event) -> bool {
    matches!(event, Event::Ended(_))
}

/// The host waits for `fd` alone, and must hear there of a card that is free.
#[test]
fn a_session_can_watch_another_file() {
    let folder = Folder::new();
    let silent = spec(&folder, "/bin/sleep", &["20"]);
    let session = Session::start(silent, Instant::now()).unwrap();
    let rings = |limit| {
        let limit = Some(Duration::from_millis(limit));
        sys::wait_readable(&[Some(session.fd())], limit).unwrap() == [true]
    };
    let (mut ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    session.watch(theirs.as_fd()).unwrap();
    assert!(!rings(20));
    std::io::Write::write_all(&mut ours, b"x").unwrap();
    assert!(rings(5000), "it is not heard of");
    drop(theirs);
    // Another test that is just starting a program may have a copy for a moment.
    until("rest", || (!rings(0)).then_some(()));
}

fn peer(folder: &Folder, body: &str) -> Session {
    let script = format!("{PEER}{body}");
    let spec = spec(folder, "/usr/bin/python3", &["-c", &script]);
    Session::start(spec, Instant::now()).unwrap()
}

fn readable(session: &Session, limit: Duration) -> bool {
    let mut polled = libc::pollfd {
        fd: session.fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = i32::try_from(limit.as_millis()).unwrap();
    // SAFETY: one valid pollfd.
    let result = unsafe { libc::poll(&mut polled, 1, millis) };
    assert!(result >= 0, "{}", io::Error::last_os_error());
    result > 0
}

/// Waits for the app to send or do something, then polls once.
fn next(session: &mut Session) -> Vec<Event> {
    assert!(readable(session, LIMIT), "nothing to poll for");
    session.poll(Instant::now())
}

/// The poll that takes the HELLO and answers it.
fn greet(session: &mut Session) {
    assert_eq!(next(session), []);
}

/// Polls as a main loop would, until the app is over.
fn to_the_end(session: &mut Session) -> Vec<Event> {
    let end = Instant::now() + LIMIT;
    let mut events = Vec::new();
    while !events.iter().any(|e| matches!(e, Event::Ended(_))) {
        assert!(Instant::now() < end, "no end: {events:?}");
        readable(session, Duration::from_millis(10));
        events.extend(session.poll(Instant::now()));
    }
    events
}

/// Nothing more is reported, and the process is killed if need be and reaped.
fn assert_reaped(session: &mut Session, pid: u32) {
    until("the app to be reaped", || {
        assert_eq!(session.poll(Instant::now()), []);
        state_of(pid).is_none().then_some(())
    });
    assert_eq!(session.poll(Instant::now() + LIMIT * 2), []);
    assert!(
        !readable(session, Duration::ZERO),
        "the end left fd readable"
    );
}

fn assert_frame(session: &Session, pixel: [u8; 4]) {
    assert_eq!(session.frame().len(), BUFFER);
    assert!(
        session
            .frame()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == pixel),
        "expected {pixel:?}, got {:?}",
        &session.frame()[..4]
    );
}

#[test]
fn hello_then_welcome_then_frames() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "good");
    assert!(session.frame().is_empty());
    greet(&mut session);
    assert_eq!(next(&mut session), [Event::Frame]);
    assert_frame(&session, [0, 0, 128, 255]);
    until("WELCOME and RELEASE", || {
        let text = fs::read_to_string(folder.0.join("messages")).ok()?;
        (text == "WELCOME 1\nRELEASE 0\n").then_some(())
    });
    assert!(!readable(&session, SETTLE));
    assert_eq!(session.poll(Instant::now()), []);
}

#[test]
fn release_follows_each_frame() {
    let folder = Folder::new();
    let mut session = peer(
        &folder,
        r#"
welcome()
log = ''
for i in range(4):
    fill(i % 2, i)
    send(2, i % 2)
    log += receive()
note('log', log)
time.sleep(30)
"#,
    );
    greet(&mut session);
    for shade in 0..4 {
        assert_eq!(next(&mut session), [Event::Frame]);
        assert_frame(&session, [shade, 2, 3, 255]);
    }
    folder.wait_for("log");
    assert_eq!(folder.read("log"), "102 0\n102 1\n102 0\n102 1\n");

    // Two frames waiting: the newest is shown, and each is released once.
    let folder = Folder::new();
    let mut session = peer(
        &folder,
        r#"
welcome()
fill(1, 10)
fill(0, 20)
send(2, 1)
send(2, 0)
note('sent')
log = receive() + receive()
s.settimeout(0.3)
try:
    log += receive()
except TimeoutError:
    pass
note('log', log)
time.sleep(30)
"#,
    );
    greet(&mut session);
    folder.wait_for("sent");
    assert_eq!(session.poll(Instant::now()), [Event::Frame]);
    assert_frame(&session, [20, 2, 3, 255]);
    assert_eq!(session.poll(Instant::now()), []);
    folder.wait_for("log");
    assert_eq!(folder.read("log"), "102 1\n102 0\n");
}

#[test]
fn no_hello_in_5_seconds_ends_it() {
    let folder = Folder::new();
    let start = Instant::now();
    let script = format!("{PEER}time.sleep(30)");
    let spec = spec(&folder, "/usr/bin/python3", &["-c", &script]);
    let mut session = Session::start(spec, start).unwrap();
    let pid = folder.pid("pid");
    assert_eq!(session.poll(start + Duration::from_millis(4999)), []);
    assert_eq!(
        session.poll(start + Duration::from_secs(5)),
        [Event::Ended(Reason::NoHello)]
    );
    assert_reaped(&mut session, pid);

    let folder = Folder::new();
    let mut session = testapp(&folder, "nohello");
    assert_eq!(
        session.poll(Instant::now() + Duration::from_secs(5)),
        [Event::Ended(Reason::NoHello)]
    );
}

/// The app draws one good frame, does `bad`, and leaves a child in its group.
/// The one poll after that ends it, keeps the picture and kills both.
fn assert_bad(bad: &str, fault: Fault) {
    let folder = Folder::new();
    let body = format!(
        r#"
child = os.fork()
if child == 0:
    time.sleep(30)
    os._exit(0)
note('child_pid', str(child))
welcome()
fill(0, 9)
send(2, 0)
assert receive() == '102 0\n'
while not os.path.exists(home + '/go'):
    time.sleep(0.001)
{bad}
note('sent')
time.sleep(30)
"#
    );
    let mut session = peer(&folder, &body);
    greet(&mut session);
    assert_eq!(next(&mut session), [Event::Frame]);
    let pid = folder.pid("pid");
    let child = folder.pid("child_pid");
    fs::write(folder.0.join("go"), "").unwrap();
    folder.wait_for("sent");
    let started = Instant::now();
    let events = session.poll(started);
    assert!(started.elapsed() < Duration::from_millis(100), "{bad}");
    assert_eq!(events, [Event::Ended(Reason::BadMessage(fault))], "{bad}");
    assert_frame(&session, [9, 2, 3, 255]);
    assert_reaped(&mut session, pid);
    until("the child to die", || is_dead(child).then_some(()));
}

#[test]
fn bad_message_ends_it() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "badmsg");
    greet(&mut session);
    let malformed = |e| Event::Ended(Reason::BadMessage(Fault::Malformed(e)));
    assert_eq!(next(&mut session), [malformed(ProtoError::WrongSize(7))]);

    let size = |n| Fault::Malformed(ProtoError::WrongSize(n));
    assert_bad("s.send(b'')", size(0));
    assert_bad("s.send(bytes(100))", size(100));
    // WELCOME is a message of the host's, not of an app's.
    assert_bad(
        "send(101, 1)",
        Fault::Malformed(ProtoError::UnknownType(101)),
    );
    assert_bad("send(1, 1)", Fault::SecondHello);
    // A flood: as much as the socket takes.
    assert_bad(
        "s.setblocking(False)\ntry:\n    while True:\n        send(2, 0)\nexcept BlockingIOError:\n    pass",
        Fault::BufferReused(0),
    );
}

#[test]
fn reused_buffer_ends_it() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "reuse");
    greet(&mut session);
    sleep(SETTLE);
    assert_eq!(
        session.poll(Instant::now()),
        [Event::Ended(Reason::BadMessage(Fault::BufferReused(0)))]
    );
    assert!(session.frame().is_empty());
}

#[test]
fn frame_before_welcome_ends_it() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "early");
    assert!(readable(&session, LIMIT));
    sleep(SETTLE);
    assert_eq!(
        session.poll(Instant::now()),
        [Event::Ended(Reason::BadMessage(Fault::FrameBeforeWelcome))]
    );
    assert!(session.frame().is_empty());
}

#[test]
fn buffer_2_ends_it() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "badbuffer");
    greet(&mut session);
    assert_eq!(
        next(&mut session),
        [Event::Ended(Reason::BadMessage(Fault::NoSuchBuffer(2)))]
    );
}

#[test]
fn wrong_version_ends_it() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "badversion");
    assert_eq!(next(&mut session), [Event::Ended(Reason::WrongVersion(2))]);
}

#[test]
fn crash_is_reported() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "crash");
    greet(&mut session);
    assert_eq!(
        to_the_end(&mut session),
        [Event::Ended(Reason::Killed(libc::SIGABRT))]
    );
    assert_eq!(session.poll(Instant::now()), []);

    // Before HELLO, an exit is still reported as one.
    let folder = Folder::new();
    let mut session = peer(&folder, "os._exit(3)");
    assert_eq!(to_the_end(&mut session), [Event::Ended(Reason::Exited(3))]);

    // What it sent before it exited comes first. It leaves WELCOME unread,
    // which resets the socket.
    let folder = Folder::new();
    let mut session = peer(
        &folder,
        r#"
send(1, 1)
s.recv(16, socket.MSG_PEEK)
fill(0, 5)
send(2, 0)
os._exit(0)
"#,
    );
    greet(&mut session);
    let pid = folder.pid("pid");
    until("the app to exit", || is_dead(pid).then_some(()));
    assert_eq!(
        session.poll(Instant::now()),
        [Event::Frame, Event::Ended(Reason::Exited(0))]
    );
    assert_frame(&session, [5, 2, 3, 255]);
    assert_reaped(&mut session, pid);

    // Another process still holds the socket: fd tells of the exit anyway.
    let folder = Folder::new();
    let mut session = peer(
        &folder,
        r#"
welcome()
if os.fork() == 0:
    os.setsid()
    note('orphan_pid', str(os.getpid()))
    time.sleep(30)
    os._exit(0)
while not os.path.exists(home + '/orphan_pid'):
    time.sleep(0.001)
os._exit(7)
"#,
    );
    greet(&mut session);
    let orphan = folder.pid("orphan_pid");
    assert_eq!(next(&mut session), [Event::Ended(Reason::Exited(7))]);
    assert!(!is_dead(orphan), "nothing held the socket open");
    assert!(!readable(&session, SETTLE));

    // It closes the socket and lives on: it has 2 seconds to exit.
    let folder = Folder::new();
    let mut session = peer(
        &folder,
        r#"
welcome()
s.close()
time.sleep(30)
"#,
    );
    greet(&mut session);
    assert!(readable(&session, LIMIT));
    let noticed = Instant::now();
    assert_eq!(session.poll(noticed), []);
    // Or a main loop would spin until the time limit.
    assert!(!readable(&session, SETTLE));
    assert_eq!(session.poll(noticed + Duration::from_millis(1999)), []);
    assert_eq!(
        session.poll(noticed + Duration::from_secs(2)),
        [Event::Ended(Reason::HungUp)]
    );
    assert_reaped(&mut session, folder.pid("pid"));
}

/// How often this thread has had the processor taken from it. A call that
/// waits for something gives it up, which is not counted.
fn preemptions() -> libc::c_long {
    // SAFETY: an all-zero rusage is a valid value for getrusage to overwrite.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: usage is valid for writing.
    let result = unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut usage) };
    assert_eq!(result, 0, "{}", io::Error::last_os_error());
    usage.ru_nivcsw
}

#[test]
fn poll_never_blocks() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "freeze");
    greet(&mut session);
    let mut longest = Duration::ZERO;
    let mut timed = 0;
    for _ in 0..1000 {
        let before = preemptions();
        let started = Instant::now();
        assert_eq!(session.poll(started), []);
        let took = started.elapsed();
        // A busy machine's delays are not the poll's.
        if preemptions() == before {
            longest = longest.max(took);
            timed += 1;
        }
    }
    assert!(timed > 500, "only {timed} polls could be timed");
    assert!(longest < POLL_LIMIT, "{longest:?}");

    // It never reads, so the RELEASEs fill the socket. It waits to be told to
    // send each frame, which makes sure that the last one has been taken. The
    // alarm ends it, and the test with it, if a `poll` ever waits for it.
    let folder = Folder::new();
    let mut session = peer(
        &folder,
        r#"
import signal
signal.alarm(20)
send(1, 1)
i = 0
while True:
    while not os.path.exists(home + '/go%d' % i):
        time.sleep(0.0005)
    send(2, i % 2)
    note('sent%d' % i)
    i += 1
"#,
    );
    greet(&mut session);
    let pid = folder.pid("pid");
    let mut events = Vec::new();
    let mut frames = 0;
    while !events.contains(&Event::Ended(Reason::Io(io::ErrorKind::WouldBlock))) {
        assert!(frames < 2000, "the socket never filled");
        fs::write(folder.0.join(format!("go{frames}")), "").unwrap();
        folder.wait_for(&format!("sent{frames}"));
        let started = Instant::now();
        events = session.poll(started);
        let took = started.elapsed();
        assert!(took < COPY_LIMIT, "{took:?} at frame {frames}");
        assert_eq!(events.first(), Some(&Event::Frame), "frame {frames}");
        frames += 1;
    }
    assert_reaped(&mut session, pid);
}

const MINUTE: Duration = Duration::from_secs(60);
const MILLI: Duration = Duration::from_millis(1);
/// What a `logged` app has written down for each message of the host's.
const QUIET: &str = "107 0 0\n";
const CLOSE: &str = "105 0 0\n";
const HIDDEN: &str = "106 0 0\n";

/// Writes down every message of the host's, and ignores CLOSE.
const LOGGER: &str = r#"
welcome()
log = ''
while True:
    log += '%d %d %d\n' % struct.unpack('<HHi', s.recv(16))
    note('log', log)
"#;

fn start_at(folder: &Folder, body: &str, sound: bool, start: Instant) -> Session {
    let script = format!("{PEER}{body}");
    let mut spec = spec(folder, "/usr/bin/python3", &["-c", &script]);
    spec.sound = sound;
    Session::start(spec, start).unwrap()
}

/// A welcomed app that writes down what it is told. Its idle time starts at
/// `start`, which must not be in the past.
fn logged(folder: &Folder, sound: bool, start: Instant) -> Session {
    let mut session = start_at(folder, LOGGER, sound, start);
    greet(&mut session);
    session
}

/// Waits until the app has been told exactly this.
fn assert_told(folder: &Folder, expected: &str) {
    let mut log = String::new();
    let end = Instant::now() + LIMIT;
    while log != expected && Instant::now() < end {
        sleep(Duration::from_millis(2));
        log = fs::read_to_string(folder.0.join("log")).unwrap_or_default();
    }
    assert_eq!(log, expected);
}

/// The idle close comes at `due` and not before. `told` is what the app had
/// been told until now.
fn assert_idle_close_at(session: &mut Session, folder: &Folder, due: Instant, told: &str) {
    assert_eq!(session.poll(due - MILLI), []);
    // Something that is no input, to show that no CLOSE came before it.
    session.set_visible(false, due - MILLI);
    assert_told(folder, &format!("{told}{HIDDEN}"));
    assert_eq!(session.poll(due), []);
    assert_told(folder, &format!("{told}{HIDDEN}{CLOSE}"));
}

#[test]
fn media_keys_are_3_to_5() {
    let folder = Folder::new();
    let start = Instant::now() + MINUTE;
    let mut session = logged(&folder, true, start);
    for key in [Key::PlayPause, Key::Next, Key::Previous] {
        session.send_key(key, true, start + 20 * MINUTE);
        session.send_key(key, false, start + 20 * MINUTE);
    }
    let told = "103 3 1\n103 3 0\n103 4 1\n103 4 0\n103 5 1\n103 5 0\n";
    assert_told(&folder, told);
    // They are buttons like the others: the idle time starts again.
    assert_idle_close_at(&mut session, &folder, start + 50 * MINUTE, told);
}

#[test]
fn a_sound_app_is_idle_after_30_minutes() {
    let folder = Folder::new();
    let start = Instant::now() + MINUTE;
    let mut session = logged(&folder, true, start);
    assert_eq!(session.poll(start + 5 * MINUTE), []);
    assert_idle_close_at(&mut session, &folder, start + 30 * MINUTE, "");
}

#[test]
fn other_apps_still_after_5() {
    let folder = Folder::new();
    let start = Instant::now() + MINUTE;
    let mut session = logged(&folder, false, start);
    // Neither a media button, which it is not sent, nor being heard of.
    for key in [Key::PlayPause, Key::Next, Key::Previous] {
        session.send_key(key, true, start + 4 * MINUTE);
        session.send_key(key, false, start + 4 * MINUTE);
    }
    session.keep_alive(start + 4 * MINUTE);
    assert_idle_close_at(&mut session, &folder, start + 5 * MINUTE, "");
}

#[test]
fn keep_alive_puts_the_idle_close_off() {
    let folder = Folder::new();
    let start = Instant::now() + 2 * MINUTE;
    let mut session = logged(&folder, true, start);
    session.keep_alive(start + 20 * MINUTE);
    // An earlier time neither panics nor brings the close nearer.
    session.keep_alive(start + 10 * MINUTE);
    session.keep_alive(start - MINUTE);
    assert_eq!(session.poll(start + 30 * MINUTE), []);
    assert_eq!(session.poll(start - MINUTE), []);
    assert_idle_close_at(&mut session, &folder, start + 50 * MINUTE, "");
}

#[test]
fn the_idle_close_comes_back_without_it() {
    let folder = Folder::new();
    let start = Instant::now() + MINUTE;
    let mut session = logged(&folder, true, start);
    let mut last = start;
    for _ in 0..4 {
        last += 29 * MINUTE;
        session.keep_alive(last);
        assert_eq!(session.poll(last), []);
    }
    let due = last + 30 * MINUTE;
    assert_idle_close_at(&mut session, &folder, due, "");
    // Once closing, being heard changes nothing.
    session.keep_alive(due + MILLI);
    assert_eq!(
        session.poll(due + Duration::from_secs(2)),
        [Event::Ended(Reason::CloseTimeout)]
    );
}

#[test]
fn quiet_reaches_only_a_live_sound_app() {
    let folder = Folder::new();
    let start = Instant::now();
    let mut session = logged(&folder, true, start);
    session.quiet();
    assert_told(&folder, QUIET);
    session.close(start);
    session.quiet();
    session.set_visible(false, start);
    assert_told(&folder, &format!("{QUIET}{CLOSE}{HIDDEN}"));
    assert_eq!(
        session.poll(start + Duration::from_secs(2)),
        [Event::Ended(Reason::CloseTimeout)]
    );
    session.quiet();
    assert_eq!(session.poll(start + Duration::from_secs(3)), []);

    let folder = Folder::new();
    let mut session = logged(&folder, false, start);
    session.quiet();
    session.set_visible(false, start);
    assert_told(&folder, HIDDEN);
}

#[test]
fn quiet_before_welcome_is_sent_after_it() {
    let folder = Folder::new();
    let start = Instant::now();
    let mut session = start_at(&folder, LOGGER, true, start);
    session.quiet();
    greet(&mut session);
    session.set_visible(false, start);
    assert_told(&folder, &format!("{QUIET}{HIDDEN}"));
}

#[test]
fn take_sound_passes_the_pipe_on() {
    let start = Instant::now();
    let body = "welcome()\nos.write(5, b'tone')\nnote('sent')\n";
    let heard = |session: &mut Session| {
        let mut bytes = [0; 4];
        let mut pipe = session.take_sound().expect("no read end");
        pipe.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"tone");
        assert!(session.take_sound().is_none(), "given twice");
    };

    let folder = Folder::new();
    let mut session = start_at(&folder, &format!("{body}time.sleep(30)"), true, start);
    greet(&mut session);
    folder.wait_for("sent");
    heard(&mut session);

    let folder = Folder::new();
    let mut session = start_at(&folder, body, true, start);
    greet(&mut session);
    assert_eq!(to_the_end(&mut session), [Event::Ended(Reason::Exited(0))]);
    heard(&mut session);

    let folder = Folder::new();
    let mut session = logged(&folder, false, start);
    assert!(session.take_sound().is_none());
}

#[test]
fn a_frozen_sound_app_is_ended_by_the_new_messages() {
    let new: [fn(&mut Session); 2] = [Session::quiet, |session| {
        session.send_key(Key::Next, true, Instant::now())
    }];
    for send in new {
        let folder = Folder::new();
        let mut spec = spec(&folder, env!("CARGO_BIN_EXE_mogrix-testapp"), &["freeze"]);
        spec.sound = true;
        let mut session = Session::start(spec, Instant::now()).unwrap();
        greet(&mut session);
        for _ in 0..100_000 {
            send(&mut session);
        }
        assert_eq!(
            session.poll(Instant::now()),
            [Event::Ended(Reason::Io(io::ErrorKind::WouldBlock))]
        );
    }
}
