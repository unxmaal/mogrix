//! Runs apps in a `Session`: `mogrix-testapp`, and short Python peers where a
//! test needs exact control of what an app does.

use mogrix_apphost::proto::ProtoError;
use mogrix_apphost::session::{Event, Fault, Reason, Session};
use mogrix_apphost::spawn::SpawnSpec;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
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
