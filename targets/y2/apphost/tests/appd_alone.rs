//! What the launcher leaves open, and that it sleeps. Alone in its file,
//! because other tests open files.

mod common;

use common::{answer, connect, until, Folder, Launcher, Player};
use mogrix_apphost::sys;
use mogrix_apphost::wire::Request;
use mogrix_apphost::wire::{Answer, End, Start};
use std::fs::{self, File};
use std::os::fd::AsFd;
use std::thread::sleep;
use std::time::Duration;

fn open_files() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

/// How often a thread has gone to sleep by itself or been put to sleep.
fn switches(task: libc::pid_t) -> u64 {
    let status = fs::read_to_string(format!("/proc/self/task/{task}/status")).unwrap();
    let counts = status.lines().filter_map(|line| {
        let (name, count) = line.split_once(':')?;
        name.ends_with("ctxt_switches")
            .then(|| count.trim().parse::<u64>().unwrap())
    });
    counts.sum()
}

/// The threads of this process with this name.
fn tasks_named(name: &str) -> Vec<libc::pid_t> {
    let tasks = fs::read_dir("/proc/self/task").unwrap();
    tasks
        .filter_map(|task| {
            let path = task.unwrap().path();
            let found = fs::read_to_string(path.join("comm")).ok()?;
            (found.trim_end() == name).then(|| path.file_name()?.to_str()?.parse().ok())?
        })
        .collect()
}

#[test]
fn nothing_wakes_the_launcher_while_nothing_happens() {
    let folder = Folder::new();
    folder.install("stay", "", "exec sleep 60");
    let launcher = Launcher::start(folder.config());
    let stays_asleep = |tasks: &[libc::pid_t], when: &str| {
        // It may still be busy with what came last.
        sleep(Duration::from_millis(300));
        let count = || tasks.iter().map(|&task| switches(task)).sum::<u64>();
        let before = count();
        assert!(before > 0);
        sleep(Duration::from_secs(2));
        assert_eq!(count(), before, "{when}");
    };
    stays_asleep(&[launcher.task], "without an app");
    let player = Player::start(&folder.socket(), "stay");
    // A thread names itself as it begins.
    let mut tasks = until("the log's thread", || {
        let tasks = tasks_named("app-log");
        (!tasks.is_empty()).then_some(tasks)
    });
    assert_eq!(tasks.len(), 1);
    tasks.push(launcher.task);
    stays_asleep(&tasks, "with an app");
    drop(player);
    stays_asleep(&[launcher.task], "after an app");
}

/// One start or attempt. `way` says how it goes.
fn attempt(folder: &Folder, key: &File, way: usize) {
    let socket = folder.socket();
    match way {
        // An app that ends, with everything it can be given.
        0 => {
            let player = Player::ask(&socket, "all", true, Some(key));
            player.expect_started();
            assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
        }
        // The player goes: later, at once, and before it asks.
        1 => drop(Player::start(&socket, "stay")),
        2 => drop(Player::ask(&socket, "stay", false, None)),
        3 => drop(connect(&socket)),
        // Silence, with files that come too late to be asked for.
        4 => {
            let peer = connect(&socket);
            assert!(matches!(answer(peer.as_fd()), Some(Answer::Refused(_))));
        }
        // Refused with all four files.
        5 => {
            let player = Player::ask(&socket, "missing", true, Some(key));
            assert!(matches!(player.answer(), Some(Answer::Refused(_))));
        }
        6 => {
            let player = Player::ask(&socket, "stay", true, Some(key));
            assert!(matches!(player.answer(), Some(Answer::Refused(_))));
        }
        // A program that cannot be run.
        7 => {
            let player = Player::ask(&socket, "broken", false, None);
            assert!(matches!(player.answer(), Some(Answer::Refused(_))));
        }
        // Too many files, files without a message, and too long a message.
        8..=10 => {
            let peer = connect(&socket);
            let (files, message) = match way {
                8 => (vec![key.as_fd(); 9], &b"{}"[..]),
                9 => (vec![key.as_fd(); 4], &b""[..]),
                _ => (vec![key.as_fd(); 4], &[b' '; 5000][..]),
            };
            sys::send_with_files(peer.as_fd(), message, &files).unwrap();
            assert!(matches!(answer(peer.as_fd()), Some(Answer::Refused(_))));
        }
        // A second app, and a second message with files.
        11 => {
            let first = Player::start(&socket, "stay");
            let second = Player::ask(&socket, "all", true, Some(key));
            assert!(matches!(second.answer(), Some(Answer::Refused(_))));
            sys::send_with_files(first.connection.as_fd(), b"{}", &[key.as_fd(); 4]).unwrap();
            assert!(matches!(first.answer(), Some(Answer::Refused(_))));
        }
        // Two messages at once, so that the second waits when the app starts.
        12 => {
            let peer = connect(&socket);
            let player = Player::ask_on(peer, "stay", false, None);
            let start = Start {
                id: "stay".to_owned(),
                sound: false,
                key: false,
                reads: false,
                near: false,
                document: None,
            };
            let again = Request::start(start);
            // The first may have been refused and closed by now.
            let _ = again.send(player.connection.as_fd(), &[key.as_fd(); 4]);
            until("the end", || {
                sys::hung_up(player.connection.as_fd())
                    .unwrap()
                    .then_some(())
            });
        }
        _ => unreachable!(),
    }
}

#[test]
fn no_file_is_left_open_whatever_a_peer_does() {
    let folder = Folder::new();
    let both = r#","sound":true,"key_file":"token""#;
    folder.install("all", both, "exit 0");
    folder.install("stay", "", "exec sleep 60");
    folder.install("broken", "", "");
    let program = folder.0.join("apps/broken/1-00000000/run");
    fs::write(program, "#!/no/such/shell\n").unwrap();
    fs::write(folder.0.join("key"), "secret").unwrap();
    let key = File::open(folder.0.join("key")).unwrap();
    let mut config = folder.config();
    config.ask_limit = Duration::from_millis(50);
    let _launcher = Launcher::start(config);
    // The launcher may still be closing the connection that found it there.
    let settle = |expected: usize, what: &str| {
        until(what, || (open_files() == expected).then_some(()));
    };
    sleep(Duration::from_millis(200));
    let before = open_files();
    for way in 0..=12 {
        for _ in 0..5 {
            attempt(&folder, &key, way);
        }
        settle(before, &format!("all files to be closed in way {way}"));
    }
}
