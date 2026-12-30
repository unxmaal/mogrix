//! The player's whole way to its apps, as on the player: the real
//! `mogrix-appd`, started and stopped by `S89mogrix-appd` under BusyBox and the
//! image's own supervisor, and a player that is user 991 with the groups it has
//! there, no capabilities and no way to get any.
//!
//! For root in a container of its own, as `appd_root`. `/data` and `/run` must be
//! empty mounts, `openssl` must be at its place, and `BUSYBOX` and
//! `PLATFORM_SUPERVISE` name those two programs.

mod common;

use common::{is_dead, number_in, until, TESTAPP};
use mogrix_apphost::bundle::open_regular;
use mogrix_apphost::catalog;
use mogrix_apphost::client::{Connection, Heard};
use mogrix_apphost::keyfile;
use mogrix_apphost::session::{Event, Key, Reason, Session};
use mogrix_apphost::sys;
use mogrix_apphost::testkit::{Builder, TestKey};
use mogrix_apphost::users::AppUsers;
use mogrix_apphost::wire::{Remove, Request, SOCKET};
use std::fs::{self, File, Permissions};
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::{chown, symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const APPD: &str = env!("CARGO_BIN_EXE_mogrix-appd");
const APPS: &str = "/data/mogrix/apps";
const HOME: &str = "/data/mogrix/apps/state/clock";
/// The storage, whose files are the player's own.
const STORAGE: &str = "/run/storage";
const WHAT: &str = "MOGRIX_PLAYER_DOES";
const SECOND: Duration = Duration::from_secs(1);

// The player's side. Each part is a process of its own.

fn say(line: &str) {
    println!("said: {line}");
}

#[test]
#[ignore = "needs root in a container of its own"]
fn player_process() {
    let Ok(what) = std::env::var(WHAT) else {
        return;
    };
    let (what, file) = what.split_once(' ').unwrap_or((&what, ""));
    match what {
        "who" => who(),
        "install" => {
            let (package, _) = open_regular(Path::new(file)).unwrap();
            say(&asked(&Request::install(), &[package.as_fd()]));
        }
        "remove" => {
            let (id, state) = ("clock".to_owned(), true);
            say(&asked(&Request::remove(Remove { id, state }), &[]));
        }
        "outcome" => say(&asked(&Request::last_outcome(), &[])),
        "play" => play(),
        "stay" => stay(),
        other => panic!("{other}"),
    }
}

/// What it is, and what it cannot do by itself.
fn who() {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    for name in [
        "Uid",
        "Gid",
        "Groups",
        "CapPrm",
        "CapEff",
        "CapBnd",
        "NoNewPrivs",
    ] {
        let line = status.lines().find(|line| line.starts_with(name)).unwrap();
        say(line
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .as_str());
    }
    let refused = |error: std::io::Error| assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    refused(fs::write(format!("{APPS}/mine"), "").unwrap_err());
    refused(fs::write(format!("{APPS}/clock/mine"), "").unwrap_err());
    refused(fs::remove_dir_all(format!("{APPS}/clock/current/bin")).unwrap_err());
    refused(fs::read_dir(HOME).unwrap_err());
    refused(File::open(format!("{APPS}/.lock")).unwrap_err());
    refused(fs::remove_file(SOCKET).unwrap_err());
    // SAFETY: setuid takes an integer.
    assert_eq!(unsafe { libc::setuid(990) }, -1);
}

fn asked(request: &Request, files: &[BorrowedFd<'_>]) -> String {
    let connection = Connection::ask(Path::new(SOCKET), request, files).unwrap();
    loop {
        match connection.hear() {
            Heard::Nothing => {
                let limit = Some(60 * SECOND);
                let news = sys::wait_readable(&[Some(connection.as_fd())], limit).unwrap();
                assert_eq!(news, [true], "no answer");
            }
            heard => return format!("{heard:?}"),
        }
    }
}

/// Starts Clock as the player does, once there is somebody to ask.
fn start() -> Session {
    let clock = catalog::find(Path::new(APPS), "clock").unwrap().manifest;
    let name = clock.key_file.unwrap();
    let key = keyfile::find(&[STORAGE.into()], &name).unwrap();
    until("the launcher", || {
        let now = Instant::now();
        Session::ask(
            Path::new(SOCKET),
            "clock",
            clock.sound,
            clock.reads,
            key.as_ref(),
            None,
            now,
        )
        .ok()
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

fn end(session: &mut Session) -> Reason {
    until("the end", || {
        let events = session.poll(Instant::now());
        events.into_iter().find_map(|event| match event {
            Event::Ended(reason) => Some(reason),
            Event::Frame | Event::Preparing => None,
        })
    })
}

/// Clock from its start to its orderly end.
fn play() {
    let mut session = start();
    let mut sound = session.take_sound().unwrap();
    first_frame(&mut session);
    assert_eq!(session.take_key_error(), None);
    let mut heard = 0;
    until("sound", || {
        session.poll(Instant::now());
        let mut bytes = [0; 4096];
        if let Ok(length) = sound.read(&mut bytes) {
            heard += bytes[..length].iter().filter(|byte| **byte != 0).count();
        }
        (heard > 4096).then_some(())
    });
    session.send_key(Key::Select, true, Instant::now());
    session.send_key(Key::Select, false, Instant::now());
    session.close(Instant::now());
    say(&format!("{:?}", end(&mut session)));
}

/// Clock, until somebody ends it.
fn stay() {
    let mut session = start();
    first_frame(&mut session);
    say("started");
    say(&format!("{:?}", end(&mut session)));
}

// Root's side.

struct Player {
    child: Child,
    said: BufReader<ChildStdout>,
}

impl Player {
    fn start(what: &str) -> Player {
        let mut child = Command::new("setpriv")
            .args(["--reuid=991", "--regid=991", "--groups=28,29,992,993"])
            .args(["--inh-caps=-all", "--bounding-set=-all", "--no-new-privs"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "player_process", "--ignored", "--nocapture"])
            .env(WHAT, what)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let said = BufReader::new(child.stdout.take().unwrap());
        Player { child, said }
    }

    /// What it says next, or "" at its end.
    fn hears(&mut self) -> String {
        loop {
            let mut line = String::new();
            if self.said.read_line(&mut line).unwrap() == 0 {
                return line;
            }
            if let Some((_, said)) = line.trim_end().split_once("said: ") {
                return said.to_owned();
            }
        }
    }

    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

/// All that a player says that does this, and does it without trouble.
fn player(what: &str) -> Vec<String> {
    let mut player = Player::start(what);
    let mut lines = Vec::new();
    loop {
        match player.hears() {
            line if line.is_empty() => break,
            line => lines.push(line),
        }
    }
    assert!(player.child.wait().unwrap().success(), "{what}: {lines:?}");
    lines
}

/// The init script with this argument, its exit code, and how long it took.
fn s89(argument: &str) -> (Option<i32>, Duration) {
    let before = Instant::now();
    let status = Command::new("/bb/sh")
        .args(["/etc/init.d/S89mogrix-appd", argument])
        .env("PATH", "/bb")
        .stdin(Stdio::null())
        .status()
        .unwrap();
    (status.code(), before.elapsed())
}

fn program(from: &str, to: &str) {
    fs::create_dir_all(Path::new(to).parent().unwrap()).unwrap();
    fs::copy(from, to).unwrap_or_else(|error| panic!("{from}: {error}"));
    fs::set_permissions(to, Permissions::from_mode(0o755)).unwrap();
}

/// Everything at its place in the image.
fn prepare() -> TestKey {
    let marked = std::env::var_os("MOGRIX_ROOT_TESTS").is_some_and(|value| value == "container");
    assert!(marked, "only for a container of its own");
    assert_eq!(sys::own_users().unwrap(), [0; 3], "only for root");
    let named = |name| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    program(APPD, "/usr/sbin/mogrix-appd");
    let supervise = named("PLATFORM_SUPERVISE");
    program(&supervise, "/usr/libexec/y2/platform-supervise");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/init/S89mogrix-appd");
    program(script, "/etc/init.d/S89mogrix-appd");
    let busybox = named("BUSYBOX");
    fs::create_dir("/bb").unwrap();
    let list = Command::new(&busybox).arg("--list").output().unwrap();
    for name in String::from_utf8(list.stdout).unwrap().lines() {
        symlink(&busybox, Path::new("/bb").join(name)).unwrap();
    }
    // Some hosts' BusyBox has no `mountpoint`; the image's does.
    if !Path::new("/bb/mountpoint").exists() {
        symlink("/usr/bin/mountpoint", "/bb/mountpoint").unwrap();
    }
    let key = TestKey::new().unwrap();
    program(
        key.public().to_str().unwrap(),
        "/usr/share/mogrix/app-key.pub",
    );
    fs::create_dir_all("/run/y2").unwrap();
    fs::create_dir_all(STORAGE).unwrap();
    owned(Path::new(STORAGE), 0o700);
    key
}

fn owned(path: &Path, mode: u32) {
    chown(path, Some(991), Some(991)).unwrap();
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

/// Clock: the test app with sound, a key, and a child that leaves its session
/// and ignores every signal that can be ignored.
fn clock(key: &TestKey, version: &str, more: &[u8]) -> PathBuf {
    let script = br#"#!/bin/sh
cat /proc/self/status >"$HOME/status"
cat "$HOME/openai-key" >"$HOME/seen"
trap '' TERM HUP INT
setsid sh -c 'trap "" TERM HUP INT; echo $$ >"$HOME/child"; while :; do sleep 1; done' &
echo $$ >"$HOME/pid"
"#;
    let script = [script, format!("exec '{TESTAPP}' sound\n").as_bytes()].concat();
    let path = Path::new(STORAGE).join("clock.run");
    Builder::new()
        .id("clock")
        .name("Clock")
        .version(version)
        .key_file("openai-key")
        .sound()
        .exec("bin/run")
        .file("bin/run", &script)
        .file("share/more", more)
        .write(key, &path)
        .unwrap();
    owned(&path, 0o600);
    path
}

fn processes_of_apps() -> Vec<String> {
    let entries = fs::read_dir("/proc").unwrap().filter_map(Result::ok);
    let ours = entries.filter(|entry| {
        entry
            .metadata()
            .is_ok_and(|found| AppUsers::DEVICE.has(found.uid()))
    });
    ours.map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| name.parse().is_ok_and(|pid| !is_dead(pid)))
        .collect()
}

fn launcher() -> u32 {
    until("the launcher", || {
        sys::connect(Path::new(SOCKET)).ok()?;
        Some(number_in(Path::new("/run/y2/apps.pid")))
    })
}

fn signal(pid: u32, signal: libc::c_int) {
    // SAFETY: kill takes no pointer. The number is that of the launcher, which
    // its supervisor has not reaped.
    assert_eq!(unsafe { libc::kill(pid.cast_signed(), signal) }, 0);
}

#[test]
#[ignore = "needs root in a container of its own"]
fn user_991_has_all_of_its_apps_through_the_launcher() {
    let key = prepare();
    let (code, took) = s89("start");
    assert_eq!(code, Some(0));
    println!("start: {took:?}");
    let first = launcher();
    let installed = "Answer(Installed { name: \"Clock\", left_over: None })";
    let nothing = "Answer(LastOutcome(None))";
    assert_eq!(player("outcome"), [nothing]);

    // Install, and what the player is and cannot do.
    let package = format!("install {}", clock(&key, "1", b"").display());
    assert_eq!(player(&package), [installed]);
    let none = "0000000000000000";
    assert_eq!(
        player("who"),
        [
            "Uid: 991 991 991 991".to_owned(),
            "Gid: 991 991 991 991".to_owned(),
            "Groups: 28 29 992 993".to_owned(),
            format!("CapPrm: {none}"),
            format!("CapEff: {none}"),
            format!("CapBnd: {none}"),
            "NoNewPrivs: 1".to_owned(),
        ]
    );

    // Start with key and sound, and end.
    let secret = Path::new(STORAGE).join("openai-key");
    fs::write(&secret, "sk-one").unwrap();
    owned(&secret, 0o600);
    assert_eq!(player("play"), ["Exited(0)"]);
    let home = Path::new(HOME);
    assert_eq!(fs::read_to_string(home.join("seen")).unwrap(), "sk-one");
    let status = fs::read_to_string(home.join("status")).unwrap();
    for line in [
        "Uid:\t21000\t21000\t21000\t21000",
        "Gid:\t21000\t21000\t21000\t21000",
        "Groups:\t \n",
    ] {
        assert!(status.contains(line), "{line:?} {status}");
    }
    assert!(processes_of_apps().is_empty());

    // The launcher is killed: the app ends, and the next launcher ends the rest.
    let mut stays = Player::start("stay");
    assert_eq!(stays.hears(), "started");
    let app = number_in(&home.join("pid"));
    signal(first, libc::SIGKILL);
    let said = stays.hears();
    assert!(
        ["LauncherGone", "Killed(9)"].contains(&said.as_str()),
        "{said}"
    );
    assert!(stays.child.wait().unwrap().success());
    until("the app's end", || is_dead(app).then_some(()));
    until("another launcher", || {
        let pid = fs::read_to_string("/run/y2/apps.pid").ok()?;
        (pid.trim() != first.to_string()).then_some(())
    });
    launcher();
    assert!(processes_of_apps().is_empty());
    assert_eq!(player("play"), ["Exited(0)"]);

    // The player is killed: the app ends with all that it started.
    let mut stays = Player::start("stay");
    assert_eq!(stays.hears(), "started");
    assert!(processes_of_apps().len() >= 2);
    stays.kill();
    until("the end of all", || {
        processes_of_apps().is_empty().then_some(())
    });
    assert_eq!(player("play"), ["Exited(0)"]);

    // Killed while it updates: the next one hears what became of it.
    let more: Vec<u8> = (0..30_000_000u32)
        .map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let update = format!("install {}", clock(&key, "2", &more).display());
    let killed = Player::start(&update);
    let copy = Path::new(APPS).join(".package");
    until("the copy", || copy.exists().then_some(()));
    killed.kill();
    let told = until("the outcome", || {
        let told = player("outcome").remove(0);
        (!told.contains("Underway")).then_some(told)
    });
    assert!(
        told.contains("Stopped") && told.contains("removed: None"),
        "{told}"
    );
    assert_eq!(player("outcome"), [nothing]);
    assert!(!copy.exists());
    let version = || {
        let app = catalog::find(Path::new(APPS), "clock");
        app.map(|app| app.manifest.version)
    };
    assert_eq!(version().as_deref(), Some("1"));
    assert_eq!(player(&update), [installed]);
    assert_eq!(version().as_deref(), Some("2"));

    // Remove, with what it saved.
    assert_eq!(player("remove"), ["Answer(Removed)"]);
    assert_eq!(version(), None);
    assert!(!home.exists());

    // How long a stop takes.
    let (code, took) = s89("stop");
    assert_eq!(code, Some(0));
    println!("stop without an app: {took:?}");
    assert_eq!(s89("start").0, Some(0));
    launcher();
    assert_eq!(player(&update), [installed]);
    let mut stays = Player::start("stay");
    assert_eq!(stays.hears(), "started");
    let (code, took) = s89("stop");
    assert_eq!(code, Some(0));
    println!("stop with an app that ignores the signal: {took:?}");
    assert!(took < 2 * SECOND);
    assert!(processes_of_apps().is_empty());
    assert_eq!(stays.hears(), "Killed(9)");
    assert_eq!(s89("start").0, Some(0));
    let hangs = launcher();
    signal(hangs, libc::SIGSTOP);
    let (code, took) = s89("stop");
    println!("stop with a launcher that hangs: {took:?}");
    assert_eq!(code, Some(1));
    signal(hangs, libc::SIGKILL);
}
