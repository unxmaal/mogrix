//! Closing, freezing and idling: how a `Session` ends an app, and what the
//! player's input does on the way. Peers are `mogrix-testapp` and short Python
//! programs.

use mogrix_apphost::proto::ProtoError;
use mogrix_apphost::session::{Event, Fault, Key, Reason, Session};
use mogrix_apphost::spawn::SpawnSpec;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The longest any wait may take.
const LIMIT: Duration = Duration::from_secs(5);
const CLOSE_LIMIT: Duration = Duration::from_secs(2);
const IDLE_LIMIT: Duration = Duration::from_secs(300);
const MS: Duration = Duration::from_millis(1);
const CLOSE_TIMEOUT: Event = Event::Ended(Reason::CloseTimeout);

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A folder for one test, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("close-{}-{n}", std::process::id()));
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

/// Dead, though perhaps not reaped: a child of the app's is not ours to reap.
fn dies(pid: u32) {
    until("a process to die", || {
        matches!(state_of(pid), None | Some('Z' | 'X')).then_some(())
    });
}

/// Dead and reaped.
fn is_reaped(pid: u32) {
    until("the app to be reaped", || {
        state_of(pid).is_none().then_some(())
    });
}

/// As `is_reaped`, for an app the session had to kill: the polls that follow
/// its death reap it.
fn polls_reap(session: &mut Session, pid: u32) {
    until("the app to be reaped", || {
        assert_eq!(session.poll(Instant::now()), []);
        state_of(pid).is_none().then_some(())
    });
}

/// What every Python peer starts with. The alarm ends a peer, and the test
/// with it, if the host ever waits for one.
const PEER: &str = r#"
import mmap, os, signal, socket, struct, time
signal.alarm(20)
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
    return struct.unpack('<HHi', s.recv(16))

def welcome():
    send(1, 1)
    assert receive() == (101, 1, 0)

# Every message up to and with CLOSE, written to `log`.
def log_to_close():
    log = ''
    while True:
        t, a, b = receive()
        log += '%d %d %d\n' % (t, a, b)
        if t == 105:
            break
    note('log', log)

def leave_child():
    child = os.fork()
    if child == 0:
        time.sleep(30)
        os._exit(0)
    note('child_pid', str(child))

note('pid', str(os.getpid()))
"#;

fn start(folder: &Folder, program: &str, args: &[&str], now: Instant) -> Session {
    let spec = SpawnSpec {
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
    };
    Session::start(spec, now).unwrap()
}

fn testapp(folder: &Folder, mode: &str) -> Session {
    let program = env!("CARGO_BIN_EXE_mogrix-testapp");
    start(folder, program, &[mode], Instant::now())
}

fn peer_at(folder: &Folder, body: &str, now: Instant) -> Session {
    let script = format!("{PEER}{body}");
    start(folder, "/usr/bin/python3", &["-c", &script], now)
}

fn peer(folder: &Folder, body: &str) -> Session {
    peer_at(folder, body, Instant::now())
}

/// Welcomed, then deaf, with a child in its group.
const FROZEN_WITH_CHILD: &str = "leave_child()\nwelcome()\ntime.sleep(30)";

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

/// The poll that takes the HELLO and answers it.
fn greet(session: &mut Session, now: Instant) {
    assert!(readable(session, LIMIT), "no HELLO");
    assert_eq!(session.poll(now), []);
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

fn ends(events: &[Event]) -> Vec<Reason> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Ended(reason) => Some(*reason),
            Event::Frame | Event::Preparing => None,
        })
        .collect()
}

/// Nothing that is done to an app that is over says or does anything more.
fn assert_over(session: &mut Session) {
    let later = Instant::now() + IDLE_LIMIT * 2;
    session.close(later);
    session.send_key(Key::Select, true, later);
    session.send_wheel(1, later);
    session.set_visible(false, later);
    assert_eq!(session.poll(later), []);
    assert_eq!(session.poll(later + CLOSE_LIMIT * 2), []);
}

#[test]
fn polite_close() {
    // The app saves and exits.
    let folder = Folder::new();
    let mut session = testapp(&folder, "good");
    greet(&mut session, Instant::now());
    let pid = session_pid(&folder);
    session.close(Instant::now());
    session.close(Instant::now());
    assert_eq!(
        ends(&to_the_end(&mut session)),
        [Reason::Exited(0)],
        "after CLOSE"
    );
    assert_eq!(folder.read("counter"), "1");
    assert_eq!(folder.read("messages").matches("CLOSE").count(), 1);
    assert_over(&mut session);
    is_reaped(pid);

    // Closed before HELLO: CLOSE follows WELCOME, and the frame the app sends
    // before it reads CLOSE is taken.
    let folder = Folder::new();
    let mut session = testapp(&folder, "good");
    session.close(Instant::now());
    let events = to_the_end(&mut session);
    assert_eq!(events.last(), Some(&Event::Ended(Reason::Exited(0))));
    assert_eq!(folder.read("counter"), "1");
    assert!(folder.read("messages").starts_with("WELCOME 1\n"));

    // Input before WELCOME is dropped; being hidden is not forgotten. Input
    // after CLOSE is dropped.
    let folder = Folder::new();
    let mut session = peer(&folder, "welcome()\nlog_to_close()");
    let now = Instant::now();
    session.send_key(Key::Back, true, now);
    session.send_wheel(9, now);
    session.set_visible(false, now);
    greet(&mut session, now);
    session.set_visible(false, now);
    session.send_key(Key::Select, true, now);
    session.send_key(Key::Back, false, now);
    session.send_wheel(-3, now);
    session.set_visible(true, now);
    session.close(now);
    session.send_key(Key::Select, false, now);
    session.send_wheel(1, now);
    assert_eq!(to_the_end(&mut session), [Event::Ended(Reason::Exited(0))]);
    assert_eq!(
        folder.read("log"),
        "106 0 0\n103 1 1\n103 2 0\n104 0 -3\n106 0 1\n105 0 0\n"
    );

    // It is gone already: its own end is what is reported.
    let folder = Folder::new();
    let mut session = peer(&folder, "welcome()\nos._exit(3)");
    greet(&mut session, Instant::now());
    let pid = folder.pid("pid");
    dies(pid);
    session.send_wheel(1, Instant::now());
    session.close(Instant::now());
    assert_eq!(
        session.poll(Instant::now()),
        [Event::Ended(Reason::Exited(3))]
    );
    assert_over(&mut session);

    // The protocol still holds after CLOSE.
    let folder = Folder::new();
    let mut session = peer(
        &folder,
        "welcome()\nlog_to_close()\nsend(1, 1)\ntime.sleep(30)",
    );
    greet(&mut session, Instant::now());
    session.close(Instant::now());
    assert_eq!(
        to_the_end(&mut session),
        [Event::Ended(Reason::BadMessage(Fault::SecondHello))]
    );

    let folder = Folder::new();
    let mut session = peer(
        &folder,
        "welcome()\nlog_to_close()\ns.send(bytes(7))\ntime.sleep(30)",
    );
    greet(&mut session, Instant::now());
    session.close(Instant::now());
    let wrong_size = Fault::Malformed(ProtoError::WrongSize(7));
    assert_eq!(
        to_the_end(&mut session),
        [Event::Ended(Reason::BadMessage(wrong_size))]
    );
}

/// The id of the testapp that runs in `folder`.
fn session_pid(folder: &Folder) -> u32 {
    let wanted = folder.0.as_os_str().as_encoded_bytes();
    let wanted = [b"HOME=".as_slice(), wanted].concat();
    until("the app's process", || {
        fs::read_dir("/proc").unwrap().find_map(|entry| {
            let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let env = fs::read(format!("/proc/{pid}/environ")).ok()?;
            env.split(|&b| b == 0)
                .any(|entry| entry == wanted)
                .then_some(pid)
        })
    })
}

#[test]
fn frozen_app_is_killed_after_2_seconds() {
    let folder = Folder::new();
    let mut session = testapp(&folder, "freeze");
    greet(&mut session, Instant::now());
    let pid = session_pid(&folder);
    let closed = Instant::now();
    session.close(closed);
    assert_eq!(session.poll(closed), []);
    // A second CLOSE does not start the time again.
    session.close(closed + CLOSE_LIMIT - MS);
    assert_eq!(session.poll(closed + CLOSE_LIMIT - MS), []);
    assert_eq!(session.poll(closed + CLOSE_LIMIT), [CLOSE_TIMEOUT]);
    assert_over(&mut session);
    polls_reap(&mut session, pid);

    // No HELLO at all: the 2 seconds hold, not what is left of the 5 for HELLO.
    let folder = Folder::new();
    let started = Instant::now();
    let mut session = peer_at(&folder, "time.sleep(30)", started);
    let pid = folder.pid("pid");
    session.close(started + secs(4));
    assert_eq!(session.poll(started + secs(5)), []);
    assert_eq!(session.poll(started + secs(6)), [CLOSE_TIMEOUT]);
    assert_over(&mut session);
    polls_reap(&mut session, pid);

    // It closes its socket instead of exiting.
    let folder = Folder::new();
    let mut session = peer(&folder, "welcome()\ns.close()\ntime.sleep(30)");
    greet(&mut session, Instant::now());
    assert!(readable(&session, LIMIT));
    let closed = Instant::now();
    session.close(closed);
    assert_eq!(session.poll(closed), []);
    assert_eq!(session.poll(closed + CLOSE_LIMIT - MS), []);
    assert_eq!(session.poll(closed + CLOSE_LIMIT), [CLOSE_TIMEOUT]);
}

#[test]
fn children_are_killed_too() {
    // By a CLOSE that is not obeyed.
    let folder = Folder::new();
    let mut session = peer(&folder, FROZEN_WITH_CHILD);
    greet(&mut session, Instant::now());
    let child = folder.pid("child_pid");
    let closed = Instant::now();
    session.close(closed);
    assert_eq!(session.poll(closed + CLOSE_LIMIT), [CLOSE_TIMEOUT]);
    dies(child);

    // By idling.
    let folder = Folder::new();
    let started = Instant::now();
    let mut session = peer_at(&folder, FROZEN_WITH_CHILD, started);
    greet(&mut session, started);
    let child = folder.pid("child_pid");
    assert_eq!(session.poll(started + IDLE_LIMIT), []);
    assert_eq!(
        session.poll(started + IDLE_LIMIT + CLOSE_LIMIT),
        [CLOSE_TIMEOUT]
    );
    dies(child);

    // By an app that obeys CLOSE and leaves its child behind.
    let folder = Folder::new();
    let mut session = peer(&folder, "leave_child()\nwelcome()\nlog_to_close()");
    greet(&mut session, Instant::now());
    let child = folder.pid("child_pid");
    session.close(Instant::now());
    assert_eq!(to_the_end(&mut session), [Event::Ended(Reason::Exited(0))]);
    dies(child);

    // By dropping the session.
    let folder = Folder::new();
    let mut session = peer(&folder, FROZEN_WITH_CHILD);
    greet(&mut session, Instant::now());
    let child = folder.pid("child_pid");
    drop(session);
    dies(child);
}

#[test]
fn no_zombie_is_left() {
    // Exit after CLOSE.
    let folder = Folder::new();
    let mut session = peer(&folder, "welcome()\nlog_to_close()");
    greet(&mut session, Instant::now());
    let pid = folder.pid("pid");
    session.close(Instant::now());
    to_the_end(&mut session);
    is_reaped(pid);

    // Killed after CLOSE: the polls that follow reap it, with no drop.
    let folder = Folder::new();
    let mut session = peer(&folder, "welcome()\ntime.sleep(30)");
    greet(&mut session, Instant::now());
    let pid = folder.pid("pid");
    let closed = Instant::now();
    session.close(closed);
    assert_eq!(session.poll(closed + CLOSE_LIMIT), [CLOSE_TIMEOUT]);
    polls_reap(&mut session, pid);
    assert!(!readable(&session, Duration::ZERO), "fd is left readable");

    // Exited, never polled, then dropped.
    let folder = Folder::new();
    let session = peer(&folder, "os._exit(0)");
    let pid = folder.pid("pid");
    dies(pid);
    drop(session);
    is_reaped(pid);

    // Closed and dropped before the 2 seconds are over.
    let folder = Folder::new();
    let mut session = peer(&folder, "welcome()\ntime.sleep(30)");
    greet(&mut session, Instant::now());
    let pid = folder.pid("pid");
    session.close(Instant::now());
    drop(session);
    is_reaped(pid);
}

#[test]
fn idle_5_minutes_closes() {
    // The app obeys. Nothing but CLOSE is sent to it.
    let folder = Folder::new();
    let started = Instant::now();
    let mut session = peer_at(&folder, "welcome()\nlog_to_close()", started);
    greet(&mut session, started);
    assert_eq!(session.poll(started + IDLE_LIMIT - MS), []);
    sleep(Duration::from_millis(100));
    assert!(!folder.0.join("log").exists(), "closed early");
    assert_eq!(session.unused(), None);
    assert_eq!(session.poll(started + IDLE_LIMIT), []);
    assert_eq!(session.unused(), Some(IDLE_LIMIT));
    assert_eq!(to_the_end(&mut session), [Event::Ended(Reason::Exited(0))]);
    assert_eq!(folder.read("log"), "105 0 0\n");

    // The app does not. Later polls do not start the 2 seconds again, and its
    // frames are not input.
    let folder = Folder::new();
    let started = Instant::now();
    let mut session = peer_at(
        &folder,
        r#"
welcome()
send(2, 0)
note('sent')
time.sleep(30)
"#,
        started,
    );
    greet(&mut session, started);
    folder.wait_for("sent");
    assert_eq!(session.poll(started + IDLE_LIMIT - MS), [Event::Frame]);
    let closed = started + IDLE_LIMIT;
    assert_eq!(session.poll(closed), []);
    assert_eq!(session.poll(closed + CLOSE_LIMIT - MS), []);
    assert_eq!(session.poll(closed + CLOSE_LIMIT), [CLOSE_TIMEOUT]);
    assert_over(&mut session);
}

#[test]
fn input_resets_idle() {
    let folder = Folder::new();
    let started = Instant::now();
    let mut session = peer_at(&folder, "welcome()\nlog_to_close()", started);
    // Input counts even when it comes too soon to be passed on.
    session.send_wheel(1, started + secs(2));
    greet(&mut session, started + secs(2));
    assert_eq!(session.poll(started + secs(2) + IDLE_LIMIT - MS), []);
    session.send_key(Key::Select, true, started + secs(200));
    assert_eq!(session.poll(started + secs(499)), []);
    session.send_wheel(2, started + secs(400));
    assert_eq!(session.poll(started + secs(699)), []);
    session.send_key(Key::Select, false, started + secs(600));
    // Hiding and showing the app is not input.
    session.set_visible(false, started + secs(800));
    session.set_visible(true, started + secs(850));
    assert_eq!(session.poll(started + secs(900) - MS), []);
    // CLOSE goes now, so this wheel is dropped.
    assert_eq!(session.poll(started + secs(900)), []);
    session.send_wheel(3, started + secs(901));
    assert_eq!(to_the_end(&mut session), [Event::Ended(Reason::Exited(0))]);
    assert_eq!(
        folder.read("log"),
        "103 1 1\n104 0 2\n103 1 0\n106 0 0\n106 0 1\n105 0 0\n"
    );
}

#[test]
fn input_after_close_does_not_reach_the_app() {
    let folder = Folder::new();
    // It keeps reading after CLOSE, until nothing has come for a while.
    let mut session = peer(
        &folder,
        r#"
welcome()
s.settimeout(0.3)
log = ''
try:
    while True:
        log += '%d %d %d\n' % struct.unpack('<HHi', s.recv(16))
except TimeoutError:
    pass
note('log', log)
"#,
    );
    greet(&mut session, Instant::now());
    let now = Instant::now();
    session.send_wheel(1, now);
    session.close(now);
    session.send_wheel(2, now);
    session.send_key(Key::Back, true, now);
    assert_eq!(to_the_end(&mut session), [Event::Ended(Reason::Exited(0))]);
    assert_eq!(folder.read("log"), "104 0 1\n105 0 0\n");
}

#[test]
fn full_socket_ends_it() {
    let full = Event::Ended(Reason::Io(io::ErrorKind::WouldBlock));
    let sends: [fn(&mut Session, u32); 3] = [
        |session, _| session.send_wheel(1, Instant::now()),
        |session, i| session.send_key(Key::Select, i % 2 == 0, Instant::now()),
        |session, i| session.set_visible(i % 2 == 1, Instant::now()),
    ];
    for send in sends {
        let folder = Folder::new();
        let mut session = peer(&folder, "welcome()\ntime.sleep(30)");
        greet(&mut session, Instant::now());
        let pid = folder.pid("pid");
        let started = Instant::now();
        for i in 0..10_000 {
            send(&mut session, i);
        }
        assert!(started.elapsed() < LIMIT, "a send waited");
        // It is killed at once, so `fd` tells the main loop.
        assert!(readable(&session, LIMIT));
        session.close(Instant::now());
        assert_eq!(session.poll(Instant::now()), [full]);
        assert_over(&mut session);
        polls_reap(&mut session, pid);
    }
}

#[test]
fn drop_kills_the_app() {
    // Running, and deaf.
    let folder = Folder::new();
    let mut session = testapp(&folder, "freeze");
    greet(&mut session, Instant::now());
    let pid = session_pid(&folder);
    let started = Instant::now();
    drop(session);
    // Far more than drop's bound, so that a busy machine passes.
    assert!(started.elapsed() < LIMIT);
    is_reaped(pid);

    // Before it has said anything.
    let folder = Folder::new();
    let session = peer(&folder, "time.sleep(30)");
    let pid = folder.pid("pid");
    drop(session);
    is_reaped(pid);

    // While it writes without end to its log.
    let folder = Folder::new();
    let session = peer(&folder, "while True:\n    os.write(1, b'x' * 65536)");
    let pid = folder.pid("pid");
    let started = Instant::now();
    drop(session);
    assert!(started.elapsed() < LIMIT);
    is_reaped(pid);
}
