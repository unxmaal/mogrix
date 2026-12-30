//! A hundred sessions, ended in every way, leave no file, thread or zombie.
//! Alone in its file, because other tests open files and start processes.

use mogrix_apphost::session::{Event, Key, Reason, Session};
use mogrix_apphost::spawn::SpawnSpec;
use std::fs;
use std::io;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(5);

fn count(folder: &str) -> usize {
    fs::read_dir(folder).unwrap().count()
}

/// Processes whose parent is this one, dead or alive.
fn children() -> Vec<String> {
    let me = std::process::id().to_string();
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.parse::<u32>().ok()?;
            let stat = fs::read_to_string(format!("/proc/{name}/stat")).ok()?;
            let parent = stat.rsplit_once(") ")?.1.split(' ').nth(1)?;
            (parent == me).then_some(stat)
        })
        .collect()
}

fn start(folder: &Path, mode: &str) -> Session {
    let spec = SpawnSpec {
        program: env!("CARGO_BIN_EXE_mogrix-testapp").into(),
        args: vec![mode.into()],
        app_dir: folder.join("app"),
        state_dir: folder.to_owned(),
        log: folder.join("app.log"),
        user: None,
        max_processes: None,
        sound: false,
        reads: false,
        near: false,
        network: false,
        document: None,
    };
    Session::start(spec, Instant::now()).unwrap()
}

/// Polls until something is reported, with `later` added to the time.
fn event(session: &mut Session, later: Duration) -> Vec<Event> {
    let end = Instant::now() + LIMIT;
    loop {
        let events = session.poll(Instant::now() + later);
        if !events.is_empty() {
            return events;
        }
        assert!(Instant::now() < end, "nothing happened");
        sleep(Duration::from_millis(1));
    }
}

/// The end, with any frames before it.
fn end(session: &mut Session, later: Duration) -> Reason {
    loop {
        for event in event(session, later) {
            if let Event::Ended(reason) = event {
                return reason;
            }
        }
    }
}

/// Polls until `$HOME/messages` shows that the app has been welcomed.
fn welcomed(session: &mut Session, folder: &Path) {
    let end = Instant::now() + LIMIT;
    while !fs::read_to_string(folder.join("messages")).is_ok_and(|m| m.contains("WELCOME")) {
        session.poll(Instant::now());
        assert!(Instant::now() < end, "no WELCOME");
        sleep(Duration::from_millis(1));
    }
}

fn one(folder: &Path, way: usize) {
    let second = Duration::from_secs(1);
    match way {
        // Closed, and it obeys. It leaves a child behind in its group.
        0 => {
            let mut session = start(folder, "fork");
            welcomed(&mut session, folder);
            session.close(Instant::now());
            assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(0));
        }
        // Closed, and deaf.
        1 => {
            let mut session = start(folder, "freeze");
            session.close(Instant::now());
            assert_eq!(end(&mut session, 2 * second), Reason::CloseTimeout);
        }
        // Idle.
        2 => {
            let mut session = start(folder, "good");
            welcomed(&mut session, folder);
            session.poll(Instant::now() + 300 * second);
            assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(0));
        }
        3 => {
            let mut session = start(folder, "crash");
            assert_eq!(
                end(&mut session, Duration::ZERO),
                Reason::Killed(libc::SIGABRT)
            );
        }
        // A full socket. `freeze` is welcomed, but never reads.
        4 => {
            let mut session = start(folder, "freeze");
            let limit = Instant::now() + LIMIT;
            let full = Reason::Io(io::ErrorKind::WouldBlock);
            loop {
                for _ in 0..1000 {
                    session.send_key(Key::Back, true, Instant::now());
                }
                let events = session.poll(Instant::now());
                if events == [Event::Ended(full)] {
                    break;
                }
                assert_eq!(events, []);
                assert!(Instant::now() < limit, "the socket never filled");
                sleep(Duration::from_millis(1));
            }
        }
        // Dropped while running.
        5 => {
            let mut session = start(folder, "fork");
            welcomed(&mut session, folder);
        }
        // Dropped at once.
        6 => drop(start(folder, "good")),
        // A protocol error.
        7 => {
            let mut session = start(folder, "badversion");
            assert_eq!(end(&mut session, Duration::ZERO), Reason::WrongVersion(2));
        }
        // No HELLO.
        8 => {
            let mut session = start(folder, "nohello");
            assert_eq!(end(&mut session, 5 * second), Reason::NoHello);
        }
        // It cannot be started at all.
        _ => {
            let spec = SpawnSpec {
                program: folder.join("no-such-program"),
                args: Vec::new(),
                app_dir: folder.join("app"),
                state_dir: folder.to_owned(),
                log: folder.join("app.log"),
                user: None,
                max_processes: None,
                sound: false,
                reads: false,
                near: false,
                network: false,
                document: None,
            };
            assert!(Session::start(spec, Instant::now()).is_err());
        }
    }
}

struct Folder(std::path::PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn hundred_sessions_leak_no_files() {
    let root = Folder(std::env::temp_dir().join(format!("leaks-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let files = count("/proc/self/fd");
    let threads = count("/proc/self/task");
    assert_eq!(children(), [""; 0]);

    for i in 0..100 {
        let folder = root.0.join(i.to_string());
        fs::create_dir(&folder).unwrap();
        one(&folder, i % 10);
    }

    // A thread that has been joined can be listed a moment longer.
    let limit = Instant::now() + LIMIT;
    loop {
        let now = (count("/proc/self/fd"), count("/proc/self/task"), children());
        if now == (files, threads, Vec::new()) {
            break;
        }
        assert!(
            Instant::now() < limit,
            "files {files}, threads {threads} before; after: {now:?}"
        );
        sleep(Duration::from_millis(5));
    }
}
