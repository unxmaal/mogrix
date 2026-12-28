//! What needs a process of its own: the channel's thread at rest, and a limit on
//! open files. So this is one test.

use mogrix_apphost::card::Card;
use mogrix_apphost::files::{Files, MAX_MESSAGE};
use mogrix_apphost::sys;
use serde_json::{json, Value};
use std::fs;
use std::os::fd::{AsFd, OwnedFd};
use std::thread::sleep;
use std::time::Duration;

/// The answer's number, and what else it says.
fn next(app: &OwnedFd) -> (Value, Vec<OwnedFd>) {
    let limit = Some(Duration::from_secs(10));
    let ready = sys::wait_readable(&[Some(app.as_fd())], limit).unwrap();
    assert_eq!(ready, [true], "no answer");
    let mut bytes = vec![0; MAX_MESSAGE];
    let packet = sys::receive_with_files(app.as_fd(), &mut bytes);
    let packet = packet.unwrap().expect("closed");
    let answer = serde_json::from_slice(&bytes[..packet.length]).unwrap();
    (answer, packet.files)
}

fn ask(app: &OwnedFd, n: usize) {
    let request = json!({"n": n, "ask": "open", "card": "one", "path": "take"});
    sys::send_now(app.as_fd(), request.to_string().as_bytes()).unwrap();
}

/// How often the channel's thread has gone to sleep.
fn rests() -> String {
    let tasks = fs::read_dir("/proc/self/task").unwrap().flatten();
    let mut own = tasks
        .map(|task| task.path())
        .filter(|task| fs::read_to_string(task.join("comm")).unwrap() == "app-files\n");
    let task = own.next().expect("no thread of its own");
    assert!(own.next().is_none(), "more than one thread");
    let status = fs::read_to_string(task.join("status")).unwrap();
    let line = status.lines().find(|l| l.starts_with("voluntary_ctxt"));
    line.unwrap().to_owned()
}

#[test]
fn an_idle_app_costs_nothing_and_a_greedy_one_is_told() {
    let folder = std::env::temp_dir().join(format!("files-alone-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("take"), "").unwrap();
    let (host, app) = sys::socket_pair().unwrap();
    let card = Card {
        id: "one".into(),
        root: folder.clone(),
        mount: None,
    };
    let files = Files::start(host, Some(card)).unwrap();
    ask(&app, 0);
    next(&app);
    sleep(Duration::from_millis(100));
    let before = rests();
    sleep(Duration::from_millis(500));
    assert_eq!(rests(), before, "it looks around while nothing is asked");

    let limit = libc::rlimit {
        rlim_cur: 40,
        rlim_max: 40,
    };
    // SAFETY: the limit is valid for reading.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
    let too_many = |n| json!({"n": n, "error": "too_many"});
    // The host can open no more: this process has the app's files too.
    let mut held = Vec::new();
    let refused = (1..60).find(|&n| {
        ask(&app, n);
        let (answer, files) = next(&app);
        held.extend(files);
        answer != json!({"n": n, "open": true}) && answer == too_many(n)
    });
    assert!(refused.is_some_and(|n| n > 10), "{refused:?}");
    // It can again.
    held.clear();
    ask(&app, 60);
    assert_eq!(next(&app).0, json!({"n": 60, "open": true}));

    // The system lets only so many files be on their way.
    for n in 100..160 {
        ask(&app, n);
    }
    sleep(Duration::from_millis(500));
    let answers: Vec<_> = (100..160).map(|n| (n, next(&app).0)).collect();
    let refused = answers.iter().filter(|(n, a)| *a == too_many(*n)).count();
    let given = answers.iter().filter(|(_, a)| a.get("open").is_some());
    assert_eq!(given.count() + refused, 60, "{answers:?}");
    assert!(refused > 0, "all were sent");
    assert!(!files.is_closed());
    fs::remove_dir_all(&folder).unwrap();
}
