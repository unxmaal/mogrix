//! What the launcher does as root: users, groups, and the end of every process
//! of the app user. These tests need a container of their own, as they end all
//! processes of the app users there, and do nothing without
//! `MOGRIX_ROOT_TESTS=container`. The one that installs needs `openssl` at its
//! place.

mod common;

use common::{answer, ask, connect, is_dead, number_in, until, Folder, Launcher, Player, TESTAPP};
use mogrix_apphost::appd::{run, Config};
use mogrix_apphost::card::Card;
use mogrix_apphost::files::Files;
use mogrix_apphost::spawn::{Gives, User};
use mogrix_apphost::sweep;
use mogrix_apphost::sys;
use mogrix_apphost::testkit::{Builder, TestKey};
use mogrix_apphost::users::AppUsers;
use mogrix_apphost::wire::{Answer, End, Reason, Remove, Request};
use std::fs::{self, File};
use std::os::fd::AsFd;
use std::os::unix::fs::{chown, lchown, symlink, MetadataExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The first of the users that are for one app each.
const APP: u32 = 21_000;
/// The one that all apps shared before.
const SHARED: u32 = 990;
const PLAYER: u32 = 991;
const HELPER: &str = "APPD_ROOT_HELPER";

/// A process that is killed when dropped.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn prepare() -> Folder {
    let marked = std::env::var_os("MOGRIX_ROOT_TESTS").is_some_and(|value| value == "container");
    assert!(marked, "only for a container of its own");
    assert_eq!(sys::own_users().unwrap(), [0; 3], "only for root");
    let folder = Folder::new();
    let run = folder.0.join("run");
    chown(&run, Some(0), Some(PLAYER)).unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o750)).unwrap();
    folder
}

fn config(folder: &Folder) -> Config {
    Config {
        socket: folder.socket(),
        apps: folder.0.join("apps"),
        app_users: Some(AppUsers::DEVICE),
        key: folder.0.join("key.pub"),
        free_space: Arc::new(|_| Ok(1 << 40)),
        ..Config::device()
    }
}

/// `sleep` in a session of its own, with its number in `$HOME/child`.
const RUNAWAY: &str = r#"setsid sh -c 'echo $$ >"$HOME/child"; exec sleep 300' & exec sleep 300"#;

/// This test binary again as `test`, as this user.
fn helper(test: &str, folder: &Folder, user: u32) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--ignored", "--nocapture"])
        .env(HELPER, &folder.0)
        .stdin(Stdio::null())
        .uid(user)
        .gid(user);
    command
}

#[test]
#[ignore = "needs root in a container of its own"]
fn an_app_runs_as_a_user_of_its_own_with_its_key() {
    let folder = prepare();
    let program = folder.0.join("testapp");
    fs::copy(TESTAPP, &program).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let script = format!(
        "cat \"$HOME/token\" >\"$HOME/seen\"; cat /proc/self/status >\"$HOME/status\"; \
         exec {} report",
        program.display()
    );
    let more = r#","sound":true,"key_file":"token","opens":{"folder":"Books","types":["txt"]}"#;
    folder.install("app", more, &script);
    let key = folder.0.join("key");
    fs::write(&key, "secret").unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    // The app could not open this one itself.
    let book = folder.0.join("book");
    fs::write(&book, "Chapter 1").unwrap();
    fs::set_permissions(&book, fs::Permissions::from_mode(0o600)).unwrap();
    let book = File::open(book).unwrap();
    let _launcher = Launcher::start(config(&folder));
    let key = File::open(key).unwrap();
    let peer = connect(&folder.socket());
    let player = Player::ask_with(peer, "app", true, Some(&key), Some(("a.txt", &book)));
    player.expect_started();
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));

    let home = folder.home("app");
    assert_eq!(fs::read(home.join("seen")).unwrap(), b"secret");
    assert_eq!(fs::read(home.join("document")).unwrap(), b"Chapter 1");
    for (name, mode) in [("", 0o700), ("token", 0o600)] {
        let found = fs::metadata(home.join(name)).unwrap();
        assert_eq!((found.uid(), found.gid()), (APP, APP), "{name}");
        assert_eq!(found.mode() & 0o7777, mode, "{name}");
    }
    let status = fs::read_to_string(home.join("status")).unwrap();
    for line in [
        "Uid:\t21000\t21000\t21000\t21000",
        "Gid:\t21000\t21000\t21000\t21000",
        "CapEff:\t0000000000000000",
        "NoNewPrivs:\t1",
    ] {
        assert!(
            status.lines().any(|found| found == line),
            "{line}: {status}"
        );
    }
    let report = fs::read_to_string(home.join("report")).unwrap();
    assert!(report.lines().any(|line| line == "limit nproc 64 64"));
}

/// What all apps shared one user for is found by the app's own, after an update that was cut
/// short too; and by the shared one again, as in the image before, when the owner goes back.
#[test]
#[ignore = "needs root in a container of its own"]
fn what_was_saved_as_another_user_is_the_apps_own_again() {
    let shared = AppUsers::only(AppUsers::DEVICE.shared);
    saved_as(SHARED, AppUsers::DEVICE, APP, false);
    saved_as(SHARED, AppUsers::DEVICE, APP, true);
    saved_as(APP + 1, shared, SHARED, false);
}

/// `other` has saved for the app, which `users` make run as `new`. `cut`: a start that was cut
/// short had given a file away already, to a user that another app has by now.
fn saved_as(other: u32, users: AppUsers, new: u32, cut: bool) {
    let folder = prepare();
    folder.install("app", "", "cat \"$HOME/songs/token\" >\"$HOME/seen\"");
    let home = folder.home("app");
    fs::create_dir_all(home.join("songs/deep")).unwrap();
    fs::write(home.join("songs/token"), "secret").unwrap();
    fs::write(home.join("songs/deep/one"), "a song").unwrap();
    let outside = folder.0.join("outside");
    fs::write(&outside, "not the app's").unwrap();
    symlink(&outside, home.join("link")).unwrap();
    // The app's folder and all in it, but for one file that root put there.
    fs::write(home.join("root"), "").unwrap();
    for name in [
        "songs/token",
        "songs/deep/one",
        "songs/deep",
        "songs",
        "link",
        "",
    ] {
        let path = home.join(name);
        if !path.is_symlink() {
            let mode = if path.is_dir() { 0o700 } else { 0o600 };
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        }
        lchown(&path, Some(other), Some(other)).unwrap();
    }
    let mut new = new;
    if cut {
        lchown(home.join("songs/deep/one"), Some(new), Some(new)).unwrap();
        fs::create_dir(folder.home("another")).unwrap();
        lchown(folder.home("another"), Some(new), Some(new)).unwrap();
        new += 1;
    }

    let _launcher = Launcher::start(Config {
        app_users: Some(users),
        ..config(&folder)
    });
    let player = Player::ask_with(connect(&folder.socket()), "app", false, None, None);
    player.expect_started();
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
    assert_eq!(fs::read(home.join("seen")).unwrap(), b"secret");
    let owner = |path: &Path| {
        let found = fs::symlink_metadata(path).unwrap();
        (found.uid(), found.gid())
    };
    for name in [
        "",
        "songs",
        "songs/token",
        "songs/deep",
        "songs/deep/one",
        "link",
    ] {
        assert_eq!(owner(&home.join(name)), (new, new), "{name}");
    }
    assert_eq!(owner(&outside), (0, 0));
    assert_eq!(owner(&home.join("root")), (0, 0));
}

/// An app that has run before starts, though it can save nothing; a new one cannot get a folder.
#[test]
#[ignore = "needs root in a container of its own"]
fn an_app_starts_from_storage_that_is_full_or_read_only() {
    let folder = prepare();
    let apps = folder.0.join("apps");
    let _ = fs::create_dir(&apps);
    let mount = |options: &str| {
        let done = Command::new("mount")
            .args(["-t", "tmpfs", "-o", options, "apps"])
            .arg(&apps)
            .status();
        assert!(done.unwrap().success(), "mount {options}");
    };
    mount("size=256k,mode=755");
    folder.install(
        "app",
        "",
        "cat \"$HOME/saved\" || exit 3; echo more >\"$HOME/more\" || exit 4",
    );
    folder.install("new", "", "exit 0");
    let home = folder.home("app");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("saved"), "a game").unwrap();
    let _launcher = Launcher::start(config(&folder));
    let run = |app: &str| Player::ask_with(connect(&folder.socket()), app, false, None, None);
    let ended = |code: i32, what: &str| {
        let player = run("app");
        player.expect_started();
        assert_eq!(
            player.answer(),
            Some(Answer::Ended(End::Exit(code))),
            "{what}"
        );
    };
    ended(0, "with room");

    fs::remove_file(home.join("more")).unwrap();
    assert!(fs::write(apps.join("rest"), vec![1; 1 << 20]).is_err());
    ended(4, "full");

    mount("remount,ro");
    ended(4, "read-only");
    assert_eq!(fs::read_to_string(home.join("saved")).unwrap(), "a game");
    let refused = run("new").answer();
    assert!(
        matches!(&refused, Some(Answer::Refused(why)) if why.reason == Reason::Failed),
        "{refused:?}"
    );
}

/// Each app has its own user, keeps it, and does not get at what the other saved.
#[test]
#[ignore = "needs root in a container of its own"]
fn an_app_cannot_read_what_another_saved() {
    let folder = prepare();
    let script = "id -u >\"$HOME/me\"; echo mine >\"$HOME/token\"; chmod 666 \"$HOME/token\"
        for n in one two; do cat \"$HOME/../$n/token\"; done >\"$HOME/seen\" 2>/dev/null
        [ \"$(id -u)\" = 21000 ] && exit
        cp \"$HOME/token\" \"$HOME/../one/planted\"; ln \"$HOME/../one/token\" \"$HOME/link\"";
    for id in ["one", "two"] {
        folder.install(id, "", script);
    }
    let _launcher = Launcher::start(config(&folder));
    for _ in 0..2 {
        for (id, user) in [("one", APP), ("two", APP + 1)] {
            let player = Player::start(&folder.socket(), id);
            assert!(matches!(player.answer(), Some(Answer::Ended(_))));
            let read = |name| fs::read_to_string(folder.home(id).join(name)).unwrap();
            assert_eq!(read("me").trim(), user.to_string());
            assert_eq!(read("seen"), "mine\n", "{id}");
        }
    }
    assert!(!folder.home("one").join("planted").exists());
    assert!(!folder.home("two").join("link").exists());
}

/// While all apps shared a user, one could give another's file a second name. With users of
/// their own each has the file as it was, and neither loses it to the other.
#[test]
#[ignore = "needs root in a container of its own"]
fn a_second_name_for_a_file_gives_nothing_away() {
    for order in [["one", "two"], ["two", "one"]] {
        let folder = prepare();
        for id in ["one", "two"] {
            folder.install(id, "", "cat \"$HOME\"/*.txt >\"$HOME/seen\"");
            fs::create_dir_all(folder.home(id)).unwrap();
        }
        let (one, two) = (folder.home("one"), folder.home("two"));
        let outside = folder.0.join("outside");
        fs::write(&outside, "the player's").unwrap();
        fs::write(one.join("a.txt"), "score").unwrap();
        for path in [&one, &two, &one.join("a.txt")] {
            chown(path, Some(SHARED), Some(SHARED)).unwrap();
        }
        chown(&outside, Some(PLAYER), Some(PLAYER)).unwrap();
        for path in [&outside, &one.join("a.txt")] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::hard_link(one.join("a.txt"), one.join("b.txt")).unwrap();
        fs::hard_link(one.join("a.txt"), two.join("a.txt")).unwrap();
        fs::hard_link(&outside, two.join("outside")).unwrap();

        let _launcher = Launcher::start(config(&folder));
        let mut users = Vec::new();
        for id in order {
            let player = Player::start(&folder.socket(), id);
            assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
            users.push(fs::metadata(folder.home(id)).unwrap().uid());
        }
        assert_ne!(users[0], users[1]);
        for (id, user) in order.into_iter().zip(users) {
            let home = folder.home(id);
            let expected = if id == "one" { "scorescore" } else { "score" };
            assert_eq!(fs::read_to_string(home.join("seen")).unwrap(), expected);
            let file = fs::metadata(home.join("a.txt")).unwrap();
            assert_eq!(
                (file.uid(), file.gid(), file.nlink()),
                (user, user, 1),
                "{id}"
            );
            assert_eq!(file.mode() & 0o7777, 0o600, "{id}");
        }
        assert_eq!(fs::metadata(&outside).unwrap().uid(), PLAYER);
    }
}

/// A start that was cut short leaves a copy beside a file with two names. The next start is not
/// refused for it, in whatever order the folder lists them, and does not leave it there.
#[test]
#[ignore = "needs root in a container of its own"]
fn a_copy_that_was_cut_short_does_not_stop_the_next_start() {
    for owner in [0, APP] {
        let folder = prepare();
        folder.install("app", "", "cat \"$HOME\"/*/*.txt >\"$HOME/seen\"");
        let home = folder.home("app");
        fs::create_dir_all(&home).unwrap();
        let file = |path: &Path, text: &str, user: u32| {
            fs::write(path, text).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            chown(path, Some(user), Some(user)).unwrap();
        };
        // Many of them, as the order in which a folder is listed cannot be chosen.
        for n in 0..20 {
            let songs = home.join(format!("songs{n}"));
            fs::create_dir(&songs).unwrap();
            let copy = songs.join(".mogrix-copy");
            // One made before the file and one after it.
            if n % 2 == 0 {
                file(&copy, "sco", owner);
            }
            file(&songs.join("a.txt"), "score", SHARED);
            // The files of the last two have lost its other name since.
            if n < 18 {
                fs::hard_link(songs.join("a.txt"), folder.0.join(format!("other{n}"))).unwrap();
            }
            if n % 2 == 1 {
                file(&copy, "sco", owner);
            }
            chown(&songs, Some(SHARED), Some(SHARED)).unwrap();
        }
        chown(&home, Some(SHARED), Some(SHARED)).unwrap();

        let _launcher = Launcher::start(config(&folder));
        let player = Player::ask_with(connect(&folder.socket()), "app", false, None, None);
        player.expect_started();
        assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
        let seen = fs::read_to_string(home.join("seen")).unwrap();
        assert_eq!(seen, "score".repeat(20));
        for n in 0..20 {
            let songs = home.join(format!("songs{n}"));
            assert!(!songs.join(".mogrix-copy").exists(), "{n}");
            assert_eq!(fs::metadata(songs.join("a.txt")).unwrap().uid(), APP, "{n}");
        }
    }
}

/// The player is told while what an app has saved is given to its user, and only then. If it
/// leaves meanwhile, the launcher is free for others, and the next start goes on with it.
#[test]
#[ignore = "needs root in a container of its own"]
fn a_change_of_user_is_told_and_ends_with_its_player() {
    let folder = prepare();
    for id in ["app", "other"] {
        folder.install(id, "", "cat \"$HOME/saved\" >\"$HOME/seen\"");
        let home = folder.home(id);
        fs::create_dir_all(&home).unwrap();
        // More than is copied in one go.
        fs::write(home.join("saved"), vec![b'x'; 20 << 20]).unwrap();
        fs::hard_link(home.join("saved"), home.join("again")).unwrap();
        for path in [home.join("saved"), home.clone()] {
            chown(&path, Some(SHARED), Some(SHARED)).unwrap();
        }
    }
    let _launcher = Launcher::start(config(&folder));
    let ask = |id: &str| Player::ask_with(connect(&folder.socket()), id, false, None, None);
    drop(ask("app"));
    let runs = |id: &str| {
        let player = ask(id);
        let prepared = player.prepared();
        assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(0))));
        let seen = fs::read(folder.home(id).join("seen")).unwrap();
        assert!(seen == vec![b'x'; 20 << 20], "{id}");
        prepared
    };
    assert!(runs("other"));
    let owner = |id: &str| fs::metadata(folder.home(id)).unwrap().uid();
    assert_eq!((owner("app"), owner("other")), (SHARED, APP));
    assert!(runs("app"));
    assert_eq!(owner("app"), APP + 1);
    assert!(!runs("app") && !runs("other"));
}

/// What one app leaves running is ended before the next, though that is another user.
#[test]
#[ignore = "needs root in a container of its own"]
fn no_process_of_any_app_user_is_left_for_the_next_app() {
    let folder = prepare();
    folder.install("seven", "", "exit 7");
    let _launcher = Launcher::start(config(&folder));
    for user in [SHARED, APP + 5, APP + 999] {
        let mut left = KillOnDrop(
            Command::new("sleep")
                .arg("300")
                .uid(user)
                .gid(user)
                .spawn()
                .unwrap(),
        );
        let player = Player::start(&folder.socket(), "seven");
        assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(7))));
        assert!(left.0.try_wait().unwrap().is_some(), "{user} goes on");
    }
}

/// No app is started as another's user when all are taken, and those that have one go on.
#[test]
#[ignore = "needs root in a container of its own"]
fn when_no_user_is_left_a_new_app_does_not_start() {
    let folder = prepare();
    for id in ["one", "two", "three"] {
        folder.install(id, "", "exit 7");
    }
    let _launcher = Launcher::start(Config {
        app_users: Some(AppUsers {
            count: 2,
            ..AppUsers::DEVICE
        }),
        ..config(&folder)
    });
    let ask = |id| Player::ask_with(connect(&folder.socket()), id, false, None, None).answer();
    let refused = |said| match said {
        Some(Answer::Refused(refused)) => refused.why.contains("no user left"),
        _ => false,
    };
    for id in ["one", "two"] {
        assert!(matches!(ask(id), Some(Answer::Started { .. })), "{id}");
    }
    assert!(refused(ask("three")));
    assert!(matches!(ask("one"), Some(Answer::Started { .. })));
    // The user of one that is gone with all it saved is free again.
    fs::remove_dir_all(folder.home("one")).unwrap();
    assert!(matches!(ask("three"), Some(Answer::Started { .. })));
}

/// The app has no rights on the card, and the launcher does not look at it.
#[test]
#[ignore = "needs root in a container of its own"]
fn an_app_from_a_package_reads_a_card_that_it_cannot_open() {
    let folder = prepare();
    let key = TestKey::new().unwrap();
    fs::copy(key.public(), folder.0.join("key.pub")).unwrap();
    let package = folder.0.join("package.run");
    let script = b"#!/bin/sh\nls \"$HOME/../../../sd\"\n\
        cp \"$MOGRIX_APP_DIR/bin/testapp\" \"$HOME\"\nchmod +x \"$HOME/testapp\"\n\
        exec \"$HOME/testapp\" reads\n";
    Builder::new()
        .id("recorder")
        .exec("bin/run")
        .reads()
        .file("bin/run", script)
        .file("bin/testapp", &fs::read(TESTAPP).unwrap())
        .write(&key, &package)
        .unwrap();
    let sd = folder.0.join("sd");
    fs::create_dir(&sd).unwrap();
    fs::write(sd.join("take"), "sound").unwrap();
    fs::set_permissions(sd.join("take"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&sd, fs::Permissions::from_mode(0o700)).unwrap();
    let _launcher = Launcher::start(config(&folder));
    let package = File::open(package).unwrap();
    let installs = ask(&folder.socket(), &Request::install(), &[package.as_fd()]);
    let said = answer(installs.as_fd());
    assert!(matches!(said, Some(Answer::Installed { .. })), "{said:?}");

    let peer = connect(&folder.socket());
    let gives = Gives {
        reads: true,
        ..Gives::default()
    };
    let mut player = Player::ask_all(peer, "recorder", gives, None, None);
    player.expect_started();
    let card = Card {
        id: "one".to_owned(),
        root: sd,
        mount: None,
    };
    let files = Files::start(player.files.take().unwrap(), Some(card)).unwrap();
    player.welcome();
    let home = folder.home("recorder");
    let read = || fs::read_to_string(home.join("card")).unwrap_or_default();
    until("the file", || read().contains("held 1").then_some(()));
    assert_eq!(read(), "card one\nfile take 5 sound\nheld 1\n");
    let log = fs::read_to_string(home.join("app.log")).unwrap();
    assert!(log.contains("Permission denied"), "{log}");
    files.card_going();
    until("a free card", || files.is_free().then_some(()));
}

#[test]
#[ignore = "needs root in a container of its own"]
fn a_child_in_a_session_of_its_own_ends_with_the_app() {
    let folder = prepare();
    folder.install("runaway", "", RUNAWAY);
    let wait = "& while [ ! -s \"$HOME/child\" ]; do sleep 0.01; done; exit 3";
    folder.install("leaves", "", &RUNAWAY.replace("& exec sleep 300", wait));
    let mut bystander = KillOnDrop(
        Command::new("sleep")
            .arg("300")
            .uid(PLAYER)
            .spawn()
            .unwrap(),
    );
    let _launcher = Launcher::start(config(&folder));

    // The player closes.
    let player = Player::start(&folder.socket(), "runaway");
    let child = number_in(&folder.home("runaway").join("child"));
    assert!(!is_dead(child));
    drop(player);
    until("the child's end", || is_dead(child).then_some(()));

    // The app ends by itself. By the time that is told, its child is gone.
    let player = Player::start(&folder.socket(), "leaves");
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(3))));
    assert!(is_dead(number_in(&folder.home("leaves").join("child"))));
    assert_eq!(bystander.0.try_wait().unwrap(), None);
}

/// An app each of whose processes starts the next in a session of its own and
/// ends at once.
const HOPS: &str = "if [ \"$1\" = hop ]; then setsid \"$0\" hop & exit; fi
    for n in 1 2 3 4; do setsid \"$0\" hop & done
    echo 1 >\"$HOME/hops\"; exec sleep 300";

#[test]
#[ignore = "needs root in a container of its own"]
fn an_app_that_keeps_forking_is_ended() {
    let folder = prepare();
    folder.install("hops", "", HOPS);
    let launcher = Launcher::start(config(&folder));
    let player = Player::start(&folder.socket(), "hops");
    number_in(&folder.home("hops").join("hops"));
    drop(player);
    launcher.stop().unwrap();
    // Longer than a hop takes.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(processes_of(APP), Vec::<String>::new());
}

/// Processes come and go at every point of the sweep.
#[test]
#[ignore = "needs root in a container of its own"]
fn apps_that_keep_forking_are_ended_again_and_again() {
    let folder = prepare();
    folder.install("hops", "", HOPS);
    let user = User { uid: APP, gid: APP };
    let end = Instant::now() + Duration::from_secs(4);
    let mut rounds = 0;
    while Instant::now() < end {
        let mut app = KillOnDrop(
            Command::new(folder.0.join("apps/hops/1-00000000/run"))
                .env("HOME", "/nowhere")
                .stderr(Stdio::null())
                .uid(user.uid)
                .gid(user.gid)
                .spawn()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_millis(20));
        if let Err(error) = sweep::end_all(AppUsers::DEVICE, Duration::from_secs(5)) {
            panic!("round {rounds}: {error}");
        }
        app.0.wait().unwrap();
        rounds += 1;
    }
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(processes_of(APP), Vec::<String>::new());
    println!("{rounds} rounds");
}

/// The names of the running processes of a user.
fn processes_of(user: u32) -> Vec<String> {
    let start = format!("Uid:\t{user}\t");
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| fs::read_to_string(entry.ok()?.path().join("status")).ok())
        .filter(|status| status.contains(&start) && !status.contains("State:\tZ"))
        .map(|status| status.lines().next().unwrap_or_default().to_owned())
        .collect()
}

/// A launcher in a process of its own.
#[test]
#[ignore = "needs root in a container of its own"]
fn launcher_process() {
    if let Some(folder) = std::env::var_os(HELPER) {
        let folder = Folder::of_parent(folder.into());
        // As under the supervisor of the image.
        // SAFETY: umask takes an integer.
        unsafe { libc::umask(0o077) };
        run(config(&folder)).unwrap();
    }
}

#[test]
#[ignore = "needs root in a container of its own"]
fn what_a_killed_launcher_left_is_ended_by_the_next() {
    let folder = prepare();
    folder.install("runaway", "", RUNAWAY);
    let mut first = KillOnDrop(helper("launcher_process", &folder, 0).spawn().unwrap());
    until("the launcher", || sys::connect(&folder.socket()).ok());
    let _player = Player::start(&folder.socket(), "runaway");
    let child = number_in(&folder.home("runaway").join("child"));
    first.0.kill().unwrap();
    assert_eq!(first.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    until("the app's end", || {
        (processes_of(APP).len() == 1).then_some(())
    });
    assert!(!is_dead(child), "nothing was left over");
    let _next = Launcher::start(config(&folder));
    assert!(is_dead(child));
}

/// Connects as the user it runs as, and writes what it is answered.
#[test]
#[ignore = "needs root in a container of its own"]
fn peer_process() {
    if let Some(folder) = std::env::var_os(HELPER) {
        let folder = Folder::of_parent(folder.into());
        match sys::connect(&folder.socket()) {
            Err(error) => println!("connect: {:?}", error.kind()),
            Ok(connection) => {
                let player = Player::ask_on(connection, "seven", false, None);
                println!("first: {:?}", player.answer());
                println!("then: {:?}", player.answer());
            }
        }
    }
}

#[test]
#[ignore = "needs root in a container of its own"]
fn user_991_is_served_and_an_app_cannot_connect() {
    let folder = prepare();
    folder.install("seven", "", "exit 7");
    let _launcher = Launcher::start(config(&folder));
    let socket = fs::metadata(folder.socket()).unwrap();
    assert_eq!((socket.uid(), socket.gid()), (0, PLAYER));
    assert_eq!(socket.mode() & 0o7777, 0o660);
    let said = |user: u32| {
        let output = helper("peer_process", &folder, user).output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let player = said(PLAYER);
    assert!(player.contains("first: Some(Started"), "{player}");
    assert!(player.contains("then: Some(Ended(Exit(7)))"), "{player}");
    let app = said(APP);
    assert!(app.contains("connect: PermissionDenied"), "{app}");

    // Even with the way open, only the player is answered.
    fs::set_permissions(folder.0.join("run"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(folder.socket(), fs::Permissions::from_mode(0o666)).unwrap();
    let other = said(992);
    assert!(other.contains("NotThePlayer"), "{other}");
    let peer = connect(&folder.socket());
    sys::send_with_files(peer.as_fd(), b"{}", &[]).unwrap();
    let Some(Answer::Refused(refused)) = answer(peer.as_fd()) else {
        panic!("root was not answered");
    };
    assert_eq!(refused.reason, Reason::BadRequest);
}

/// Asks for one install or removal as the user it runs as, and writes what it
/// is answered.
#[test]
#[ignore = "needs root in a container of its own"]
fn package_process() {
    if let Some(folder) = std::env::var_os(HELPER) {
        let folder = Folder::of_parent(folder.into());
        let connection = match std::env::var("REMOVE") {
            Ok(id) => {
                let request = Request::remove(Remove { id, state: true });
                ask(&folder.socket(), &request, &[])
            }
            Err(_) => {
                let package = File::open(folder.0.join("package.run")).unwrap();
                ask(&folder.socket(), &Request::install(), &[package.as_fd()])
            }
        };
        println!("answer: {:?}", answer(connection.as_fd()));
    }
}

#[test]
#[ignore = "needs root in a container of its own"]
fn user_991_installs_an_app_that_its_user_can_run() {
    let folder = prepare();
    let key = TestKey::new().unwrap();
    fs::copy(key.public(), folder.0.join("key.pub")).unwrap();
    let package = folder.0.join("package.run");
    let script =
        b"#!/bin/sh\ncat \"$MOGRIX_APP_DIR/data/word\"\ntouch \"$MOGRIX_APP_DIR/mine\"\nexit 7\n";
    Builder::new()
        .id("seven")
        .exec("bin/run")
        .file("bin/run", script)
        .file("data/word", b"word")
        .write(&key, &package)
        .unwrap();
    // The player's own, which the launcher could not open by its name as 991.
    chown(&package, Some(PLAYER), Some(PLAYER)).unwrap();
    fs::set_permissions(&package, fs::Permissions::from_mode(0o600)).unwrap();
    let _launcher = KillOnDrop(helper("launcher_process", &folder, 0).spawn().unwrap());
    until("the launcher", || sys::connect(&folder.socket()).ok());

    let output = helper("package_process", &folder, PLAYER).output().unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    assert!(said.contains("answer: Some(Installed"), "{said}");
    let player = Player::start(&folder.socket(), "seven");
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(7))));
    let log = fs::read_to_string(folder.home("seven").join("app.log")).unwrap();
    assert!(log.starts_with("word"), "{log}");

    let app = folder.0.join("apps/seven");
    let release = fs::canonicalize(app.join("current")).unwrap();
    assert!(
        !release.join("mine").exists(),
        "the app wrote into its files"
    );
    for (path, owner, mode) in [
        (folder.0.join("apps"), 0, 0o755),
        (folder.0.join("apps/.lock"), 0, 0o600),
        (folder.0.join("apps/state"), 0, 0o755),
        (folder.home("seven"), APP, 0o700),
        (app, 0, 0o755),
        (release.clone(), 0, 0o755),
        (release.join("app.json"), 0, 0o644),
        (release.join("bin/run"), 0, 0o755),
        (release.join("data/word"), 0, 0o644),
    ] {
        let found = fs::metadata(&path).unwrap();
        assert_eq!((found.uid(), found.gid()), (owner, owner), "{path:?}");
        assert_eq!(found.mode() & 0o7777, mode, "{path:?}");
    }
    assert!(!folder.0.join("apps/.package").exists());

    let output = helper("package_process", &folder, PLAYER)
        .env("REMOVE", "seven")
        .output()
        .unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    assert!(said.contains("answer: Some(Removed)"), "{said}");
    assert!(!folder.0.join("apps/seven").exists());
    assert!(!folder.home("seven").exists());
}

#[test]
#[ignore = "needs root in a container of its own"]
fn even_root_cannot_end_its_own_processes() {
    let _folder = prepare();
    let root = AppUsers::only(User { uid: 0, gid: 0 });
    let error = sweep::end_all(root, Duration::from_secs(1)).unwrap_err();
    assert!(error.to_string().contains("must not be root"), "{error}");
}

#[test]
#[ignore = "needs root in a container of its own"]
fn the_program_serves_until_sigterm_and_exits_0() {
    let _folder = prepare();
    let run = Path::new("/run/mogrix");
    let _ = fs::remove_dir_all(run);
    let program = || Command::new(env!("CARGO_BIN_EXE_mogrix-appd"));
    let status = program().status().unwrap();
    assert_eq!(status.code(), Some(1), "it needs its folder");
    fs::create_dir_all(run).unwrap();
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let mut launcher = KillOnDrop(program().spawn().unwrap());
        until("the launcher", || sys::connect(&run.join("appd.sock")).ok());
        assert_eq!(program().status().unwrap().code(), Some(1), "a second one");
        let number = libc::pid_t::try_from(launcher.0.id()).unwrap();
        assert!(number > 1);
        // SAFETY: kill takes no pointer. The child has not been reaped.
        assert_eq!(unsafe { libc::kill(number, signal) }, 0);
        let status = until("its end", || launcher.0.try_wait().unwrap());
        assert_eq!(status.code(), Some(0), "{status}");
        assert!(!run.join("appd.sock").exists());
    }
}
