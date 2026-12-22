//! Runs `mogrix-testapp` with a real socket and memfd, as the host would.

use mogrix_apphost::proto::{FromApp, ToApp};
use mogrix_apphost::surface::Surface;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const BUFFER: usize = 480 * 360 * 4;
/// The longest any wait for the app may take.
const LIMIT: Duration = Duration::from_secs(5);
/// How long the app must send nothing to count as silent.
const QUIET: Duration = Duration::from_millis(300);

/// A folder for one test, removed when dropped.
struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("testapp-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Home(path)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// A close-on-exec copy numbered 10 or more, so that putting one copy on 3 or 4
/// cannot overwrite the other, and `dup2` always clears close-on-exec.
fn high_copy(fd: libc::c_int) -> OwnedFd {
    // SAFETY: F_DUPFD_CLOEXEC takes an integer.
    let raw = check(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) }).unwrap();
    // SAFETY: fcntl returned a new descriptor that nothing else owns.
    unsafe { OwnedFd::from_raw_fd(raw) }
}

/// A running test app and the host's ends of what it was given. Dropping it
/// kills and reaps the whole process group.
struct App {
    child: Child,
    socket: Option<OwnedFd>,
    surface: Surface,
}

impl App {
    fn start(mode: &str, home: &Home) -> App {
        // So that a process the app leaves behind becomes ours to reap.
        // SAFETY: PR_SET_CHILD_SUBREAPER takes an integer.
        check(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) }).unwrap();
        let mut pair = [0; 2];
        // SAFETY: pair has room for the two descriptors.
        check(unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
                0,
                pair.as_mut_ptr(),
            )
        })
        .unwrap();
        // SAFETY: socketpair returned two new descriptors that nothing else owns.
        let (host, theirs) =
            unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
        let surface = Surface::new().unwrap();
        let socket = high_copy(theirs.as_raw_fd());
        let memory = high_copy(surface.fd().as_raw_fd());
        drop(theirs);
        let (socket_raw, memory_raw) = (socket.as_raw_fd(), memory.as_raw_fd());

        let mut command = Command::new(env!("CARGO_BIN_EXE_mogrix-testapp"));
        command
            .arg(mode)
            .env_clear()
            .env("MOGRIX_HOST_FD", "3")
            .env("MOGRIX_FB_FD", "4")
            .env("HOME", &home.0)
            .current_dir(&home.0)
            .stdin(Stdio::null())
            .process_group(0);
        // SAFETY: only dup2 and setrlimit run between fork and exec, and both
        // are async-signal-safe.
        unsafe {
            command.pre_exec(move || {
                check(libc::dup2(socket_raw, 3))?;
                check(libc::dup2(memory_raw, 4))?;
                let none = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                check(libc::setrlimit(libc::RLIMIT_CORE, &none))?;
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        App {
            child,
            socket: Some(host),
            surface,
        }
    }

    fn socket(&self) -> libc::c_int {
        self.socket.as_ref().expect("socket is open").as_raw_fd()
    }

    /// The next message; empty at end of file, `None` if nothing came in time.
    fn receive(&self, limit: Duration) -> Option<Vec<u8>> {
        let mut poll = libc::pollfd {
            fd: self.socket(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = i32::try_from(limit.as_millis()).unwrap();
        // SAFETY: one valid pollfd.
        if check(unsafe { libc::poll(&mut poll, 1, millis) }).unwrap() == 0 {
            return None;
        }
        let mut bytes = [0u8; 16];
        // SAFETY: the buffer is valid for its length.
        let n = unsafe {
            libc::recv(
                self.socket(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
                libc::MSG_DONTWAIT | libc::MSG_TRUNC,
            )
        };
        let n = usize::try_from(n).expect("recv failed");
        Some(bytes[..n.min(bytes.len())].to_vec())
    }

    fn expect(&self, message: FromApp) {
        let got = self.receive(LIMIT);
        assert_eq!(
            got,
            Some(message.encode().to_vec()),
            "waiting for {message:?}"
        );
    }

    fn expect_hello(&self) {
        self.expect(FromApp::Hello { version: 1 });
    }

    /// Nothing arrives, and the app has not hung up.
    fn expect_silence(&self, limit: Duration) {
        assert_eq!(self.receive(limit), None);
    }

    fn expect_frame(&self) -> u16 {
        let bytes = self.receive(LIMIT).expect("no FRAME in time");
        match FromApp::decode(&bytes) {
            Ok(FromApp::Frame { buffer }) if buffer < 2 => buffer,
            other => panic!("expected a FRAME, got {other:?} from {bytes:?}"),
        }
    }

    fn try_send(&self, message: ToApp) -> io::Result<()> {
        let bytes = message.encode();
        // SAFETY: the buffer is valid for its length.
        let n = unsafe {
            libc::send(
                self.socket(),
                bytes.as_ptr().cast(),
                bytes.len(),
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        };
        if n == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn send(&self, message: ToApp) {
        self.try_send(message)
            .unwrap_or_else(|e| panic!("sending {message:?}: {e}"));
    }

    /// The raw bytes of a whole buffer, as the app left them.
    fn pixels(&self, buffer: u16) -> Vec<u8> {
        let file = File::from(self.surface.fd().try_clone_to_owned().unwrap());
        let mut out = vec![0u8; BUFFER];
        file.read_exact_at(&mut out, u64::from(buffer) * BUFFER as u64)
            .unwrap();
        out
    }

    /// The one colour that fills a buffer.
    fn colour(&self, buffer: u16) -> [u8; 4] {
        let pixels = self.pixels(buffer);
        let first: [u8; 4] = pixels[..4].try_into().unwrap();
        assert!(
            pixels.as_chunks::<4>().0.iter().all(|p| *p == first),
            "buffer {buffer} is not one colour"
        );
        assert_eq!(first[3], 255, "buffer {buffer} was not drawn");
        first
    }

    fn running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    fn exit(&mut self) -> ExitStatus {
        let end = Instant::now() + LIMIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < end, "the app did not exit");
            sleep(Duration::from_millis(5));
        }
    }

    fn expect_exit_0(&mut self) {
        let status = self.exit();
        assert_eq!(status.code(), Some(0), "{status}");
    }

    fn hang_up_and_expect_exit_0(&mut self) {
        self.socket = None;
        self.expect_exit_0();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let group = libc::pid_t::try_from(self.child.id()).unwrap();
        // SAFETY: kill takes no pointer. The group is the one made for this app.
        unsafe { libc::kill(-group, libc::SIGKILL) };
        let _ = self.child.wait();
        // Anything the app left in its group is now our child.
        // SAFETY: a null status pointer is allowed.
        while unsafe { libc::waitpid(-group, std::ptr::null_mut(), 0) } > 0 {}
    }
}

/// Starts `good`, sends WELCOME and returns the first frame's buffer.
fn welcomed(home: &Home) -> (App, u16) {
    let app = App::start("good", home);
    app.expect_hello();
    app.send(ToApp::Welcome);
    let buffer = app.expect_frame();
    (app, buffer)
}

#[test]
fn good_app_says_hello_and_draws() {
    let home = Home::new();
    let mut app = App::start("good", &home);
    app.expect_hello();
    app.expect_silence(QUIET);
    assert!(app.pixels(0).iter().all(|&b| b == 0));
    app.send(ToApp::Welcome);
    let buffer = app.expect_frame();
    assert_eq!(buffer, 0);
    app.colour(0);
    assert!(app.pixels(1).iter().all(|&b| b == 0));
    app.expect_silence(QUIET);
    app.hang_up_and_expect_exit_0();
}

#[test]
fn host_messages_are_logged() {
    let home = Home::new();
    let (mut app, buffer) = welcomed(&home);
    for message in [
        ToApp::Release { buffer },
        ToApp::Key { key: 1, down: true },
        ToApp::Key {
            key: 1,
            down: false,
        },
        ToApp::Key { key: 2, down: true },
        ToApp::Wheel { clicks: -3 },
        ToApp::Visible { visible: false },
        ToApp::Visible { visible: true },
        ToApp::Close,
    ] {
        app.send(message);
    }
    app.expect_exit_0();
    assert_eq!(
        home.read("messages"),
        "WELCOME 1\nRELEASE 0\nKEY 1 1\nKEY 1 0\nKEY 2 1\nWHEEL -3\n\
         VISIBLE 0\nVISIBLE 1\nCLOSE\n"
    );
}

#[test]
fn wheel_changes_the_colour() {
    let home = Home::new();
    let (mut app, first) = welcomed(&home);
    let start = app.colour(first);

    // The host still holds the first buffer, so the app must use the other.
    app.send(ToApp::Wheel { clicks: 1 });
    let second = app.expect_frame();
    assert_ne!(second, first);
    let turned = app.colour(second);
    assert_ne!(turned, start);
    assert_eq!(app.colour(first), start);

    // Now it holds both: nothing may be drawn.
    app.send(ToApp::Wheel { clicks: -3 });
    app.expect_silence(QUIET);
    assert_eq!(app.colour(first), start);
    assert_eq!(app.colour(second), turned);

    app.send(ToApp::Release { buffer: first });
    assert_eq!(app.expect_frame(), first);
    let back = app.colour(first);
    assert_ne!(back, turned);
    assert_eq!(app.colour(second), turned);

    // Hidden, it must not draw, even into a released buffer.
    app.send(ToApp::Visible { visible: false });
    app.send(ToApp::Release { buffer: second });
    app.send(ToApp::Wheel { clicks: 2 });
    app.expect_silence(QUIET);
    assert_eq!(app.colour(second), turned);
    app.send(ToApp::Visible { visible: true });
    assert_eq!(app.expect_frame(), second);
    assert_ne!(app.colour(second), back);
    app.hang_up_and_expect_exit_0();
}

#[test]
fn each_key_down_changes_the_colour() {
    let home = Home::new();
    let (mut app, mut buffer) = welcomed(&home);
    let mut colour = app.colour(buffer);
    app.send(ToApp::Release { buffer });
    for key in [1, 2, 1, 1] {
        app.send(ToApp::Key { key, down: true });
        buffer = app.expect_frame();
        let next = app.colour(buffer);
        assert_ne!(next, colour, "key {key}");
        colour = next;
        app.send(ToApp::Release { buffer });
        app.send(ToApp::Key { key, down: false });
        app.expect_silence(QUIET);
    }
    app.hang_up_and_expect_exit_0();
}

#[test]
fn close_exits_0_and_saves_a_counter() {
    let home = Home::new();
    for count in ["1", "2"] {
        let (mut app, _) = welcomed(&home);
        app.send(ToApp::Close);
        app.expect_exit_0();
        assert_eq!(home.read("counter"), count);
    }
}

#[test]
fn crash_ends_by_a_signal() {
    let home = Home::new();
    let mut app = App::start("crash", &home);
    app.expect_hello();
    app.expect_silence(QUIET);
    assert!(app.running());
    app.send(ToApp::Welcome);
    let status = app.exit();
    assert_eq!(status.signal(), Some(libc::SIGABRT), "{status}");
}

#[test]
fn freeze_ignores_close_and_stops_reading() {
    let home = Home::new();
    let mut app = App::start("freeze", &home);
    app.expect_hello();
    app.send(ToApp::Welcome);
    app.send(ToApp::Close);
    let closed = Instant::now();

    let mut sent = 0;
    let full = loop {
        match app.try_send(ToApp::Wheel { clicks: 1 }) {
            Ok(()) => sent += 1,
            Err(e) => break e,
        }
        assert!(sent < 1_000_000, "the socket never filled");
    };
    assert_eq!(full.kind(), io::ErrorKind::WouldBlock);
    sleep((closed + Duration::from_millis(2500)).saturating_duration_since(Instant::now()));
    // A reader would have made room by now.
    let still = app.try_send(ToApp::Close).unwrap_err();
    assert_eq!(still.kind(), io::ErrorKind::WouldBlock);
    assert!(app.running());
    assert!(!home.0.join("messages").exists());

    app.socket = None;
    sleep(QUIET);
    assert!(app.running(), "hanging up must not end it");
}

#[test]
fn badmsg_sends_7_bytes() {
    let home = Home::new();
    let mut app = App::start("badmsg", &home);
    app.expect_hello();
    app.send(ToApp::Welcome);
    let bytes = app.receive(LIMIT).expect("no message in time");
    assert_eq!(bytes.len(), 7, "{bytes:?}");
    app.expect_silence(QUIET);
    app.hang_up_and_expect_exit_0();
}

#[test]
fn nohello_sends_nothing_and_is_still_running_after_1_second() {
    let home = Home::new();
    let mut app = App::start("nohello", &home);
    app.expect_silence(Duration::from_secs(1));
    assert!(app.running());
    app.hang_up_and_expect_exit_0();
}

/// The state, parent and group of a process, from `/proc`.
fn process(pid: libc::pid_t) -> (String, libc::pid_t, libc::pid_t) {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let mut fields = stat.rsplit_once(") ").unwrap().1.split(' ');
    let state = fields.next().unwrap().to_owned();
    let parent = fields.next().unwrap().parse().unwrap();
    let group = fields.next().unwrap().parse().unwrap();
    (state, parent, group)
}

fn assert_alive_in_group(pid: libc::pid_t, group: libc::pid_t) {
    let (state, _, its_group) = process(pid);
    assert!(state != "Z" && state != "X", "the child is dead: {state}");
    assert_eq!(its_group, group);
}

fn left_child(home: &Path) -> libc::pid_t {
    fs::read_to_string(home.join("child"))
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn fork_leaves_a_child_running() {
    // CLOSE ends the parent only.
    let home = Home::new();
    let mut app = App::start("fork", &home);
    app.expect_hello();
    let parent = libc::pid_t::try_from(app.child.id()).unwrap();
    let child = left_child(&home.0);
    assert_ne!(child, parent);
    assert_eq!(process(child).1, parent);
    assert_alive_in_group(child, parent);
    app.send(ToApp::Welcome);
    app.send(ToApp::Close);
    app.expect_exit_0();
    sleep(QUIET);
    assert_alive_in_group(child, parent);
    assert_eq!(home.read("messages"), "WELCOME 1\nCLOSE\n");

    // Hanging up ends neither.
    let home = Home::new();
    let mut app = App::start("fork", &home);
    app.expect_hello();
    let parent = libc::pid_t::try_from(app.child.id()).unwrap();
    let child = left_child(&home.0);
    app.socket = None;
    sleep(QUIET);
    assert!(app.running());
    assert_alive_in_group(child, parent);
}

#[test]
fn reuse_sends_the_same_buffer_twice_back_to_back() {
    let home = Home::new();
    let mut app = App::start("reuse", &home);
    app.expect_hello();
    app.expect_silence(QUIET);
    app.send(ToApp::Welcome);
    app.expect(FromApp::Frame { buffer: 0 });
    // The second needs no RELEASE.
    app.expect(FromApp::Frame { buffer: 0 });
    app.expect_silence(QUIET);
    app.hang_up_and_expect_exit_0();
}

#[test]
fn early_sends_frame_before_welcome() {
    let home = Home::new();
    let mut app = App::start("early", &home);
    app.expect_hello();
    app.expect(FromApp::Frame { buffer: 0 });
    app.expect_silence(QUIET);
    app.hang_up_and_expect_exit_0();
}

#[test]
fn badbuffer_sends_frame_2() {
    let home = Home::new();
    let mut app = App::start("badbuffer", &home);
    app.expect_hello();
    app.expect_silence(QUIET);
    app.send(ToApp::Welcome);
    app.expect(FromApp::Frame { buffer: 2 });
    app.expect_silence(QUIET);
    app.hang_up_and_expect_exit_0();
}

#[test]
fn badversion_sends_hello_2() {
    let home = Home::new();
    let mut app = App::start("badversion", &home);
    app.expect(FromApp::Hello { version: 2 });
    app.expect_silence(QUIET);
    app.hang_up_and_expect_exit_0();
}
