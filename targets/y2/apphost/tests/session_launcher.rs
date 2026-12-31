//! A `Session` whose app the launcher starts, as the player will have it.

mod common;

use common::{is_dead, number_in, until, Folder, Launcher};
use mogrix_apphost::card::Card;
use mogrix_apphost::documents;
use mogrix_apphost::files::Files;
use mogrix_apphost::keyfile;
use mogrix_apphost::manifest::Opens;
use mogrix_apphost::session::{Event, Key, Reason, Session};
use mogrix_apphost::spawn::{Document, Gives};
use mogrix_apphost::sys;
use mogrix_apphost::wire::{self, Answer, Refused};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);
const SOUND: &str = r#","sound":true"#;
const SOUND_ALONE: Gives = Gives {
    sound: true,
    reads: false,
    near: false,
};
const READS: &str = r#","reads":"sd""#;
const NEAR: &str = r#","near":["wifi"]"#;
const KEYED: &str = r#","key_file":"openai-key""#;

fn ask(folder: &Folder, id: &str, sound: bool, key: Option<&File>) -> Session {
    Session::ask(
        &folder.socket(),
        id,
        Gives {
            sound,
            ..Gives::default()
        },
        key,
        None,
        Instant::now(),
    )
    .unwrap()
}

/// Polls until the app is over, `after` now.
fn end(session: &mut Session, after: Duration) -> Reason {
    until("the end", || {
        let events = session.poll(Instant::now() + after);
        events.into_iter().find_map(|event| match event {
            Event::Ended(reason) => Some(reason),
            Event::Frame | Event::Preparing => None,
        })
    })
}

fn first_frame(session: &mut Session) {
    until("a frame", || {
        let events = session.poll(Instant::now());
        assert!(
            !matches!(events.last(), Some(Event::Ended(_))),
            "{events:?}"
        );
        events.contains(&Event::Frame).then_some(())
    });
}

fn has_news(session: &Session) -> bool {
    sys::wait_readable(&[Some(session.fd())], Some(Duration::ZERO)).unwrap() == [true]
}

fn open_files() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

#[test]
fn an_app_runs_from_its_first_picture_to_its_end() {
    let folder = Folder::new();
    folder.install_testapp("clock", "", "good");
    let _launcher = Launcher::start(folder.config());
    let mut session = ask(&folder, "clock", false, None);
    assert!(session.take_sound().is_none());
    first_frame(&mut session);
    assert_eq!(session.frame().len(), 480 * 360 * 4);
    session.send_key(Key::Select, true, Instant::now());
    let messages = folder.home("clock").join("messages");
    until("the key", || {
        session.poll(Instant::now());
        fs::read_to_string(&messages)
            .ok()?
            .contains("KEY 1 1")
            .then_some(())
    });
    session.close(Instant::now());
    assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(0));
    // It is told once, and then there is nothing to wake the player.
    assert_eq!(session.poll(Instant::now()), []);
    assert!(!has_news(&session));

    // The next one starts at once.
    let mut session = ask(&folder, "clock", false, None);
    first_frame(&mut session);
}

#[test]
fn nothing_wakes_the_player_while_the_app_is_still() {
    let folder = Folder::new();
    folder.install("still", "", "exec sleep 60");
    let _launcher = Launcher::start(folder.config());
    let mut session = ask(&folder, "still", false, None);
    until("the start", || {
        session.poll(Instant::now());
        (!has_news(&session)).then_some(())
    });
    std::thread::sleep(Duration::from_millis(300));
    session.poll(Instant::now());
    std::thread::sleep(Duration::from_millis(300));
    assert!(!has_news(&session));
}

#[test]
fn sound_comes_and_ends_with_the_app() {
    let folder = Folder::new();
    folder.install("sound", SOUND, "printf 1234 >&5; read never <&3; exit 3");
    let _launcher = Launcher::start(folder.config());
    let mut session = ask(&folder, "sound", true, None);
    let mut sound = session.take_sound().unwrap();
    let mut got = Vec::new();
    // The pipe ends only if the player has kept no copy of the app's end.
    until("the end of the sound", || {
        session.poll(Instant::now());
        match sound.read_to_end(&mut got) {
            Ok(_) => Some(()),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::WouldBlock);
                None
            }
        }
    });
    assert_eq!(got, b"1234");
    drop(session);
}

#[test]
fn the_app_has_its_key_and_the_player_hears_of_trouble() {
    let folder = Folder::new();
    folder.install("clock", KEYED, "cat \"$HOME/openai-key\"; exit 4");
    let _launcher = Launcher::start(folder.config());
    let storage = [folder.0.join("storage")];
    fs::create_dir(&storage[0]).unwrap();
    let key = || keyfile::find(&storage, "openai-key").unwrap();
    let log = || fs::read_to_string(folder.home("clock").join("app.log")).unwrap();

    assert!(key().is_none());
    let mut session = ask(&folder, "clock", false, None);
    assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(4));
    assert_eq!(session.take_key_error(), None);

    fs::write(storage[0].join("openai-key"), "sk-one").unwrap();
    let mut session = ask(&folder, "clock", false, key().as_ref());
    assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(4));
    assert_eq!(session.take_key_error(), None);
    assert_eq!(log(), "sk-one");

    fs::write(storage[0].join("openai-key"), "s".repeat(8193)).unwrap();
    let mut session = ask(&folder, "clock", false, key().as_ref());
    assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(4));
    let trouble = session.take_key_error().unwrap();
    assert!(trouble.contains("too long"), "{trouble}");
    assert_eq!(session.take_key_error(), None, "it is said once");
    assert_eq!(log(), "sk-one", "the app keeps the one it had");
}

/// From the storage to the app, as the player will do it.
#[test]
fn the_app_reads_the_document_that_was_chosen() {
    let folder = Folder::new();
    let more = format!(r#"{SOUND},"opens":{{"folder":"Books","types":["txt"]}}"#);
    folder.install_testapp("reader", &more, "report");
    let _launcher = Launcher::start(folder.config());
    let storage = [folder.0.join("storage")];
    fs::create_dir_all(storage[0].join("books")).unwrap();
    fs::write(storage[0].join("books/A Book.TXT"), "Chapter 1").unwrap();
    let opens = Opens {
        folder: "Books".to_owned(),
        types: vec!["txt".to_owned()],
    };
    let entry = documents::list(&storage, &opens).remove(0);
    let document = Document {
        file: Arc::new(documents::open(&entry).unwrap()),
        name: entry.name,
    };
    let ask = |document: Option<&Document>| {
        let now = Instant::now();
        let mut session =
            Session::ask(&folder.socket(), "reader", SOUND_ALONE, None, document, now).unwrap();
        let reason = end(&mut session, Duration::ZERO);
        (reason, session.why().map(str::to_owned))
    };
    assert_eq!(ask(Some(&document)), (Reason::Exited(0), None));
    let home = folder.home("reader");
    let read = || fs::read_to_string(home.join("document"));
    assert_eq!(read().unwrap(), "Chapter 1");
    // The same one again, which the first app has read to its end.
    fs::remove_file(home.join("document")).unwrap();
    assert_eq!(ask(Some(&document)), (Reason::Exited(0), None));
    assert_eq!(read().unwrap(), "Chapter 1");
    fs::remove_file(home.join("document")).unwrap();
    assert_eq!(ask(None), (Reason::Exited(0), None));
    assert!(read().is_err());

    let other = Document {
        name: "a.pdf".to_owned(),
        ..document
    };
    let (reason, why) = ask(Some(&other));
    assert_eq!(reason, Reason::Refused(wire::Reason::NotInManifest));
    assert!(why.unwrap().contains("document"));
}

/// Asks for the card as an app does, and writes the answer down.
const ASKS: &str = r#"exec python3 -c '
import os, socket
s = socket.socket(fileno=int(os.environ["MOGRIX_FILES_FD"]))
s.send(b"{\"n\":1,\"ask\":\"card\"}")
answer = s.recv(65536)
open(os.environ["HOME"] + "/answer", "wb").write(answer)
'"#;

#[test]
fn an_app_that_reads_the_card_has_a_socket_for_it() {
    let folder = Folder::new();
    folder.install("recorder", &format!("{READS}{SOUND}"), ASKS);
    let _launcher = Launcher::start(folder.config());
    let ask = |reads| {
        let (socket, now) = (folder.socket(), Instant::now());
        let gives = Gives {
            reads,
            ..SOUND_ALONE
        };
        Session::ask(&socket, "recorder", gives, None, None, now).unwrap()
    };
    let mut session = ask(true);
    let socket = session.take_files().expect("no socket for the card");
    assert!(session.take_files().is_none(), "it is given twice");
    let card = Card {
        id: "one".to_owned(),
        root: folder.0.clone(),
        mount: None,
    };
    let _files = Files::start(socket, Some(card)).unwrap();
    assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(0));
    let answer = fs::read_to_string(folder.home("recorder").join("answer")).unwrap();
    assert_eq!(answer, r#"{"card":"one","n":1}"#);

    let mut session = ask(false);
    assert!(session.take_files().is_none());
    let reason = end(&mut session, Duration::ZERO);
    assert_eq!(reason, Reason::Refused(wire::Reason::NotInManifest));
    assert!(session.why().unwrap().contains("card"));
}

/// Says what it has to, and writes down what it is told.
const LOOKS: &str = r#"exec python3 -c '
import os, socket
s = socket.socket(fileno=int(os.environ["MOGRIX_NEAR_FD"]))
s.send(b"hello")
open(os.environ["HOME"] + "/answer", "wb").write(s.recv(65536))
'"#;

#[test]
fn an_app_that_sees_what_is_near_has_a_socket_for_it() {
    let folder = Folder::new();
    folder.install("finder", &format!("{NEAR}{READS}{SOUND}"), LOOKS);
    let _launcher = Launcher::start(folder.config());
    let ask = |near| {
        let gives = Gives {
            reads: true,
            near,
            ..SOUND_ALONE
        };
        Session::ask(
            &folder.socket(),
            "finder",
            gives,
            None,
            None,
            Instant::now(),
        )
        .unwrap()
    };
    let mut session = ask(true);
    let socket = session.take_near().expect("no socket for what is near");
    assert!(session.take_near().is_none(), "it is given twice");
    assert!(session.take_files().is_some(), "none for the card");
    sys::send_now(socket.as_fd(), b"here").unwrap();
    assert_eq!(end(&mut session, Duration::ZERO), Reason::Exited(0));
    let mut said = [0; 16];
    let length = sys::receive_now(socket.as_fd(), &mut said).unwrap();
    assert_eq!(&said[..length.unwrap()], b"hello");
    let answer = fs::read_to_string(folder.home("finder").join("answer")).unwrap();
    assert_eq!(answer, "here");

    let mut session = ask(false);
    assert!(session.take_near().is_none());
    let reason = end(&mut session, Duration::ZERO);
    assert_eq!(reason, Reason::Refused(wire::Reason::NotInManifest));
    assert!(session.why().unwrap().contains("near"));
}

#[test]
fn an_app_that_ends_by_a_signal_or_breaks_the_rules_is_told_of() {
    let folder = Folder::new();
    folder.install("killed", "", "kill -SEGV $$");
    folder.install_testapp("bad", "", "badmsg");
    folder.install("mute", "", "echo $$ >\"$HOME/pid\"; exec sleep 60");
    let _launcher = Launcher::start(folder.config());
    let mut session = ask(&folder, "killed", false, None);
    assert_eq!(
        end(&mut session, Duration::ZERO),
        Reason::Killed(libc::SIGSEGV)
    );
    let mut session = ask(&folder, "bad", false, None);
    let reason = end(&mut session, Duration::ZERO);
    assert!(matches!(reason, Reason::BadMessage(_)), "{reason:?}");
    let mut session = ask(&folder, "mute", false, None);
    let pid = number_in(&folder.home("mute").join("pid"));
    // The launcher says that it has started before the time runs out.
    until("the start", || has_news(&session).then_some(()));
    session.poll(Instant::now());
    assert_eq!(end(&mut session, 6 * SECOND), Reason::NoHello);
    // It is killed while the player still has the session.
    until("the app's end", || is_dead(pid).then_some(()));
    until("no more news", || {
        session.poll(Instant::now());
        (!has_news(&session)).then_some(())
    });
}

#[test]
fn dropping_it_ends_the_app_without_waiting() {
    let folder = Folder::new();
    folder.install("stay", "", "echo $$ >\"$HOME/pid\"; exec sleep 60");
    folder.install_testapp("clock", "", "good");
    let _launcher = Launcher::start(folder.config());
    let session = ask(&folder, "stay", false, None);
    let pid = number_in(&folder.home("stay").join("pid"));
    let before = Instant::now();
    drop(session);
    assert!(before.elapsed() < Duration::from_millis(50));
    // The launcher ends the one before it starts the other.
    first_frame(&mut ask(&folder, "clock", false, None));
    assert!(is_dead(pid));
}

#[test]
fn a_refusal_comes_with_its_reason() {
    let folder = Folder::new();
    folder.install("stay", "", "exec sleep 60");
    folder.install("clock", "", "exit 0");
    let mut config = folder.config();
    let _launcher = Launcher::start(config.clone());
    let _first = ask(&folder, "stay", false, None);
    let mut session = ask(&folder, "clock", false, None);
    let busy = Reason::Refused(wire::Reason::Busy);
    assert_eq!(end(&mut session, Duration::ZERO), busy);
    assert_eq!(session.why(), Some("an app is running"));
    assert!(!has_news(&session));

    // One that refuses before it reads what it is sent.
    config.players = vec![config.players[0] + 1];
    config.socket = folder.0.join("run/other.sock");
    let _other = Launcher::start(config.clone());
    for _ in 0..50 {
        let mut session = Session::ask(
            &config.socket,
            "clock",
            Gives::default(),
            None,
            None,
            Instant::now(),
        )
        .unwrap();
        let stranger = Reason::Refused(wire::Reason::NotThePlayer);
        assert_eq!(end(&mut session, Duration::ZERO), stranger);
    }
}

#[test]
fn without_a_launcher_it_says_so_at_once() {
    let folder = Folder::new();
    let ask = |path: &Path| Session::ask(path, "clock", SOUND_ALONE, None, None, Instant::now());
    let error = ask(&folder.socket()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    // One that was killed has left its socket.
    drop(sys::listen(&folder.socket(), 0o600, None).unwrap());
    let error = ask(&folder.socket()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
}

/// A launcher of the test's own, which does only what it is told.
fn accept(listener: &OwnedFd) -> OwnedFd {
    until("a connection", || sys::accept(listener.as_fd()).unwrap())
}

#[test]
fn a_launcher_that_is_stuck_or_dies_is_no_launcher() {
    let folder = Folder::new();
    let listener = sys::listen(&folder.socket(), 0o600, None).unwrap();
    // It does not answer.
    let before = Instant::now();
    let mut session = ask(&folder, "clock", false, None);
    assert_eq!(session.poll(Instant::now()), []);
    assert_eq!(end(&mut session, 5 * SECOND), Reason::NoLauncher);
    let started = Answer::Started { key_error: None };
    drop(accept(&listener));

    // It dies before it has answered, and after.
    let mut session = ask(&folder, "clock", false, None);
    drop(accept(&listener));
    assert_eq!(end(&mut session, Duration::ZERO), Reason::NoLauncher);
    let mut session = ask(&folder, "clock", false, None);
    let launcher = accept(&listener);
    started.send(launcher.as_fd()).unwrap();
    drop(launcher);
    assert_eq!(end(&mut session, Duration::ZERO), Reason::LauncherGone);
    assert!(!has_news(&session));

    // The app's 5 seconds begin when it has started.
    let mut session = ask(&folder, "clock", false, None);
    let launcher = accept(&listener);
    let now = Instant::now();
    assert_eq!(session.poll(now + 4 * SECOND), []);
    started.send(launcher.as_fd()).unwrap();
    assert_eq!(session.poll(now + 4 * SECOND), []);
    assert_eq!(session.poll(now + 8 * SECOND), []);
    assert_eq!(
        session.poll(now + 9 * SECOND),
        [Event::Ended(Reason::NoHello)]
    );

    // It has given up the app, and still says how it ended.
    let refused = Refused::new(wire::Reason::Failed, "x");
    Answer::Refused(refused).send(launcher.as_fd()).unwrap();
    assert_eq!(session.poll(now), []);
    assert!(!has_news(&session));

    // As many as wait to be accepted are not waited for.
    let mut waiting = Vec::new();
    let error = loop {
        match Session::ask(&folder.socket(), "clock", SOUND_ALONE, None, None, now) {
            Ok(session) => waiting.push(session),
            Err(error) => break error,
        }
        assert!(waiting.len() < 100);
    };
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    assert!(before.elapsed() < 5 * SECOND, "something waited");
}

/// What an app has saved may take long to be given to its user. The player waits for that, for as
/// long as the launcher says that it goes on.
#[test]
fn a_launcher_that_prepares_the_app_is_waited_for() {
    let folder = Folder::new();
    let listener = sys::listen(&folder.socket(), 0o600, None).unwrap();
    let started = Answer::Started { key_error: None };
    let mut session = ask(&folder, "clock", false, None);
    let launcher = accept(&listener);
    let prepares = || Answer::Preparing.send(launcher.as_fd()).unwrap();
    let now = Instant::now();
    prepares();
    prepares();
    // It is told once.
    assert_eq!(session.poll(now + 4 * SECOND), [Event::Preparing]);
    assert_eq!(session.poll(now + 33 * SECOND), []);
    prepares();
    assert_eq!(session.poll(now + 34 * SECOND), []);
    // Also for longer than an app may be unused.
    for n in 2..30 {
        prepares();
        assert_eq!(session.poll(now + n * 20 * SECOND), [], "{n}");
    }
    let now = now + 580 * SECOND;
    started.send(launcher.as_fd()).unwrap();
    assert_eq!(session.poll(now + 10 * SECOND), []);
    // From then on the app has its 5 seconds.
    assert_eq!(session.poll(now + 14 * SECOND), []);
    let end = [Event::Ended(Reason::NoHello)];
    assert_eq!(session.poll(now + 15 * SECOND), end);

    // One that says no more is stuck.
    let mut session = ask(&folder, "clock", false, None);
    let launcher = accept(&listener);
    let now = Instant::now();
    Answer::Preparing.send(launcher.as_fd()).unwrap();
    assert_eq!(session.poll(now), [Event::Preparing]);
    assert_eq!(session.poll(now + 29 * SECOND), []);
    let end = [Event::Ended(Reason::NoLauncher)];
    assert_eq!(session.poll(now + 30 * SECOND), end);

    // The owner need not wait for it.
    let mut session = ask(&folder, "clock", false, None);
    let launcher = accept(&listener);
    let now = Instant::now();
    Answer::Preparing.send(launcher.as_fd()).unwrap();
    assert_eq!(session.poll(now), [Event::Preparing]);
    session.close(now);
    let end = [Event::Ended(Reason::CloseTimeout)];
    assert_eq!(session.poll(now), end);

    // Once it has started, the app has its time to save.
    let mut session = ask(&folder, "clock", false, None);
    let launcher = accept(&listener);
    let now = Instant::now();
    Answer::Preparing.send(launcher.as_fd()).unwrap();
    started.send(launcher.as_fd()).unwrap();
    assert_eq!(session.poll(now), [Event::Preparing]);
    session.close(now);
    assert_eq!(session.poll(now + SECOND), []);
    assert_eq!(session.poll(now + 2 * SECOND), end);
}

#[test]
fn a_launcher_that_ends_takes_the_app_with_it() {
    let folder = Folder::new();
    folder.install_testapp("clock", "", "good");
    let launcher = Launcher::start(folder.config());
    let mut session = ask(&folder, "clock", false, None);
    first_frame(&mut session);
    launcher.stop().unwrap();
    assert_eq!(
        end(&mut session, Duration::ZERO),
        Reason::Killed(libc::SIGKILL)
    );
    let _launcher = Launcher::start(folder.config());
    first_frame(&mut ask(&folder, "clock", false, None));
}

#[test]
fn nothing_stays_open() {
    let folder = Folder::new();
    folder.install("quick", SOUND, "exit 0");
    let _launcher = Launcher::start(folder.config());
    let before = open_files();
    for id in ["quick", "none"].repeat(5) {
        let mut session = ask(&folder, id, true, None);
        end(&mut session, Duration::ZERO);
    }
    until("all files to be closed", || {
        // The launcher may not have closed the connection that tried it yet.
        (open_files() <= before).then_some(())
    });
}
