//! Installing and removing through the launcher, without root. A test can hold
//! an install at any step and see what else goes on.

mod common;

use common::{answer, ask, is_dead, number_in, until, Folder, Launcher, Player};
use mogrix_apphost::appd::Config;
use mogrix_apphost::catalog;
use mogrix_apphost::fsys::Lock;
use mogrix_apphost::install::{Step, RESERVE};
use mogrix_apphost::testkit::{Builder, TestKey};
use mogrix_apphost::wire::{Answer, End, Outcome, Reason, Refused, Remove, Request};
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Where the work can be held up: each question for the free space, counted
/// from 1, and each step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    FreeSpace(usize),
    Passed(Step),
}

/// Before anything is copied.
const COPYING: Place = Place::FreeSpace(1);
/// With the copy checked, before anything is unpacked.
const MEASURING: Place = Place::FreeSpace(2);

#[derive(Default)]
struct Gate {
    /// The place to stop at, and whether the work has come to it.
    held: Mutex<(Option<Place>, bool)>,
    changed: Condvar,
}

impl Gate {
    fn hold(place: Place) -> Arc<Gate> {
        let gate = Gate::default();
        gate.held.lock().unwrap().0 = Some(place);
        Arc::new(gate)
    }

    fn pass(&self, place: Place) {
        let mut held = self.held.lock().unwrap();
        while held.0 == Some(place) {
            held.1 = true;
            self.changed.notify_all();
            held = self.changed.wait(held).unwrap();
        }
    }

    fn wait(&self) {
        let limit = Duration::from_secs(10);
        let held = self.held.lock().unwrap();
        let (held, _) = self
            .changed
            .wait_timeout_while(held, limit, |held| !held.1)
            .unwrap();
        assert!(held.1, "the work never came there");
    }

    fn open(&self) {
        self.held.lock().unwrap().0 = None;
        self.changed.notify_all();
    }
}

struct Bench {
    folder: Folder,
    key: TestKey,
}

impl Bench {
    fn new() -> Bench {
        let folder = Folder::new();
        let key = TestKey::new().unwrap();
        fs::copy(key.public(), folder.0.join("key.pub")).unwrap();
        Bench { folder, key }
    }

    fn apps(&self) -> PathBuf {
        self.folder.0.join("apps")
    }

    /// A configuration that stops where `gate` says.
    fn held_by(&self, gate: &Arc<Gate>) -> Config {
        let mut config = self.folder.config();
        let asked = AtomicUsize::new(0);
        let (space, steps) = (Arc::clone(gate), Arc::clone(gate));
        config.free_space = Arc::new(move |_| {
            space.pass(Place::FreeSpace(asked.fetch_add(1, Ordering::Relaxed) + 1));
            Ok(1 << 40)
        });
        config.watch = Some(Arc::new(move |step| steps.pass(Place::Passed(step))));
        config
    }

    /// A package open for reading.
    fn package(&self, builder: &Builder) -> File {
        self.file(&builder.build(&self.key).unwrap())
    }

    fn file(&self, bytes: &[u8]) -> File {
        let path = self.folder.0.join("package.run");
        fs::write(&path, bytes).unwrap();
        File::open(path).unwrap()
    }

    fn send(&self, package: &File) -> OwnedFd {
        ask(
            &self.folder.socket(),
            &Request::install(),
            &[package.as_fd()],
        )
    }

    fn install(&self, package: &File) -> Option<Answer> {
        let connection = self.send(package);
        let first = answer(connection.as_fd());
        assert_eq!(answer(connection.as_fd()), None, "it goes on");
        first
    }

    fn send_remove(&self, id: &str, state: bool) -> OwnedFd {
        let id = id.to_owned();
        let request = Request::remove(Remove { id, state });
        ask(&self.folder.socket(), &request, &[])
    }

    fn remove(&self, id: &str, state: bool) -> Option<Answer> {
        answer(self.send_remove(id, state).as_fd())
    }

    fn installed(&self) -> Vec<(String, String)> {
        catalog::installed(&self.apps())
            .into_iter()
            .map(|app| (app.manifest.id, app.manifest.version))
            .collect()
    }

    /// What is in the folder of all apps besides apps, their state and the lock.
    fn rest(&self) -> Vec<String> {
        let mut rest: Vec<String> = fs::read_dir(self.apps())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with('.') && name != ".lock")
            .collect();
        rest.sort();
        rest
    }
}

/// An app that ends with 7.
fn seven(id: &str) -> Builder {
    Builder::new()
        .id(id)
        .name("Seven")
        .exec("run")
        .file("run", b"#!/bin/sh\nexit 7\n")
}

fn installed(name: &str) -> Option<Answer> {
    let name = name.to_owned();
    let left_over = None;
    Some(Answer::Installed { name, left_over })
}

fn refusal(answer: Option<Answer>) -> Refused {
    match answer {
        Some(Answer::Refused(refused)) => refused,
        other => panic!("{other:?}"),
    }
}

fn pairs(found: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |&(id, version): &(&str, &str)| (id.to_owned(), version.to_owned());
    found.iter().map(own).collect()
}

#[test]
fn an_app_is_installed_started_updated_and_removed() {
    let bench = Bench::new();
    let _launcher = Launcher::start(bench.folder.config());
    let socket = bench.folder.socket();
    // Where the player has read to does not matter.
    let mut package = bench.package(&seven("seven"));
    package.seek(SeekFrom::End(0)).unwrap();
    assert_eq!(bench.install(&package), installed("Seven"));
    let player = Player::start(&socket, "seven");
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(7))));

    let update = seven("seven").version("2").name("Eight");
    assert_eq!(bench.install(&bench.package(&update)), installed("Eight"));
    assert_eq!(bench.installed(), pairs(&[("seven", "2")]));
    let home = bench.folder.home("seven");
    assert!(home.join("app.log").exists(), "the state was kept");

    assert_eq!(bench.remove("seven", false), Some(Answer::Removed));
    assert_eq!(bench.installed(), []);
    assert!(home.exists());
    // With the app gone, what it saved can still go.
    assert_eq!(bench.remove("seven", true), Some(Answer::Removed));
    assert!(!home.exists());
    let again = refusal(bench.remove("seven", true));
    assert_eq!(again.reason, Reason::NoSuchApp);
    assert_eq!(bench.rest(), Vec::<String>::new());
}

#[test]
fn only_an_id_can_be_removed() {
    let bench = Bench::new();
    let _launcher = Launcher::start(bench.folder.config());
    fs::write(bench.folder.0.join("precious"), "").unwrap();
    for id in [
        "",
        ".",
        "..",
        "../precious",
        "state",
        "y2player",
        "a/b",
        "A",
        "a\0",
    ] {
        let refused = refusal(bench.remove(id, true));
        assert_eq!(refused.reason, Reason::NoSuchApp, "{id:?}");
    }
    assert!(bench.folder.0.join("precious").exists());
}

/// The codes give the player the messages it has today.
#[test]
fn a_package_that_cannot_be_installed_is_told_by_its_code() {
    let bench = Bench::new();
    let _launcher = Launcher::start(bench.folder.config());
    let good = seven("seven").build(&bench.key).unwrap();
    let other_key = TestKey::new().unwrap();
    let changed = |at: usize| {
        let mut bytes = good.clone();
        bytes[at] ^= 1;
        bytes
    };
    let built = |builder: Builder| builder.build(&bench.key).unwrap();
    for (what, bytes, reason) in [
        ("empty", Vec::new(), Reason::Damaged),
        ("short", good[..16_000].to_vec(), Reason::Damaged),
        ("cut", good[..good.len() - 1].to_vec(), Reason::Damaged),
        ("changed", changed(good.len() - 1), Reason::Damaged),
        (
            "longer",
            built(seven("seven").trailing(b"x")),
            Reason::Damaged,
        ),
        ("signature", changed(8200), Reason::NotSigned),
        ("manifest", changed(8300), Reason::NotSigned),
        (
            "other key",
            seven("seven").build(&other_key).unwrap(),
            Reason::NotSigned,
        ),
        (
            "other machine",
            built(seven("seven").arch("vax")),
            Reason::BadPackage,
        ),
        ("id", built(seven("state")), Reason::BadPackage),
        (
            "no program",
            built(seven("seven").exec("bin/no")),
            Reason::BadPackage,
        ),
        (
            "no archive",
            built(seven("seven").payload(&[b'j'; 5000])),
            Reason::BadPackage,
        ),
        ("too big", vec![0; (10 << 20) + 1], Reason::BadPackage),
    ] {
        let refused = refusal(bench.install(&bench.file(&bytes)));
        assert_eq!(refused.reason, reason, "{what}: {refused:?}");
        assert!(!refused.why.is_empty());
        assert_eq!(bench.rest(), Vec::<String>::new(), "{what}");
    }
    assert_eq!(bench.installed(), []);
    fs::remove_file(bench.folder.0.join("key.pub")).unwrap();
    let refused = refusal(bench.install(&bench.file(&good)));
    assert_eq!(refused.reason, Reason::NoKey);
}

#[test]
fn the_copy_and_the_reserve_count_against_the_free_space() {
    let bench = Bench::new();
    let package = bench.package(&seven("seven"));
    let size = package.metadata().unwrap().len();
    let attempt = |free: u64| {
        let mut config = bench.folder.config();
        config.free_space = Arc::new(move |_| Ok(free));
        let _launcher = Launcher::start(config);
        let answer = bench.install(&package);
        assert_eq!(bench.rest(), Vec::<String>::new());
        answer
    };
    let refused = refusal(attempt(RESERVE + size - 1));
    let (needed, free) = (RESERVE + size, RESERVE + size - 1);
    assert_eq!(refused.reason, Reason::NoSpace { needed, free });
    assert!(refused.why.contains("97 MiB needed"), "{refused:?}");
    assert_eq!(attempt(RESERVE + size), installed("Seven"));

    // Asked again before unpacking, when the copy is there.
    let mut config = bench.folder.config();
    let asked = AtomicUsize::new(0);
    config.free_space = Arc::new(move |_| match asked.fetch_add(1, Ordering::Relaxed) {
        0 => Ok(1 << 40),
        _ => Ok(5),
    });
    let _launcher = Launcher::start(config);
    match refusal(bench.install(&package)).reason {
        Reason::NoSpace { needed, free: 5 } => assert!(needed > RESERVE),
        other => panic!("{other:?}"),
    }
    assert_eq!(bench.rest(), Vec::<String>::new());
}

#[test]
fn the_launcher_goes_on_while_it_installs() {
    let bench = Bench::new();
    let folder = &bench.folder;
    folder.install("stay", "", "echo $$ >\"$HOME/pid\"; exec sleep 60");
    let gate = Gate::hold(MEASURING);
    let _launcher = Launcher::start(bench.held_by(&gate));
    let socket = folder.socket();
    let package = bench.package(&seven("seven"));
    let install = bench.send(&package);
    gate.wait();

    let player = Player::start(&socket, "stay");
    let pid = number_in(&folder.home("stay").join("pid"));
    // One at a time, and not of this app.
    let second = bench.install(&package);
    assert_eq!(refusal(second).reason, Reason::Underway);
    let second = bench.remove("stay", false);
    assert_eq!(refusal(second).reason, Reason::Underway);
    let same = Player::ask(&socket, "seven", false, None);
    assert_eq!(refusal(same.answer()).reason, Reason::Busy);
    drop(player);
    until("the app's end", || is_dead(pid).then_some(()));
    let same = Player::ask(&socket, "seven", false, None);
    assert_eq!(refusal(same.answer()).reason, Reason::Updating);

    gate.open();
    assert_eq!(answer(install.as_fd()), installed("Seven"));
    let player = Player::start(&socket, "seven");
    assert_eq!(player.answer(), Some(Answer::Ended(End::Exit(7))));
}

#[test]
fn an_app_that_is_removed_does_not_start() {
    let bench = Bench::new();
    bench.folder.install("stay", "", "exec sleep 60");
    let gate = Gate::hold(Place::Passed(Step::Locked));
    let _launcher = Launcher::start(bench.held_by(&gate));
    let removal = bench.send_remove("stay", false);
    gate.wait();
    let player = Player::ask(&bench.folder.socket(), "stay", false, None);
    assert_eq!(refusal(player.answer()).reason, Reason::Updating);
    gate.open();
    assert_eq!(answer(removal.as_fd()), Some(Answer::Removed));
}

#[test]
fn a_running_app_is_not_updated_or_removed() {
    let bench = Bench::new();
    let _launcher = Launcher::start(bench.folder.config());
    let stay = seven("stay").file("more", b"").exec("stay");
    let stay = stay.file("stay", b"#!/bin/sh\nexec sleep 60\n");
    assert_eq!(bench.install(&bench.package(&stay)), installed("Seven"));
    let player = Player::start(&bench.folder.socket(), "stay");
    let update = bench.package(&stay.version("2"));
    assert_eq!(refusal(bench.install(&update)).reason, Reason::AppRunning);
    let removal = refusal(bench.remove("stay", true));
    assert_eq!(removal.reason, Reason::AppRunning);
    // Another can be.
    let other = bench.package(&seven("other"));
    assert_eq!(bench.install(&other), installed("Seven"));
    assert_eq!(bench.remove("other", false), Some(Answer::Removed));
    drop(player);
    assert_eq!(bench.installed(), pairs(&[("stay", "1.0.0")]));
    assert_eq!(bench.rest(), Vec::<String>::new());

    // Free again once it has ended.
    let update = bench.package(&seven("stay").version("2"));
    until("the update", || {
        match bench.install(&update) {
            Some(Answer::Installed { .. }) => Some(()),
            // The launcher may not have seen the player go.
            other => {
                assert_eq!(refusal(other).reason, Reason::AppRunning);
                None
            }
        }
    });
}

/// Runs an install or a removal up to `place`, does `then` there, lets it go on
/// and waits until it is over.
fn interrupted(bench: &Bench, place: Place, start: impl Fn() -> OwnedFd, then: impl Fn(OwnedFd)) {
    let gate = Gate::hold(place);
    let mut config = bench.held_by(&gate);
    config.end_limit = Duration::from_secs(10);
    let launcher = Launcher::start(config);
    let connection = start();
    gate.wait();
    then(connection);
    // Seen by the launcher before the work goes on: it answers in order.
    let other = bench.remove("other", false);
    assert_eq!(refusal(other).reason, Reason::Underway);
    gate.open();
    // Over before the launcher ends, which would stop it as well.
    until("the end of the work", || {
        let other = refusal(bench.remove("other", false));
        (other.reason == Reason::NoSuchApp).then_some(())
    });
    // Told here, so that nothing of it is left.
    let request = Request::last_outcome();
    let told = answer(ask(&bench.folder.socket(), &request, &[]).as_fd());
    assert!(
        matches!(told, Some(Answer::LastOutcome(Some(_)))),
        "{told:?}"
    );
    launcher.stop().unwrap();
}

#[test]
fn a_player_that_leaves_stops_an_install_that_has_changed_nothing() {
    let bench = Bench::new();
    let package = bench.package(&seven("seven"));
    let start = || bench.send(&package);
    for place in [
        COPYING,
        MEASURING,
        Place::Passed(Step::Locked),
        Place::Passed(Step::Unpacked),
        Place::Passed(Step::Synced),
    ] {
        interrupted(&bench, place, start, drop);
        assert_eq!(bench.installed(), [], "{place:?}");
        assert!(!bench.rest().contains(&".package".to_owned()));
    }
    // A second message stops it too, and is told.
    interrupted(&bench, MEASURING, start, |connection| {
        Request::install().send(connection.as_fd(), &[]).unwrap();
        let refused = refusal(answer(connection.as_fd()));
        assert_eq!(refused.reason, Reason::SecondMessage);
    });
    assert_eq!(bench.installed(), []);
    // From here on it goes through.
    for step in [Step::StateReady, Step::ReleaseInPlace, Step::Switched] {
        interrupted(&bench, Place::Passed(step), start, drop);
        assert_eq!(bench.installed(), pairs(&[("seven", "1.0.0")]), "{step:?}");
        assert_eq!(bench.rest(), Vec::<String>::new());
        fs::remove_dir_all(bench.apps().join("seven")).unwrap();
    }
}

#[test]
fn a_player_that_leaves_stops_a_removal_only_before_it_begins() {
    let bench = Bench::new();
    bench.folder.install("stay", "", "exit 0");
    let start = || bench.send_remove("stay", false);
    interrupted(&bench, Place::Passed(Step::Locked), start, drop);
    assert_eq!(bench.installed(), pairs(&[("stay", "1")]));
    interrupted(&bench, Place::Passed(Step::Unlisted), start, drop);
    assert!(!bench.apps().join("stay").exists());
}

/// The bench of a test that has started this as a player.
const PLAYER_OF: &str = "MOGRIX_TEST_PLAYER_OF";

/// Does nothing by itself. As a process of its own it is a player that installs
/// the package, or asks what became of the last one, and says what it is told.
#[test]
fn player_process() {
    let Some(folder) = std::env::var_os(PLAYER_OF) else {
        return;
    };
    let folder = Folder::of_parent(folder.into());
    let package = File::open(folder.0.join("package.run")).unwrap();
    let connection = match std::env::var_os("ASK") {
        Some(_) => ask(&folder.socket(), &Request::last_outcome(), &[]),
        None => ask(&folder.socket(), &Request::install(), &[package.as_fd()]),
    };
    println!("answer: {:?}", answer(connection.as_fd()));
}

fn player(bench: &Bench) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "player_process", "--nocapture"])
        .env(PLAYER_OF, &bench.folder.0);
    command
}

/// What the next player is told of the last install or removal.
fn next_player_hears(bench: &Bench) -> String {
    let output = player(bench).env("ASK", "1").output().unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    let line = said.lines().find_map(|line| line.split_once("answer: "));
    line.unwrap_or_else(|| panic!("{said}")).1.to_owned()
}

#[test]
fn the_next_player_hears_once_what_became_of_a_killed_ones_install() {
    let bench = Bench::new();
    bench.package(&seven("seven"));
    let nothing = "Some(LastOutcome(None))";
    for (place, outcome) in [
        (MEASURING, "Stopped"),
        (Place::Passed(Step::Switched), "Installed"),
    ] {
        let gate = Gate::hold(place);
        let launcher = Launcher::start(bench.held_by(&gate));
        assert_eq!(next_player_hears(&bench), nothing);
        let mut killed = player(&bench).stdout(Stdio::null()).spawn().unwrap();
        gate.wait();
        killed.kill().unwrap();
        killed.wait().unwrap();
        // The work goes on, so there is nothing to tell yet.
        let early = next_player_hears(&bench);
        assert!(early.contains("Underway"), "{early}");
        gate.open();
        let told = until("the outcome", || {
            let told = next_player_hears(&bench);
            (!told.contains("Underway")).then_some(told)
        });
        assert!(
            told.contains("removed: None") && told.contains(outcome),
            "{told}"
        );
        assert_eq!(next_player_hears(&bench), nothing);
        launcher.stop().unwrap();
    }
    assert_eq!(bench.installed(), pairs(&[("seven", "1.0.0")]));
    assert_eq!(bench.rest(), Vec::<String>::new());
}

#[test]
fn an_outcome_is_kept_while_the_launcher_is_restarted() {
    let bench = Bench::new();
    bench.folder.install("stay", "", "exit 0");
    let last = |bench: &Bench| {
        let request = Request::last_outcome();
        let connection = ask(&bench.folder.socket(), &request, &[]);
        answer(connection.as_fd())
    };
    let gate = Gate::hold(Place::Passed(Step::Unlisted));
    let launcher = Launcher::start(bench.held_by(&gate));
    let removal = bench.send_remove("stay", false);
    gate.wait();
    drop(removal);
    // It has seen the player go.
    assert_eq!(refusal(last(&bench)).reason, Reason::Underway);
    gate.open();
    launcher.stop().unwrap();
    assert_eq!(bench.rest(), [".outcome"]);

    let _launcher = Launcher::start(bench.folder.config());
    let outcome = Outcome {
        removed: Some("stay".to_owned()),
        answer: Box::new(Answer::Removed),
    };
    assert_eq!(last(&bench), Some(Answer::LastOutcome(Some(outcome))));
    assert_eq!(last(&bench), Some(Answer::LastOutcome(None)));
    // One that is told is not kept, and one that cannot be read is none.
    refusal(bench.remove("stay", false));
    assert_eq!(last(&bench), Some(Answer::LastOutcome(None)));
    fs::write(bench.apps().join(".outcome"), "{").unwrap();
    assert_eq!(last(&bench), Some(Answer::LastOutcome(None)));
    assert_eq!(bench.rest(), Vec::<String>::new());
}

#[test]
fn a_launcher_that_ends_stops_an_install() {
    let bench = Bench::new();
    let package = bench.package(&seven("seven"));
    let gate = Gate::hold(MEASURING);
    let launcher = Launcher::start(bench.held_by(&gate));
    let install = bench.send(&package);
    gate.wait();
    let opener = std::thread::spawn({
        let gate = Arc::clone(&gate);
        let socket = bench.folder.socket();
        move || {
            // The socket goes as the launcher begins to end.
            until("the end to begin", || (!socket.exists()).then_some(()));
            std::thread::sleep(Duration::from_millis(100));
            gate.open();
        }
    });
    launcher.stop().unwrap();
    opener.join().unwrap();
    assert_eq!(refusal(answer(install.as_fd())).reason, Reason::Stopped);
    assert_eq!(bench.installed(), []);
}

#[test]
fn an_install_that_does_not_stop_is_cut_off() {
    let bench = Bench::new();
    let package = bench.package(&seven("seven"));
    let gate = Gate::hold(MEASURING);
    let mut config = bench.held_by(&gate);
    config.end_limit = Duration::from_millis(300);
    let launcher = Launcher::start(config);
    let install = bench.send(&package);
    gate.wait();
    let before = Instant::now();
    launcher.stop().unwrap();
    assert!(before.elapsed() < Duration::from_secs(5));
    assert_eq!(refusal(answer(install.as_fd())).reason, Reason::Stopped);
    gate.open();
    // Here the process goes on, and so does the thread, until it sees the stop.
    until("the lock", || {
        Lock::take(&bench.apps().join(".lock")).unwrap()
    });
}

#[test]
fn a_copy_that_was_left_is_removed_at_the_start() {
    let bench = Bench::new();
    let left = bench.apps().join(".package");
    fs::write(&left, "left").unwrap();
    drop(Launcher::start(bench.folder.config()));
    assert!(!left.exists());
    // A link is removed itself.
    let precious = bench.folder.0.join("precious");
    fs::write(&precious, "precious").unwrap();
    symlink(&precious, &left).unwrap();
    drop(Launcher::start(bench.folder.config()));
    assert!(fs::symlink_metadata(&left).is_err());
    assert_eq!(fs::read(&precious).unwrap(), b"precious");
}

#[test]
fn an_install_by_another_program_keeps_this_one_out() {
    let bench = Bench::new();
    let _launcher = Launcher::start(bench.folder.config());
    let package = bench.package(&seven("seven"));
    let lock = Lock::take(&bench.apps().join(".lock")).unwrap().unwrap();
    assert_eq!(refusal(bench.install(&package)).reason, Reason::Underway);
    bench.folder.install("stay", "", "");
    let removal = refusal(bench.remove("stay", false));
    assert_eq!(removal.reason, Reason::Underway);
    drop(lock);
    assert_eq!(bench.install(&package), installed("Seven"));
}

#[test]
fn what_the_player_does_to_its_file_does_not_reach_the_copy() {
    let bench = Bench::new();
    let bytes = seven("seven").build(&bench.key).unwrap();
    let path = bench.folder.0.join("package.run");
    // How long it is, is asked before the first question for the free space.
    for (place, change, expected) in [
        (COPYING, "grow", None),
        (COPYING, "shrink", Some(Reason::Damaged)),
        (MEASURING, "shrink", None),
        (MEASURING, "scribble", None),
    ] {
        let gate = Gate::hold(place);
        let _launcher = Launcher::start(bench.held_by(&gate));
        let install = bench.send(&bench.file(&bytes));
        gate.wait();
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        match change {
            "grow" => {
                file.seek(SeekFrom::End(0)).unwrap();
                file.write_all(&[0; 100_000]).unwrap();
            }
            "shrink" => file.set_len(100).unwrap(),
            _ => file.write_all(&vec![0; bytes.len()]).unwrap(),
        }
        gate.open();
        let got = answer(install.as_fd());
        match expected {
            None => {
                assert_eq!(got, installed("Seven"), "{place:?} {change}");
                fs::remove_dir_all(bench.apps().join("seven")).unwrap();
            }
            Some(reason) => assert_eq!(refusal(got).reason, reason),
        }
    }
}

fn open_files() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

/// How often a thread has stopped running.
fn switches(task: libc::pid_t) -> u64 {
    let status = fs::read_to_string(format!("/proc/self/task/{task}/status")).unwrap();
    let counts = status.lines().filter_map(|line| {
        let (name, count) = line.split_once(":\t")?;
        name.ends_with("ctxt_switches")
            .then(|| count.parse::<u64>().unwrap())
    });
    counts.sum()
}

#[test]
fn nothing_is_left_open_and_nothing_wakes_the_launcher() {
    let bench = Bench::new();
    let good = bench.package(&seven("seven"));
    let bad = File::open("/proc/self/status").unwrap();
    let gate = Gate::hold(Place::FreeSpace(12));
    let launcher = Launcher::start(bench.held_by(&gate));
    let task = launcher.task;
    let stays_asleep = |when: &str| {
        std::thread::sleep(Duration::from_millis(300));
        let before = switches(task);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(switches(task), before, "{when}");
    };
    stays_asleep("at first");
    let before = open_files();
    let threads = || fs::read_dir("/proc/self/task").unwrap().count();
    let threads_before = threads();
    // Two questions for each good one, and one for each bad.
    for _ in 0..3 {
        assert_eq!(bench.install(&good), installed("Seven"));
        assert_eq!(refusal(bench.install(&bad)).reason, Reason::Damaged);
        assert_eq!(bench.remove("seven", true), Some(Answer::Removed));
        refusal(bench.remove("seven", true));
    }
    drop(bench.send(&good));
    until("all files to be closed", || {
        ((open_files(), threads()) == (before, threads_before)).then_some(())
    });
    stays_asleep("afterwards");
    let asked = [bench.send(&good), bench.send(&good)];
    // One is held at its first or second question, the other is refused.
    gate.wait();
    drop(asked);
    stays_asleep("while it installs");
    gate.open();
}

#[test]
fn the_copy_is_for_root_alone() {
    let bench = Bench::new();
    let big: Vec<u8> = (0..8_000_000u32)
        .map(|n| (n.wrapping_mul(n) >> 7) as u8)
        .collect();
    let package = bench.package(&seven("seven").file("big", &big));
    let _launcher = Launcher::start(bench.folder.config());
    let install = bench.send(&package);
    let copy = bench.apps().join(".package");
    let mode = until("the copy", || Some(fs::metadata(&copy).ok()?.mode()));
    assert_eq!(mode & 0o7777, 0o600);
    assert_eq!(answer(install.as_fd()), installed("Seven"));
    assert!(!copy.exists());
}

#[test]
fn the_folder_of_all_apps_is_made() {
    let bench = Bench::new();
    fs::remove_dir(bench.apps()).unwrap();
    let _launcher = Launcher::start(bench.folder.config());
    let package = bench.package(&seven("seven"));
    assert_eq!(bench.install(&package), installed("Seven"));
    let mode = fs::metadata(bench.apps()).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o755);
    assert!(Path::new(&bench.folder.home("seven")).exists());
}
