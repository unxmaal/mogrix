//! The channel for the SD card, with the test as the app. A card is a folder.

use mogrix_apphost::card::Card;
use mogrix_apphost::files::{Files, MAX_MESSAGE, SEND_LIMIT};
use mogrix_apphost::sys;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The longest any wait may take.
const LIMIT: Duration = Duration::from_secs(10);
/// Long enough to see that something does not happen.
const A_WHILE: Duration = Duration::from_millis(200);

/// An app, its host's side, and the folder that is the card.
struct App {
    files: Files,
    socket: OwnedFd,
    folder: PathBuf,
    n: u64,
}

impl App {
    fn new() -> App {
        App::with(Some)
    }

    fn with(card: impl FnOnce(Card) -> Option<Card>) -> App {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("files-{}-{n}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("take"), "sound").unwrap();
        let (host, socket) = sys::socket_pair().unwrap();
        let files = Files::start(host, card(self::card(&folder, "one"))).unwrap();
        let n = 0;
        App {
            files,
            socket,
            folder,
            n,
        }
    }

    fn card(&self, id: &str) -> Card {
        card(&self.folder, id)
    }

    fn send(&self, message: &[u8]) {
        sys::AppSocket::new(self.socket.try_clone().unwrap())
            .send(message)
            .unwrap();
    }

    /// The next message, with its file. `None`: the host has closed.
    fn next(&self) -> Option<(Value, Option<File>)> {
        let ready = sys::wait_readable(&[Some(self.socket.as_fd())], Some(LIMIT)).unwrap();
        assert_eq!(ready, [true], "no message");
        let mut bytes = vec![0; MAX_MESSAGE];
        let packet = match sys::receive_with_files(self.socket.as_fd(), &mut bytes) {
            Err(error) if error.kind() == ErrorKind::ConnectionReset => return None,
            packet => packet.unwrap()?,
        };
        assert!(!packet.files_cut && packet.files.len() < 2);
        let message = bytes.get(..packet.length).expect("a message too long");
        let message = serde_json::from_slice(message).unwrap();
        Some((message, packet.files.into_iter().next().map(File::from)))
    }

    fn ask_for(&mut self, mut request: Value) -> (Value, Option<File>) {
        self.n += 1;
        request["n"] = self.n.into();
        self.send(request.to_string().as_bytes());
        let (mut answer, file) = self.next().expect("closed");
        let n = answer.as_object_mut().unwrap().remove("n");
        assert_eq!(n, Some(self.n.into()), "{answer}");
        (answer, file)
    }

    fn ask(&mut self, request: Value) -> Value {
        let (answer, file) = self.ask_for(request);
        assert!(file.is_none());
        answer
    }

    fn open(&mut self, path: &str) -> File {
        let (answer, file) = self.ask_for(open(path));
        assert_eq!(answer, json!({"open": true}));
        file.expect("no file came")
    }

    fn told(&self, what: &str) {
        let (message, file) = self.next().expect("closed");
        assert_eq!(message, json!({ "tell": what }));
        assert!(file.is_none());
    }

    fn release(&self) {
        self.send(br#"{"tell":"card_released"}"#);
    }

    fn silent(&self) {
        let ready = sys::wait_readable(&[Some(self.socket.as_fd())], Some(A_WHILE));
        assert_eq!(ready.unwrap(), [false], "{:?}", self.next());
    }

    fn rings(&self, limit: Duration) -> bool {
        sys::wait_readable(&[Some(self.files.fd())], Some(limit)).unwrap() == [true]
    }

    /// The host has none of the card's files open but `own`, which are the test's.
    fn held(&self, own: usize) {
        // It sends a file and closes its own copy before anybody else can ask.
        self.files.is_free();
        let open = fs::read_dir("/proc/self/fd").unwrap().flatten();
        let held = open
            .filter_map(|fd| fs::read_link(fd.path()).ok())
            .filter(|path| path.starts_with(&self.folder))
            .count();
        assert_eq!(held, own);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn card(folder: &std::path::Path, id: &str) -> Card {
    Card {
        id: id.to_owned(),
        root: folder.to_owned(),
        mount: None,
    }
}

fn open(path: &str) -> Value {
    json!({"ask": "open", "card": "one", "path": path})
}

fn list(path: &str, after: &str) -> Value {
    json!({"ask": "list", "card": "one", "path": path, "after": after})
}

fn error(what: &str) -> Value {
    json!({ "error": what })
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_app_finds_and_reads_what_is_on_the_card() {
    let mut app = App::new();
    assert_eq!(app.ask(json!({"ask": "card"})), json!({"card": "one"}));
    fs::create_dir_all(app.folder.join("FOLDER01/A")).unwrap();
    let file = File::create(app.folder.join("FOLDER01/B.WAV")).unwrap();
    file.set_len(3).unwrap();
    let time = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    file.set_modified(time).unwrap();
    let mut answer = app.ask(list("FOLDER01", ""));
    // When a folder was made is not the test's to say.
    let made = answer["entries"][0].as_object_mut().unwrap();
    assert!(made.remove("modified").unwrap().is_i64());
    assert_eq!(
        answer,
        json!({"entries": [
            {"name": "A", "kind": "dir", "size": 0},
            {"name": "B.WAV", "kind": "file", "size": 3, "modified": 1_000_000_000},
        ], "more": false})
    );
    // `after` may be left out, and what is not known is passed over.
    let mut request = list("FOLDER01", "A");
    request["colour"] = "red".into();
    let one = app.ask(request);
    assert_eq!(one["entries"].as_array().unwrap().len(), 1);
    let whole = app.ask(json!({"ask": "list", "card": "one", "path": "FOLDER01"}));
    assert_eq!(whole["entries"].as_array().unwrap().len(), 2);

    let mut text = String::new();
    app.open("take").read_to_string(&mut text).unwrap();
    assert_eq!(text, "sound");
    app.held(1);
}

#[test]
fn forty_files_are_open_at_once() {
    let mut app = App::new();
    for n in 0..40 {
        fs::write(app.folder.join(format!("{n:02}")), format!("track {n}")).unwrap();
    }
    let place = 5 << 30;
    let long = File::options().write(true).open(app.folder.join("39"));
    long.unwrap().write_all_at(b"end", place).unwrap();
    let mut files: Vec<File> = (0..40).map(|n| app.open(&format!("{n:02}"))).collect();
    let mut last = files.pop().unwrap();
    for (n, file) in files.iter_mut().enumerate().rev() {
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, format!("track {n}"));
        assert!(file.write(b"x").is_err());
    }
    last.seek(SeekFrom::Start(place)).unwrap();
    let mut text = String::new();
    last.read_to_string(&mut text).unwrap();
    assert_eq!(text, "end");
}

#[test]
fn each_trouble_has_its_name() {
    let mut app = App::new();
    fs::create_dir(app.folder.join("dir")).unwrap();
    std::os::unix::fs::symlink("take", app.folder.join("link")).unwrap();
    for (request, trouble) in [
        (open("none"), "not_found"),
        (open("dir"), "not_a_file"),
        (open("link"), "not_a_file"),
        (list("take", ""), "not_a_folder"),
        (open("../take"), "bad_request"),
        (list("/", ""), "bad_request"),
        (
            json!({"ask": "open", "card": "two", "path": "take"}),
            "other_card",
        ),
        (
            json!({"ask": "list", "card": "two", "path": ""}),
            "other_card",
        ),
        (json!({"ask": "open", "path": "take"}), "bad_request"),
        (
            json!({"ask": "open", "card": 1, "path": "take"}),
            "bad_request",
        ),
        (json!({"ask": "open", "card": "one"}), "bad_request"),
        (
            json!({"ask": "list", "card": "one", "path": "", "after": 1}),
            "bad_request",
        ),
        (
            json!({"ask": "write", "card": "one", "path": "take"}),
            "bad_request",
        ),
        (json!({"ask": 1}), "bad_request"),
        (json!({}), "bad_request"),
    ] {
        assert_eq!(app.ask(request.clone()), error(trouble), "{request}");
    }
    assert!(app.files.is_free(), "nothing was opened");
    let mut app = App::with(|_| None);
    assert_eq!(app.ask(json!({"ask": "card"})), json!({"card": null}));
    assert_eq!(app.ask(open("take")), error("no_card"));
    assert_eq!(app.ask(list("", "")), error("no_card"));
}

#[test]
fn what_is_not_a_request_is_answered_with_0() {
    let mut app = App::new();
    let long = format!(
        r#"{{"n":7,"ask":"card","x":"{}"}}"#,
        "x".repeat(MAX_MESSAGE)
    );
    for message in [
        "",
        "{",
        "\u{0}",
        "[]",
        "7",
        r#"{"n":"7","ask":"card"}"#,
        r#"{"n":-1,"ask":"card"}"#,
        r#"{"ask":"card"}"#,
        r#"{"n":7,"ask":"#,
        &long,
        &"[".repeat(MAX_MESSAGE),
    ] {
        app.send(message.as_bytes());
        let (answer, _) = app.next().expect("closed");
        let start: String = message.chars().take(30).collect();
        assert_eq!(answer, json!({"n": 0, "error": "bad_request"}), "{start}");
    }
    // One that is just short enough.
    let mut padded = br#"{"n":7,"ask":"card"}"#.to_vec();
    padded.resize(MAX_MESSAGE, b' ');
    app.send(&padded);
    assert_eq!(app.next().unwrap().0, json!({"n": 7, "card": "one"}));

    for message in [r#"{"tell":"hello"}"#, r#"{"tell":"card_going"}"#] {
        app.send(message.as_bytes());
    }
    app.silent();
    // The largest number comes back as it was.
    app.n = u64::MAX - 1;
    assert_eq!(app.ask(json!({"ask": "card"})), json!({"card": "one"}));
}

#[test]
fn a_long_list_fits_its_messages() {
    let mut app = App::new();
    fs::remove_file(app.folder.join("take")).unwrap();
    // Each control character takes 6 bytes in JSON.
    let all: Vec<String> = (0..300)
        .map(|n| format!("{n:03}{}", "\u{1}".repeat(200)))
        .collect();
    for name in &all {
        File::create(app.folder.join(name)).unwrap();
    }
    let (mut found, mut pages) = (Vec::<String>::new(), 0);
    loop {
        let after = found.last().cloned().unwrap_or_default();
        // `next` sees that none is too long.
        let page = app.ask(list("", &after));
        let entries = page["entries"].as_array().unwrap();
        assert!(!entries.is_empty() && page.get("left_out").is_none());
        found.extend(
            entries
                .iter()
                .map(|e| e["name"].as_str().unwrap().to_owned()),
        );
        pages += 1;
        if page["more"] == json!(false) {
            break;
        }
    }
    assert_eq!(found, all);
    assert!(pages > 4, "{pages} pages");

    let whole = app.ask(list("", ""));
    std::os::unix::fs::symlink("none", app.folder.join("link")).unwrap();
    assert_eq!(app.ask(list("", ""))["left_out"], json!(1));
    assert_eq!(whole["more"], json!(true));
}

#[test]
fn requests_that_come_at_once_are_answered_in_order() {
    let app = App::new();
    for n in 1..=40 {
        app.send(format!(r#"{{"n":{n},"ask":"open","card":"one","path":"take"}}"#).as_bytes());
    }
    for n in 1..=40 {
        let (answer, file) = app.next().unwrap();
        assert_eq!(answer, json!({"n": n, "open": true}));
        assert!(file.is_some());
    }
}

#[test]
fn a_card_that_goes_takes_everything_with_it() {
    let mut app = App::new();
    let file = app.open("take");
    assert!(!app.files.is_free());
    app.files.card_going();
    app.told("card_going");
    assert_eq!(app.ask(json!({"ask": "card"})), json!({"card": null}));
    assert_eq!(app.ask(open("take")), error("no_card"));
    assert_eq!(app.ask(list("", "")), error("no_card"));
    assert!(!app.files.is_free() && !app.rings(A_WHILE));
    drop(file);
    app.release();
    assert!(app.rings(LIMIT));
    assert!(app.files.is_free());
    app.files.hear();
    assert!(!app.rings(Duration::ZERO), "it would never rest again");
    app.held(0);

    app.files.card_here(app.card("one"));
    app.told("card_here");
    app.open("take");
    assert!(!app.files.is_free());
}

#[test]
fn an_app_with_no_file_need_not_let_go() {
    let mut app = App::new();
    app.ask(list("", ""));
    until("a free card", || app.files.is_free());
    app.files.card_going();
    assert!(app.files.is_free());
    app.told("card_going");
    app.files.card_here(app.card("one"));
    app.told("card_here");
    // Nor one that let go before it was asked to.
    app.open("take");
    app.release();
    until("a free card", || app.files.is_free());
}

/// Apps rely on it: they need not ask again and again whether there is one.
#[test]
fn every_card_that_comes_is_told_of() {
    // There is none as the app starts.
    let mut app = App::with(|_| None);
    assert_eq!(app.ask(json!({"ask": "card"})), json!({"card": null}));
    app.silent();
    for (n, goes) in [Files::card_going, Files::card_gone, Files::card_going]
        .into_iter()
        .enumerate()
    {
        let id = format!("card {n}");
        app.files.card_here(app.card(&id));
        app.told("card_here");
        assert_eq!(app.ask(json!({"ask": "card"})), json!({ "card": id }));
        goes(&app.files);
        app.told(["card_going", "card_gone"][n % 2]);
    }
    app.silent();
}

#[test]
fn a_card_that_was_pulled_is_another_time() {
    let mut app = App::new();
    app.open("take");
    app.files.card_gone();
    app.told("card_gone");
    assert_eq!(app.ask(open("take")), error("no_card"));
    // Another card, with the same names on it.
    app.files.card_here(app.card("two"));
    app.told("card_here");
    assert_eq!(app.ask(json!({"ask": "card"})), json!({"card": "two"}));
    assert_eq!(app.ask(open("take")), error("other_card"));
    assert!(!app.files.is_free(), "it has not let go of the old one");
}

#[test]
fn a_card_that_hangs_holds_up_nobody_else() {
    let mut app = App::new();
    app.files.hang(true);
    app.send(br#"{"n":1,"ask":"open","card":"one","path":"take"}"#);
    app.silent();
    let start = Instant::now();
    assert!(!app.files.is_free(), "a file is being opened");
    app.files.card_going();
    app.files.hear();
    assert!(start.elapsed() < A_WHILE, "it is waited for");
    app.told("card_going");
    assert!(!app.files.is_free());
    app.files.hang(false);
    // The file that was opened too late is not given away.
    let (answer, file) = app.next().unwrap();
    assert_eq!(answer, json!({"n": 1, "error": "no_card"}));
    assert!(file.is_none());
    assert!(app.rings(LIMIT), "nobody says that it is free");
    assert!(app.files.is_free());
    app.held(0);

    // Nor is it if another card is there by then.
    app.files.card_here(app.card("one"));
    app.told("card_here");
    app.files.hang(true);
    app.send(br#"{"n":9,"ask":"open","card":"one","path":"take"}"#);
    app.silent();
    app.files.card_gone();
    app.told("card_gone");
    app.files.card_here(app.card("two"));
    app.told("card_here");
    app.files.hang(false);
    let (answer, file) = app.next().unwrap();
    assert_eq!(answer, json!({"n": 9, "error": "no_card"}));
    assert!(file.is_none() && app.files.is_free());
    app.files.card_gone();
    app.told("card_gone");

    // It is asked again afterwards.
    app.files.card_here(app.card("one"));
    app.told("card_here");
    app.files.hang(true);
    app.send(br#"{"n":2,"ask":"list","card":"one","path":""}"#);
    app.silent();
    app.files.hang(false);
    app.n = 5;
    app.next().unwrap();
    assert_eq!(app.ask(json!({"ask": "card"})), json!({"card": "one"}));
}

#[test]
fn an_end_closes_the_socket_even_while_the_card_hangs() {
    let app = App::new();
    app.files.hang(true);
    app.send(br#"{"n":1,"ask":"open","card":"one","path":"take"}"#);
    app.silent();
    let App {
        files,
        socket,
        folder,
        ..
    } = &app;
    let start = Instant::now();
    // Not `drop`, which cannot take a part of `app`.
    files.close();
    assert!(start.elapsed() < A_WHILE, "it is waited for");
    assert!(files.is_closed() && folder.exists());
    let ready = sys::wait_readable(&[Some(socket.as_fd())], Some(LIMIT)).unwrap();
    assert_eq!(ready, [true]);
    assert!(sys::hung_up(socket.as_fd()).unwrap());
}

#[test]
fn dropping_it_closes_the_socket() {
    let (host, app) = sys::socket_pair().unwrap();
    let files = Files::start(host, None).unwrap();
    drop(files);
    assert!(sys::hung_up(app.as_fd()).unwrap());
}

/// Sends without waiting until that fails, and gives how it failed.
fn flood(app: &App, message: &[u8]) -> (usize, ErrorKind) {
    let end = Instant::now() + LIMIT;
    let mut sent = 0;
    loop {
        match sys::send_now(app.socket.as_fd(), message) {
            Ok(()) => sent += 1,
            Err(error) if error.kind() == ErrorKind::WouldBlock => sleep(Duration::from_millis(1)),
            Err(error) => return (sent, error.kind()),
        }
        assert!(Instant::now() < end, "it is still read after {sent}");
    }
}

#[test]
fn an_app_that_does_not_read_loses_its_socket() {
    let mut app = App::new();
    for n in 0..500 {
        File::create(app.folder.join(format!("{n:0100}"))).unwrap();
    }
    app.ask(list("", ""));
    let start = Instant::now();
    let request = list("", "").to_string().replacen('{', r#"{"n":1,"#, 1);
    let (_, error) = flood(&app, request.as_bytes());
    assert!(matches!(
        error,
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
    ));
    assert!(start.elapsed() >= SEND_LIMIT);
    until("the end", || app.files.is_closed());
    // The host goes on as if it were there.
    app.files.card_going();
    app.files.card_here(app.card("one"));
    app.files.card_gone();
    app.held(0);
}

#[test]
fn a_flood_never_holds_up_the_host() {
    let app = App::new();
    let mut slowest = Duration::ZERO;
    let end = Instant::now() + SEND_LIMIT / 2;
    let mut round = 0;
    while Instant::now() < end {
        while sys::send_now(app.socket.as_fd(), br#"{"n":1,"ask":"card"}"#).is_ok() {}
        let start = Instant::now();
        if round % 2 == 0 {
            app.files.card_gone();
        } else {
            app.files.card_here(app.card("one"));
        }
        app.files.is_free();
        slowest = slowest.max(start.elapsed());
        round += 1;
        sleep(Duration::from_millis(5));
    }
    assert!(slowest < A_WHILE, "{slowest:?}");
    // What is told to an app that reads nothing is not kept for it.
    assert!(app.files.is_closed());
}

#[test]
fn an_app_that_closes_its_socket_is_let_go() {
    let mut app = App::new();
    app.open("take");
    let (_, other) = sys::socket_pair().unwrap();
    app.socket = other;
    until("the end", || app.files.is_closed());
    // It still has its file, and cannot say when it has not.
    assert!(!app.files.is_free());
    app.files.card_going();
    assert!(!app.files.is_free());
}
