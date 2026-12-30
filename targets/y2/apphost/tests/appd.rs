//! The launcher without root: apps run as this user, and nothing here reaches
//! the ending of all of a user's processes but the tests that see it refused.
//!
//! Some tests need a process of their own, so they run this test binary again
//! with `APPD_HELPER` naming a folder; the named test then acts as the helper.

mod common;

use common::{answer, connect, is_dead, number_in, until, Folder, Launcher, Player};
use mogrix_apphost::appd::{run, serve, Config};
use mogrix_apphost::proto::ToApp;
use mogrix_apphost::spawn::{Gives, User};
use mogrix_apphost::sweep;
use mogrix_apphost::sys;
use mogrix_apphost::users::AppUsers;
use mogrix_apphost::wire::{Answer, End, Reason};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::mem::ManuallyDrop;
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HELPER: &str = "APPD_HELPER";
const KEY: &str = r#","key_file":"token""#;
const SOUND: &str = r#","sound":true"#;

fn own_user() -> u32 {
    // SAFETY: getuid takes no arguments.
    unsafe { libc::getuid() }
}

fn refusal(answer: Option<Answer>) -> Reason {
    match answer {
        Some(Answer::Refused(refused)) => refused.reason,
        other => panic!("{other:?}"),
    }
}

/// An app that writes its number to `$HOME/pid` and stays.
const STAY: &str = "echo $$ >\"$HOME/pid\"; exec sleep 60";

fn write_key(folder: &Folder, contents: &[u8]) -> File {
    fs::write(folder.0.join("key"), contents).unwrap();
    File::open(folder.0.join("key")).unwrap()
}

#[test]
fn an_app_gets_what_a_direct_start_gives_it() {
    let folder = Folder::new();
    folder.install_testapp("report", SOUND, "report");
    let _launcher = Launcher::start(folder.config());
    let mut player = Player::ask(&folder.socket(), "report", true, None);
    player.expect_started();
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
    assert_eq!(player.answer(), None, "the connection was left open");

    let home = folder.home("report");
    let report = fs::read_to_string(home.join("report")).unwrap();
    let lines = |name: &str| -> Vec<&str> {
        let mut found: Vec<&str> = report
            .lines()
            .filter_map(|l| l.strip_prefix(name))
            .collect();
        found.sort();
        found
    };
    let release = folder.0.join("apps/report/1-00000000");
    let mut expected = vec![
        "MOGRIX_HOST_FD=3".to_owned(),
        "MOGRIX_FB_FD=4".to_owned(),
        "MOGRIX_SOUND_FD=5".to_owned(),
        format!("MOGRIX_APP_DIR={}", release.display()),
        format!("HOME={}", home.display()),
        "PATH=/usr/bin:/bin".to_owned(),
        format!("LD_LIBRARY_PATH={}/lib", release.display()),
        "SDL_VIDEODRIVER=mogrix".to_owned(),
        "SDL_RENDER_DRIVER=software".to_owned(),
        "SDL_AUDIODRIVER=dummy".to_owned(),
    ];
    expected.sort();
    // The shell that the app starts through adds this one.
    let mut env = lines("env ");
    env.retain(|line| !line.starts_with("PWD="));
    assert_eq!(env, expected);
    let numbers: Vec<_> = lines("fd ")
        .iter()
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(numbers, ["0", "1", "2", "3", "4", "5"]);
    // Every copy of the app's ends is closed by now.
    assert_eq!(player.sound.read_to_end(&mut Vec::new()).unwrap(), 0);
    let mut bytes = [0; 8];
    assert_eq!(
        sys::receive_now(player.host.as_fd(), &mut bytes).unwrap(),
        Some(8)
    );
    assert_eq!(
        sys::receive_now(player.host.as_fd(), &mut bytes).unwrap(),
        None
    );
    assert_eq!(fs::metadata(home).unwrap().mode() & 0o7777, 0o700);
}

#[test]
fn an_end_is_told_with_its_status() {
    let folder = Folder::new();
    folder.install("seven", "", "echo said; exit 7");
    folder.install("killed", "", "kill -9 $$");
    let _launcher = Launcher::start(folder.config());
    for (id, end) in [("seven", End::Exit(7)), ("killed", End::Signal(9))] {
        let player = Player::start(&folder.socket(), id);
        assert_eq!(player.answer(), Some(Answer::Ended(end)));
        assert_eq!(player.answer(), None);
    }
    let log = fs::read_to_string(folder.home("seven").join("app.log")).unwrap();
    assert_eq!(log, "said\n");
}

#[test]
fn closing_the_connection_ends_the_app_and_its_group() {
    let folder = Folder::new();
    folder.install(
        "stay",
        "",
        "sleep 60 & echo $! >\"$HOME/child\"; exec sleep 60",
    );
    let _launcher = Launcher::start(folder.config());
    let player = Player::start(&folder.socket(), "stay");
    let child = number_in(&folder.home("stay").join("child"));
    assert!(!is_dead(child));
    drop(player.connection);
    until("the child's end", || is_dead(child).then_some(()));
}

#[test]
fn a_second_app_is_refused_and_the_first_goes_on() {
    let folder = Folder::new();
    folder.install_testapp("good", "", "good");
    let _launcher = Launcher::start(folder.config());
    let first = Player::start(&folder.socket(), "good");
    first.welcome();
    for _ in 0..3 {
        let second = Player::ask(&folder.socket(), "good", false, None);
        assert_eq!(refusal(second.answer()), Reason::Busy);
        assert_eq!(second.answer(), None);
    }
    first.tell(ToApp::Close);
    assert_eq!(first.answer(), Some(Answer::Ended(End::Exit(0))));
}

#[test]
fn an_app_can_start_as_soon_as_the_last_is_closed() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let _launcher = Launcher::start(folder.config());
    for _ in 0..50 {
        // Dropped at once, and asked again without waiting.
        Player::start(&folder.socket(), "stay");
    }
}

#[test]
fn a_second_message_ends_the_app() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let _launcher = Launcher::start(folder.config());
    let player = Player::start(&folder.socket(), "stay");
    let pid = number_in(&folder.home("stay").join("pid"));
    let null = File::open("/dev/null").unwrap();
    sys::send_with_files(player.connection.as_fd(), b"{}", &[null.as_fd()]).unwrap();
    assert_eq!(refusal(player.answer()), Reason::SecondMessage);
    assert!(is_dead(pid));
    assert_eq!(player.answer(), None);
}

#[test]
fn a_silent_peer_is_given_up() {
    let folder = Folder::new();
    folder.install("seven", "", "exit 7");
    let mut config = folder.config();
    config.ask_limit = Duration::from_millis(300);
    let _launcher = Launcher::start(config);
    let silent = connect(&folder.socket());
    let before = Instant::now();
    // While it is waited for, there is room for no other.
    let other = connect(&folder.socket());
    assert_eq!(refusal(answer(other.as_fd())), Reason::Busy);
    assert_eq!(refusal(answer(silent.as_fd())), Reason::Silent);
    assert_eq!(answer(silent.as_fd()), None);
    assert!(before.elapsed() < Duration::from_secs(5));
    let player = Player::start(&folder.socket(), "seven");
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(7))));
}

#[test]
fn a_silent_peer_does_not_hold_up_a_running_app() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let _launcher = Launcher::start(folder.config());
    let player = Player::start(&folder.socket(), "stay");
    let pid = number_in(&folder.home("stay").join("pid"));
    let _silent = connect(&folder.socket());
    let before = Instant::now();
    drop(player);
    until("the app's end", || is_dead(pid).then_some(()));
    assert!(before.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_player_that_never_reads_holds_nothing_up() {
    let folder = Folder::new();
    folder.install("seven", "", "exit 7");
    let _launcher = Launcher::start(folder.config());
    let mut deaf = Vec::new();
    for _ in 0..5 {
        let player = Player::ask(&folder.socket(), "seven", false, None);
        // Its app has ended once the log is there and the next can start.
        until("the launcher to be done with it", || {
            sys::hung_up(player.connection.as_fd())
                .unwrap()
                .then_some(())
        });
        deaf.push(player);
    }
    // Both answers are still there to read.
    deaf[0].expect_started();
    assert_eq!(deaf[0].answer(), Some(Answer::Ended(End::Exit(7))));
}

#[test]
fn another_user_is_refused() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let mut config = folder.config();
    config.players = vec![own_user() + 1];
    let _launcher = Launcher::start(config);
    let peer = connect(&folder.socket());
    assert_eq!(refusal(answer(peer.as_fd())), Reason::NotThePlayer);
    assert_eq!(answer(peer.as_fd()), None);
    assert!(!folder.home("stay").exists());
}

#[test]
fn only_an_id_of_an_installed_app_is_taken() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    folder.install("linked", "", STAY);
    let release = folder.0.join("apps/linked/1-00000000");
    fs::remove_file(release.join("run")).unwrap();
    std::os::unix::fs::symlink("/bin/sh", release.join("run")).unwrap();
    let _launcher = Launcher::start(folder.config());
    let long = "a".repeat(3000);
    for id in [
        "missing",
        "linked",
        "",
        ".",
        "..",
        "../apps/stay",
        "stay/",
        "stay/1-00000000",
        "/bin/sh",
        "stay\0",
        "state",
        "y2player",
        "STAY",
        &long,
    ] {
        let player = Player::ask(&folder.socket(), id, false, None);
        assert_eq!(refusal(player.answer()), Reason::NoSuchApp, "{id:?}");
    }
    assert!(!folder.0.join("apps/state").exists(), "a folder was made");
}

#[test]
fn sound_and_key_must_be_in_the_manifest() {
    let folder = Folder::new();
    let key = write_key(&folder, b"secret");
    folder.install("plain", "", "exit 0");
    folder.install("sound", SOUND, "exit 0");
    let _launcher = Launcher::start(folder.config());
    for (id, sound, key) in [
        ("plain", true, None),
        ("plain", false, Some(&key)),
        ("sound", false, None),
    ] {
        let player = Player::ask(&folder.socket(), id, sound, key);
        assert_eq!(refusal(player.answer()), Reason::NotInManifest, "{id}");
    }
}

#[test]
fn a_key_is_handed_over_from_its_start() {
    let folder = Folder::new();
    folder.install("key", KEY, "cat \"$HOME/token\" >\"$HOME/seen\"");
    let _launcher = Launcher::start(folder.config());
    let mut key = write_key(&folder, b"secret");
    // The place where it is read is shared with the player.
    key.seek(SeekFrom::End(0)).unwrap();
    let player = Player::ask(&folder.socket(), "key", false, Some(&key));
    player.expect_started();
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
    let home = folder.home("key");
    assert_eq!(fs::read(home.join("seen")).unwrap(), b"secret");
    let mode = fs::metadata(home.join("token")).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o600);
    // None in the storage is none to send, and the app keeps the last.
    Player::start(&folder.socket(), "key");
}

const OPENS: &str = r#","opens":{"folder":"Books","types":["epub","txt"]}"#;

/// Writes a document and opens it as the player does, then moves on to its end.
/// The place where it is read is shared with the player.
fn write_document(folder: &Folder, contents: &str) -> File {
    fs::write(folder.0.join("book"), contents).unwrap();
    let mut file = File::open(folder.0.join("book")).unwrap();
    file.seek(SeekFrom::End(0)).unwrap();
    file
}

#[test]
fn a_document_is_handed_over_as_the_next_file() {
    let folder = Folder::new();
    folder.install_testapp("plain", OPENS, "report");
    folder.install_testapp("sound", &format!("{SOUND}{KEY}{OPENS}"), "report");
    let _launcher = Launcher::start(folder.config());
    let book = write_document(&folder, "Chapter 1");
    let path = folder.0.join("book");
    let key = write_key(&folder, b"secret");
    for (id, sound, key, number) in [("plain", false, None, 5), ("sound", true, Some(&key), 6)] {
        for name in [Some("\u{c9}t\u{e9} = $1.EPUB"), None] {
            let document = name.map(|name| (name, &book));
            let player = Player::ask_with(connect(&folder.socket()), id, sound, key, document);
            player.expect_started();
            assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
            let home = folder.home(id);
            let report = fs::read_to_string(home.join("report")).unwrap();
            let lines = |start: &str| -> Vec<&str> {
                let lines = report.lines().filter(|line| line.starts_with(start));
                lines.collect()
            };
            let files = number + usize::from(name.is_some());
            assert_eq!(lines("fd ").len(), files, "{report}");
            let mut variables = lines("env MOGRIX_DOCUMENT");
            variables.sort();
            let Some(name) = name else {
                assert!(variables.is_empty(), "{variables:?}");
                assert!(!home.join("document").exists());
                continue;
            };
            assert_eq!(
                variables,
                [
                    format!("env MOGRIX_DOCUMENT_FD={number}"),
                    format!("env MOGRIX_DOCUMENT_NAME={name}"),
                ]
            );
            let last = format!("fd {number} {}", path.display());
            assert!(report.lines().any(|line| line == last), "{report}");
            let read = fs::read_to_string(home.join("document")).unwrap();
            assert_eq!(read, "Chapter 1");
            fs::remove_file(home.join("document")).unwrap();
        }
    }
}

const READS: &str = r#","reads":"sd""#;
const NEAR: &str = r#","near":["bluetooth"]"#;

#[test]
fn sockets_for_the_card_and_what_is_near_are_handed_over_last() {
    let folder = Folder::new();
    let _launcher = Launcher::start(folder.config());
    let book = write_document(&folder, "Chapter 1");
    let key = write_key(&folder, b"secret");
    // The number of the first of them, and what the app has besides.
    for (id, first, sound, all) in [
        ("plain", 5, false, false),
        ("sound", 6, true, false),
        ("all", 7, true, true),
    ] {
        for (reads, near) in [(false, false), (true, false), (false, true), (true, true)] {
            let fields = [
                (sound, SOUND),
                (all, KEY),
                (all, OPENS),
                (reads, READS),
                (near, NEAR),
            ];
            let fields: String = fields.iter().filter(|f| f.0).map(|f| f.1).collect();
            let id = format!("{id}-{reads}-{near}");
            folder.install_testapp(&id, &fields, "report");
            let gives = Gives { sound, reads, near };
            let document = all.then_some(("a.txt", &book));
            let peer = connect(&folder.socket());
            let player = Player::ask_all(peer, &id, gives, all.then_some(&key), document);
            player.expect_started();
            assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))), "{id}");
            let report = fs::read_to_string(folder.home(&id).join("report")).unwrap();
            let lines = |start: &str| report.lines().filter(|l| l.starts_with(start)).count();
            let count = first + usize::from(reads) + usize::from(near);
            assert_eq!(lines("fd "), count, "{report}");
            let near_at = first + usize::from(reads);
            for (name, socket, number) in [
                ("MOGRIX_FILES", player.files, first),
                ("MOGRIX_NEAR", player.near, near_at),
            ] {
                let given = usize::from(socket.is_some());
                assert_eq!(lines(&format!("env {name}")), given, "{report}");
                let Some(socket) = socket else {
                    continue;
                };
                assert_eq!(lines(&format!("env {name}_FD={number}")), 1, "{report}");
                assert_eq!(lines(&format!("fd {number} socket:")), 1, "{report}");
                // Nobody but the app had the other end.
                until("the socket's end", || {
                    sys::hung_up(socket.as_fd()).unwrap().then_some(())
                });
            }
        }
    }
}

#[test]
fn sockets_for_the_card_and_what_is_near_must_be_in_the_manifest() {
    let folder = Folder::new();
    folder.install("plain", "", "exit 0");
    folder.install("recorder", READS, "exit 0");
    folder.install("finder", NEAR, "exit 0");
    let _launcher = Launcher::start(folder.config());
    for (id, reads, near) in [
        ("plain", true, false),
        ("plain", false, true),
        ("recorder", false, false),
        ("recorder", false, true),
        ("finder", false, false),
        ("finder", true, false),
    ] {
        let peer = connect(&folder.socket());
        let sound = false;
        let player = Player::ask_all(peer, id, Gives { sound, reads, near }, None, None);
        assert_eq!(refusal(player.answer()), Reason::NotInManifest, "{id}");
    }
    assert!(!folder.0.join("apps/state").exists(), "a folder was made");
}

#[test]
fn a_document_must_be_in_the_manifest() {
    let folder = Folder::new();
    folder.install("plain", KEY, "exit 0");
    folder.install("reader", &format!("{KEY}{OPENS}"), "exit 0");
    let _launcher = Launcher::start(folder.config());
    let book = write_document(&folder, "Chapter 1");
    let key = write_key(&folder, b"secret");
    let long = format!("{}.txt", "a".repeat(252));
    for (id, name) in [
        ("plain", "a.txt"),
        ("reader", "a.pdf"),
        ("reader", "txt"),
        ("reader", ""),
        ("reader", "../a.txt"),
        ("reader", "/a.txt"),
        ("reader", "a\n.txt"),
        ("reader", "a\0.txt"),
        ("reader", &long),
    ] {
        let peer = connect(&folder.socket());
        let player = Player::ask_with(peer, id, false, Some(&key), Some((name, &book)));
        assert_eq!(
            refusal(player.answer()),
            Reason::NotInManifest,
            "{id} {name:?}"
        );
    }
    assert!(!folder.0.join("apps/state").exists(), "a folder was made");
}

#[test]
fn an_app_starts_without_a_key_that_is_too_long() {
    let folder = Folder::new();
    folder.install("key", KEY, "exit 7");
    let _launcher = Launcher::start(folder.config());
    let key = write_key(&folder, &[b'a'; 8193]);
    let player = Player::ask(&folder.socket(), "key", false, Some(&key));
    let Some(Answer::Started { key_error }) = player.answer() else {
        panic!("it did not start");
    };
    assert!(key_error.unwrap().contains("too long"));
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(7))));
    assert!(!folder.home("key").join("token").exists());

    let key = write_key(&folder, &[b'a'; 8192]);
    let player = Player::ask(&folder.socket(), "key", false, Some(&key));
    player.expect_started();
    let token = fs::read(folder.home("key").join("token")).unwrap();
    assert_eq!(token.len(), 8192);
}

/// Such files can wait for ever, and hold what root may see.
#[test]
fn a_file_that_the_system_makes_up_is_not_read() {
    let folder = Folder::new();
    folder.install("key", KEY, "exit 7");
    let _launcher = Launcher::start(folder.config());
    let key = File::open("/proc/self/status").unwrap();
    let player = Player::ask(&folder.socket(), "key", false, Some(&key));
    player.expect_started();
    assert_eq!(fs::read(folder.home("key").join("token")).unwrap(), b"");
}

#[test]
fn a_log_keeps_256_kib() {
    let folder = Folder::new();
    folder.install("loud", "", "head -c 1000000 /dev/zero");
    let _launcher = Launcher::start(folder.config());
    let player = Player::start(&folder.socket(), "loud");
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
    let log = fs::metadata(folder.home("loud").join("app.log")).unwrap();
    assert_eq!(log.len(), 256 * 1024);
}

#[test]
fn stopping_ends_the_app_and_takes_the_socket_away() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let launcher = Launcher::start(folder.config());
    let player = Player::start(&folder.socket(), "stay");
    let pid = number_in(&folder.home("stay").join("pid"));
    launcher.stop().unwrap();
    assert!(is_dead(pid));
    assert!(!folder.socket().exists());
    assert_eq!(player.answer(), Some(Answer::Ended(End::Signal(9))));
}

#[test]
fn a_second_launcher_leaves_the_first_alone() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let _launcher = Launcher::start(folder.config());
    let _player = Player::start(&folder.socket(), "stay");
    let pid = number_in(&folder.home("stay").join("pid"));
    let (_read, write) = io::pipe().unwrap();
    let error = serve(folder.config(), write.as_fd()).unwrap_err();
    assert!(error.to_string().contains("another launcher"), "{error}");
    assert!(!is_dead(pid));
    connect(&folder.socket());
}

#[test]
fn only_a_socket_that_was_left_is_replaced() {
    let folder = Folder::new();
    folder.install("seven", "", "exit 7");
    drop(UnixListener::bind(folder.socket()).unwrap());
    let launcher = Launcher::start(folder.config());
    let mode = fs::metadata(folder.socket()).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o660);
    Player::start(&folder.socket(), "seven");
    launcher.stop().unwrap();

    fs::write(folder.socket(), "precious").unwrap();
    let (_read, write) = io::pipe().unwrap();
    serve(folder.config(), write.as_fd()).unwrap_err();
    assert_eq!(fs::read(folder.socket()).unwrap(), b"precious");
}

/// The one test that calls for all of a user's processes to be ended.
#[test]
fn ending_all_of_a_users_processes_is_refused_here() {
    let _alone = Folder::new();
    let mut bystander = Command::new("sleep").arg("60").spawn().unwrap();
    let limit = Duration::from_secs(1);
    let why = |uid| {
        sweep::end_all(AppUsers::only(User { uid, gid: uid }), limit)
            .unwrap_err()
            .to_string()
    };
    assert!(why(0).contains("must not be root"));
    if own_user() != 0 {
        assert!(why(own_user()).contains("launcher's own"));
        // No process has this user.
        assert!(why(u32::MAX - 1).contains("only root"));
    }
    assert_eq!(bystander.try_wait().unwrap(), None);
    bystander.kill().unwrap();
    bystander.wait().unwrap();
}

#[test]
fn a_launcher_with_a_wrong_app_user_does_not_start() {
    let folder = Folder::new();
    let (_read, write) = io::pipe().unwrap();
    let start = |app_users, players| {
        let config = Config {
            app_users,
            players,
            ..folder.config()
        };
        serve(config, write.as_fd()).unwrap_err().to_string()
    };
    let user = |uid| Some(AppUsers::only(User { uid, gid: uid }));
    let nobody_here = u32::MAX - 1;
    assert!(start(user(0), vec![991]).contains("must not be root"));
    assert!(start(user(own_user()), vec![991]).contains("launcher's own"));
    assert!(start(user(nobody_here), vec![nobody_here]).contains("the player's"));
    assert!(start(user(nobody_here), vec![991]).contains("only root"));
    // Nor may one of the range be.
    let range = |first| {
        let shared = AppUsers::DEVICE.shared;
        let count = 10;
        Some(AppUsers {
            shared,
            first,
            count,
        })
    };
    assert!(start(range(985), vec![991]).contains("the player's"));
    assert!(start(range(0), vec![991]).contains("must not be root"));
    assert_eq!(fs::read_dir(folder.0.join("run")).unwrap().count(), 0);
}

#[test]
fn the_program_takes_no_arguments_and_needs_root() {
    let _alone = Folder::new();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_mogrix-appd"))
            .args(args)
            .output()
            .unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(error.lines().count(), 1, "{error}");
        (output.status.code(), error)
    };
    for args in [&["--help"][..], &[""], &["a", "b"]] {
        assert_eq!(
            run(args),
            (Some(2), "mogrix-appd: it takes no arguments\n".to_owned())
        );
    }
    assert_ne!(own_user(), 0, "this test is not for root");
    let (code, error) = run(&[]);
    assert_eq!(code, Some(1));
    assert!(error.contains("only root"), "{error}");
}

/// This test binary again as `test`, in a process of its own.
fn helper(test: &str, folder: &Folder) -> KillOnDrop {
    let output = File::create(folder.0.join("helper.log")).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(HELPER, &folder.0)
        .stdin(Stdio::null())
        .stdout(output.try_clone().unwrap())
        .stderr(output);
    // `run` blocks these for its own thread, but a test has another beside it,
    // which would let them end the process.
    // SAFETY: both calls are async-signal-safe and the set is on the stack.
    unsafe {
        command.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::sigaddset(&mut set, libc::SIGINT);
            match libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        });
    }
    KillOnDrop(command.spawn().unwrap())
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Where a helper is to work.
fn as_helper() -> Option<ManuallyDrop<Folder>> {
    std::env::var_os(HELPER).map(|folder| Folder::of_parent(folder.into()))
}

/// A launcher in a process of its own, as `mogrix-appd` runs it.
#[test]
fn launcher_process() {
    if let Some(folder) = as_helper() {
        let code = match run(folder.config()) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("{error}");
                1
            }
        };
        std::process::exit(code);
    }
}

/// Starts the app `stay` and stays itself.
#[test]
fn player_process() {
    if let Some(folder) = as_helper() {
        let _player = Player::start(&folder.socket(), "stay");
        fs::write(folder.0.join("started"), "1\n").unwrap();
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn wait_for_socket(path: &Path) {
    until("the launcher's process", || sys::connect(path).ok());
}

#[test]
fn a_signal_ends_the_app_and_then_the_launcher_with_0() {
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let folder = Folder::new();
        folder.install("stay", "", STAY);
        let mut launcher = helper("launcher_process", &folder);
        wait_for_socket(&folder.socket());
        let _player = Player::start(&folder.socket(), "stay");
        let pid = number_in(&folder.home("stay").join("pid"));
        let number = libc::pid_t::try_from(launcher.0.id()).unwrap();
        assert!(number > 1);
        // SAFETY: kill takes no pointer. The child has not been reaped.
        assert_eq!(unsafe { libc::kill(number, signal) }, 0);
        let status = until("the launcher's end", || launcher.0.try_wait().unwrap());
        assert_eq!(status.code(), Some(0), "{status}");
        assert!(is_dead(pid));
        assert!(!folder.socket().exists());
    }
}

#[test]
fn an_app_dies_with_its_launcher() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let mut launcher = helper("launcher_process", &folder);
    wait_for_socket(&folder.socket());
    let player = Player::start(&folder.socket(), "stay");
    let pid = number_in(&folder.home("stay").join("pid"));
    launcher.0.kill().unwrap();
    assert_eq!(launcher.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    until("the app's end", || is_dead(pid).then_some(()));
    assert_eq!(player.answer(), None);
    // The next launcher takes over what the killed one left.
    fs::remove_file(folder.home("stay").join("pid")).unwrap();
    let _launcher = Launcher::start(folder.config());
    Player::start(&folder.socket(), "stay");
}

#[test]
fn an_app_dies_with_its_player() {
    let folder = Folder::new();
    folder.install("stay", "", STAY);
    let _launcher = Launcher::start(folder.config());
    let mut player = helper("player_process", &folder);
    number_in(&folder.0.join("started"));
    let pid = number_in(&folder.home("stay").join("pid"));
    assert!(!is_dead(pid));
    player.0.kill().unwrap();
    until("the app's end", || is_dead(pid).then_some(()));
}
