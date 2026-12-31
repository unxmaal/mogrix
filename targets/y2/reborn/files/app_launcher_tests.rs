//! Apps that `mogrix-appd` starts, with Reborn as the user it is and without
//! root. The launcher is the real one, in a process of its own, with folders of
//! the test and no user to change to. Two files tell it how much space there is
//! and where to stop. Build `mogrix-testapp` first:
//! `cargo build -p mogrix-apphost --bins`.
use super::sound_life_tests::{Reborn, Who, LIMIT, SILENT, TONE};
use super::tests::{starting, testapp, Folder};
use super::{message, way, AppManager, Reason, Way};
use crate::app_installer::Failure;
use mogrix_apphost::appd::{serve, Config};
use mogrix_apphost::fsys;
use mogrix_apphost::install::Step;
use mogrix_apphost::sys;
use mogrix_apphost::testkit::{Builder, Helper, TestKey};
use mogrix_apphost::wire::{Answer, Reason as Refusal, Refused};
use reborn_core::{
    Action, AppsRequest, Effect, NormalizedInput, PhysicalControl, PlaybackState, Screen,
};
use std::{
    fs, io,
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

const NO_START: &str = "Apps can't start right now";
const NOT_SIGNED: &str = "This app isn't signed for this player";
const DAMAGED: &str = "The file is damaged. Copy it again.";
const NO_SPACE: &str = "Not enough space";
const NOT_INSTALLED: &str = "Couldn't install the app";
const KEY: &str = "openai-key";

fn socket(data: &Path) -> PathBuf {
    data.join("run/appd.sock")
}

/// Does nothing by itself. `Launcher` runs it as a process of its own, whose
/// "app folder" is the test's.
#[test]
fn launcher_process() {
    let Some(data) = std::env::var_os("MOGRIX_APP_DIR").map(PathBuf::from) else {
        return;
    };
    if !data.join("run").is_dir() {
        return;
    }
    let config = Config {
        socket: socket(&data),
        group: None,
        players: vec![fsys::app_user().uid],
        apps: data.join("apps"),
        app_users: None,
        max_processes: None,
        key: data.join("app-key.pub"),
        package_limit: 10 << 20,
        free_space: {
            let data = data.clone();
            Arc::new(move |_| {
                let free = fs::read_to_string(data.join("free"));
                Ok(free.map_or(1 << 40, |free| free.parse().unwrap()))
            })
        },
        watch: {
            let (hold, held) = (data.join("hold"), data.join("held"));
            Some(Arc::new(move |step| {
                while fs::read_to_string(&hold).is_ok_and(|at| at == format!("{step:?}")) {
                    fs::write(&held, "").unwrap();
                    sleep(Duration::from_millis(5));
                }
            }))
        },
        ask_limit: Duration::from_secs(5),
        end_limit: Duration::from_secs(5),
    };
    // It is killed, or ends when the test that started it is gone.
    serve(config, io::stdin().as_fd()).unwrap();
}

/// The launcher of these folders. Dropping it kills it.
struct Launcher(Helper);

impl Launcher {
    fn start(data: &Path) -> Launcher {
        let _ = fs::create_dir(data.join("run"));
        let home = data.join("launcher");
        let _ = fs::create_dir(&home);
        let module = module_path!().split_once("::").unwrap().1;
        let test = format!("{module}::launcher_process");
        let launcher = {
            let _starting = starting();
            Launcher(Helper::start(&test, data, &home).unwrap())
        };
        let end = Instant::now() + LIMIT;
        while sys::connect(&socket(data)).is_err() {
            assert!(Instant::now() < end, "the launcher does not listen");
            sleep(Duration::from_millis(5));
        }
        launcher
    }
}

/// Reborn as on the player, with a launcher or not, and `playing` or not.
fn player(playing: bool) -> Reborn {
    let mut reborn = if playing {
        Reborn::playing()
    } else {
        Reborn::new()
    };
    let data = reborn.folder.0.clone();
    reborn.rt.apps.installer.set_launcher(socket(&data));
    reborn
}

fn state(reborn: &Reborn, name: &str) -> String {
    let file = reborn.folder.0.join("apps/state/clock").join(name);
    fs::read_to_string(file).unwrap_or_default()
}

fn data(reborn: &Reborn) -> PathBuf {
    reborn.folder.0.clone()
}

/// Reborn with a launcher, and a key for packages.
fn with_storage() -> (Reborn, Launcher, TestKey) {
    let reborn = player(false);
    let data = data(&reborn);
    let key = {
        let _starting = starting();
        TestKey::new().unwrap()
    };
    fs::copy(key.public(), data.join("app-key.pub")).unwrap();
    fs::create_dir_all(data.join("storage/Apps")).unwrap();
    let launcher = Launcher::start(&data);
    (reborn, launcher, key)
}

/// Clock in this version, which runs the test app.
fn clock(version: &str) -> Builder {
    let program = format!("#!/bin/sh\nexec '{}' good\n", testapp().display());
    Builder::new()
        .id("clock")
        .name("Clock")
        .version(version)
        .exec("bin/run")
        .file("bin/run", program.as_bytes())
}

/// Puts a package in storage.
fn put(reborn: &Reborn, key: &TestKey, package: &Builder) -> PathBuf {
    let path = data(reborn).join("storage/Apps/clock.run");
    let _starting = starting();
    package.write(key, &path).unwrap();
    path
}

fn request(reborn: &mut Reborn, request: AppsRequest) {
    let before = Instant::now();
    reborn.rt.effect(Effect::MogrixApps(request)).unwrap();
    assert!(before.elapsed() < LIMIT / 20, "it held up the main loop");
}

fn idle(reborn: &mut Reborn) {
    reborn.until("the installer", |r| r.rt.apps.installer.idle());
}

/// Installs the file, and gives what is said.
fn install(reborn: &mut Reborn, file: &Path) -> String {
    reborn.rt.ui.notice.clear();
    request(reborn, AppsRequest::Install(file.to_owned()));
    reborn.until("an outcome", |r| r.rt.apps.installer.installing().is_none());
    reborn.rt.ui.notice.clone()
}

fn removal(state: bool) -> AppsRequest {
    let id = "clock".to_owned();
    AppsRequest::Remove { id, state }
}

fn remove(reborn: &mut Reborn, state: bool) -> String {
    reborn.rt.ui.notice.clear();
    request(reborn, removal(state));
    reborn.until("an outcome", |r| r.rt.apps.installer.removing().is_none());
    reborn.rt.ui.notice.clone()
}

/// The versions of the listed apps.
fn listed(reborn: &Reborn) -> Vec<String> {
    let list = &reborn.rt.ui.apps.list;
    list.iter().map(|app| app.version.clone()).collect()
}

/// The launcher's work stops after this step, until `go_on`.
fn hold(reborn: &Reborn, step: Step) {
    let _ = fs::remove_file(data(reborn).join("held"));
    fs::write(data(reborn).join("hold"), format!("{step:?}")).unwrap();
}

fn until_held(reborn: &mut Reborn) {
    let held = data(reborn).join("held");
    reborn.until("the launcher at that step", |_| held.exists());
}

fn go_on(reborn: &Reborn) {
    fs::remove_file(data(reborn).join("hold")).unwrap();
}

fn logged(reborn: &Reborn, event: &str) -> Vec<String> {
    let events = reborn.rt.log.events(1000, None, None, None);
    let found = events.into_iter().filter(|e| e.event == event);
    found
        .map(|e| format!("{} {}", e.message, e.fields))
        .collect()
}

/// Clock names a key from now on.
fn wants_key(reborn: &Reborn) {
    let file = reborn.folder.0.join("apps/clock/1.0-00000000/app.json");
    let manifest = fs::read_to_string(&file).unwrap();
    let named = manifest.replacen('{', &format!(r#"{{"key_file":"{KEY}","#), 1);
    fs::write(file, named).unwrap();
    fs::create_dir_all(reborn.folder.0.join("storage")).unwrap();
}

fn put_key(reborn: &Reborn, contents: &str) {
    fs::write(reborn.folder.0.join("storage").join(KEY), contents).unwrap();
}

fn key_warnings(reborn: &Reborn) -> Vec<String> {
    let events = reborn.rt.log.events(1000, None, None, None);
    let keys = events.into_iter().filter(|event| event.event == "app_key");
    keys.map(|event| event.fields.to_string()).collect()
}

/// The app is over, and the player shows its Apps page.
fn until_left(reborn: &mut Reborn) {
    reborn.until_over();
    assert_eq!(reborn.rt.model.screen, Screen::Apps);
    assert_eq!(reborn.rt.ui.apps.running, None);
}

#[test]
fn an_app_starts_sounds_has_its_key_and_ends() {
    let mut reborn = player(true);
    let launcher = Launcher::start(&reborn.folder.0.clone());
    reborn.install(
        true,
        &format!("echo $PPID >\"$HOME/parent\"; cat \"$HOME/{KEY}\" >\"$HOME/seen\"\n{TONE}"),
    );
    wants_key(&reborn);
    put_key(&reborn, "sk-one");
    reborn.launch();
    assert_eq!(reborn.rt.model.screen, Screen::AppRunning);
    assert_eq!(reborn.rt.ui.notice, "Music paused for Clock");
    reborn.assert_paused("under the app");
    reborn.until_app_sounds();
    assert_eq!(reborn.speaker.open(), Some(Who::App));
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    assert_eq!(state(&reborn, "seen"), "sk-one");
    assert_eq!(state(&reborn, "parent"), format!("{}\n", launcher.0.pid()));
    reborn.select();
    reborn.until("the key", |r| r.told("KEY 1 1"));

    let close = Effect::MogrixApps(AppsRequest::Close);
    reborn.rt.effect(close).unwrap();
    until_left(&mut reborn);
    assert!(reborn.told("CLOSE"));
    assert_eq!(reborn.speaker.open(), None);
    assert!(key_warnings(&reborn).is_empty());

    // Again, with a key that is too long: the app has the one from before.
    put_key(&reborn, &"s".repeat(8193));
    reborn.launch();
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    assert_eq!(state(&reborn, "seen"), "sk-one");
    let warnings = key_warnings(&reborn);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("too long") && warnings[0].contains("clock"));
}

/// Clock has the screen, and a launcher that does only what it is told prepares it.
fn prepared() -> (Reborn, OwnedFd) {
    let mut reborn = player(false);
    let data = data(&reborn);
    fs::create_dir(data.join("run")).unwrap();
    let listener = sys::listen(&socket(&data), 0o600, None).unwrap();
    reborn.install(false, "exit 0");
    reborn.launch();
    let end = Instant::now() + LIMIT;
    let launcher = loop {
        if let Some(peer) = sys::accept(listener.as_fd()).unwrap() {
            break peer;
        }
        assert!(Instant::now() < end, "nobody asks");
        sleep(Duration::from_millis(5));
    };
    assert!(!reborn.rt.ui.apps.preparing);
    Answer::Preparing.send(launcher.as_fd()).unwrap();
    reborn.until("the word", |r| r.rt.ui.apps.preparing);
    assert_eq!(reborn.rt.model.screen, Screen::AppRunning);
    (reborn, launcher)
}

#[test]
fn an_app_that_the_launcher_prepares_is_said_to_be() {
    let (mut reborn, launcher) = prepared();
    let refused = Refused::new(Refusal::Failed, "no room");
    Answer::Refused(refused).send(launcher.as_fd()).unwrap();
    until_left(&mut reborn);
    assert!(!reborn.rt.ui.apps.preparing);
}

/// There is no app yet that could make something of the key.
#[test]
fn back_leaves_an_app_that_is_still_being_prepared() {
    let (mut reborn, launcher) = prepared();
    for input in [NormalizedInput::Press, NormalizedInput::Release] {
        let actions = reborn.rt.app_input(input(PhysicalControl::Back));
        assert_eq!(actions, Some(Vec::new()));
    }
    let pressed = Instant::now();
    until_left(&mut reborn);
    assert!(pressed.elapsed() < Duration::from_secs(1), "it waits");
    assert_eq!(reborn.rt.ui.notice, "");
    // The launcher finds that out as it goes on, and starts nothing.
    assert!(Answer::Preparing.send(launcher.as_fd()).is_err());
}

#[test]
fn the_launcher_hands_an_app_its_socket_for_the_card() {
    let mut reborn = player(false);
    let _launcher = Launcher::start(&data(&reborn));
    reborn.install(false, "exec \"$APP\" reads");
    super::files_tests::wants_card(&reborn);
    super::files_tests::put_card(&mut reborn, "uuid:one");
    reborn.launch();
    reborn.until("the files", |r| state(r, "card").contains("\nheld 1\n"));
    assert!(state(&reborn, "card").contains("\nfile take 5 sound\n"));
}

/// With both, the card's socket comes after the sound.
#[test]
fn the_launcher_starts_an_app_with_sound_that_reads_the_card() {
    let mut reborn = player(true);
    let _launcher = Launcher::start(&data(&reborn));
    let numbers = "echo \"$MOGRIX_SOUND_FD $MOGRIX_FILES_FD\" >\"$HOME/numbers\"";
    reborn.install(true, &format!("{numbers}\nyes >&5 &\nexec \"$APP\" reads"));
    super::files_tests::wants_card(&reborn);
    super::files_tests::put_card(&mut reborn, "uuid:one");
    reborn.launch();
    reborn.until_app_sounds();
    reborn.until("the files", |r| state(r, "card").contains("\nheld 1\n"));
    assert_eq!(state(&reborn, "numbers"), "5 6\n");
    assert!(reborn.rt.apps.app_open());
}

#[test]
fn the_launcher_hands_an_app_its_document() {
    let mut reborn = player(true);
    let _launcher = Launcher::start(&data(&reborn));
    let read = "cat /dev/fd/$MOGRIX_DOCUMENT_FD >\"$HOME/document\"";
    reborn.install(true, &format!("{read}\n{SILENT}"));
    let file = data(&reborn).join("apps/clock/1.0-00000000/app.json");
    let manifest = fs::read_to_string(&file).unwrap();
    let opens = r#"{"opens":{"folder":"Books","types":["epub"]},"#;
    fs::write(file, manifest.replacen('{', opens, 1)).unwrap();
    let books = data(&reborn).join("storage/Books");
    fs::create_dir_all(&books).unwrap();
    fs::write(books.join("Dune.epub"), "Arrakis").unwrap();

    reborn.launch();
    assert!(!reborn.rt.apps.app_open(), "started without a document");
    let label = |r: &Reborn| Some(r.rt.ui.rows(&r.rt.model, &[]).first()?.label.clone());
    reborn.until("the list", |r| label(r).as_deref() == Some("Dune"));
    let rt = &mut reborn.rt;
    let effect = rt.ui.model_action(&mut rt.model, Action::Select);
    rt.effect(effect).unwrap();
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    assert_eq!(state(&reborn, "document"), "Arrakis");
    let open = super::app_journey_tests::open_paths();
    assert!(
        !open.iter().any(|path| path.starts_with(&books)),
        "kept open"
    );
}

#[test]
fn without_a_launcher_no_app_starts_and_the_music_plays_on() {
    let mut reborn = player(true);
    reborn.install(true, TONE);
    reborn.launch();
    assert_eq!(reborn.rt.ui.notice, NO_START);
    assert!(!reborn.rt.apps.app_open());
    assert_eq!(reborn.rt.model.screen, Screen::Apps);
    assert_eq!(reborn.rt.model.playback, PlaybackState::Playing);
    assert!(!reborn.folder.0.join("apps/state").exists());

    // One that was killed has left its socket. Only asking it shows that.
    drop(Launcher::start(&reborn.folder.0.clone()));
    assert!(socket(&reborn.folder.0).exists());
    reborn.launch();
    assert_eq!(reborn.rt.ui.notice, NO_START);
    assert!(!reborn.rt.apps.app_open());
    assert_eq!(reborn.rt.model.screen, Screen::Apps);
    assert!(!reborn.folder.0.join("apps/state").exists());
    reborn.until_music();
}

#[test]
fn a_launcher_that_dies_takes_the_app_and_the_next_one_starts_it_again() {
    let mut reborn = player(false);
    let data = reborn.folder.0.clone();
    let launcher = Launcher::start(&data);
    reborn.started(true, SILENT);
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    drop(launcher);
    until_left(&mut reborn);
    assert_eq!(reborn.rt.ui.notice, "Clock stopped unexpectedly");
    reborn.launch();
    assert_eq!(reborn.rt.ui.notice, NO_START);

    let _launcher = Launcher::start(&data);
    reborn.launch();
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    assert_eq!(reborn.rt.model.screen, Screen::AppRunning);
}

#[test]
fn an_app_that_the_launcher_cannot_start_is_told_of() {
    let mut reborn = player(true);
    let data = reborn.folder.0.clone();
    let _launcher = Launcher::start(&data);
    reborn.install(true, TONE);
    // The player finds the app, and the launcher then fails.
    fs::write(data.join("apps/state"), "in the way").unwrap();
    reborn.launch();
    until_left(&mut reborn);
    assert_eq!(reborn.rt.ui.notice, "Clock did not start");
    // The music was only paused for it.
    reborn.until_music();
}

#[test]
fn an_app_is_installed_updated_and_removed() {
    let (mut reborn, _launcher, key) = with_storage();
    let file = put(&reborn, &key, &clock("1"));
    assert_eq!(install(&mut reborn, &file), "Clock installed");
    reborn.until("the list", |r| listed(r) == ["1"]);
    // The launcher made the app's folder: Reborn makes none.
    reborn.launch();
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    let file = put(&reborn, &key, &clock("2"));
    assert_eq!(install(&mut reborn, &file), "Close the app first");
    assert_eq!(remove(&mut reborn, true), "Close the app first");
    request(&mut reborn, AppsRequest::Close);
    until_left(&mut reborn);

    assert_eq!(install(&mut reborn, &file), "Clock installed");
    reborn.until("the list", |r| listed(r) == ["2"]);
    let state = data(&reborn).join("apps/state/clock");
    assert_eq!(remove(&mut reborn, false), "Clock removed");
    reborn.until("the list", |r| listed(r).is_empty());
    assert!(state.exists());
    assert_eq!(remove(&mut reborn, false), "Couldn't remove the app");
    assert_eq!(remove(&mut reborn, true), "clock removed");
    assert!(!state.exists());
}

#[test]
fn a_file_that_cannot_be_installed_has_todays_message() {
    let (mut reborn, _launcher, key) = with_storage();
    let good = put(&reborn, &key, &clock("1"));
    let bytes = fs::read(&good).unwrap();
    let mut changed = bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    for (contents, said) in [
        (&bytes[..100], DAMAGED),
        (&bytes[..bytes.len() - 1], DAMAGED),
        // Only the launcher reads so far.
        (&changed[..], DAMAGED),
    ] {
        fs::write(&good, contents).unwrap();
        assert_eq!(install(&mut reborn, &good), said);
    }
    let other = {
        let _starting = starting();
        TestKey::new().unwrap()
    };
    let file = put(&reborn, &other, &clock("1"));
    assert_eq!(install(&mut reborn, &file), NOT_SIGNED);
    let file = put(&reborn, &key, &clock("1").exec("bin/none"));
    assert_eq!(install(&mut reborn, &file), NOT_INSTALLED);
    let file = put(&reborn, &key, &clock("1"));
    fs::write(data(&reborn).join("free"), "1000").unwrap();
    assert_eq!(install(&mut reborn, &file), NO_SPACE);
    // The log has the numbers.
    let logged = logged(&reborn, "app_not_installed");
    assert!(logged.last().unwrap().contains("free: 1000"), "{logged:?}");
    fs::remove_file(data(&reborn).join("free")).unwrap();
    assert_eq!(install(&mut reborn, &file), "Clock installed");
}

#[test]
fn reborn_goes_on_while_the_launcher_works() {
    let (mut reborn, _launcher, key) = with_storage();
    let file = put(&reborn, &key, &clock("1"));
    assert_eq!(install(&mut reborn, &file), "Clock installed");
    let file = put(&reborn, &key, &clock("2"));
    for (step, job, said) in [
        (
            Step::Unpacked,
            AppsRequest::Install(file.clone()),
            "Clock is being updated",
        ),
        (Step::Locked, removal(false), "Clock is being removed"),
    ] {
        hold(&reborn, step);
        request(&mut reborn, job);
        until_held(&mut reborn);
        reborn.launch();
        assert_eq!(reborn.rt.ui.notice, said);
        assert_eq!(reborn.rt.model.screen, Screen::Apps);
        assert!(!reborn.rt.apps.installer.idle());
        go_on(&reborn);
        idle(&mut reborn);
    }
    reborn.until("the list", |r| listed(r).is_empty());
}

#[test]
fn without_a_launcher_nothing_is_installed_or_removed() {
    let (mut reborn, launcher, key) = with_storage();
    let file = put(&reborn, &key, &clock("1"));
    assert_eq!(install(&mut reborn, &file), "Clock installed");
    let newer = put(&reborn, &key, &clock("2"));
    // It dies while it works.
    hold(&reborn, Step::Unpacked);
    request(&mut reborn, AppsRequest::Install(newer.clone()));
    until_held(&mut reborn);
    drop(launcher);
    reborn.until("an outcome", |r| r.rt.apps.installer.installing().is_none());
    assert_eq!(reborn.rt.ui.notice, NOT_INSTALLED);
    // Its socket is there, and then not even that.
    for _ in 0..2 {
        assert_eq!(install(&mut reborn, &newer), NOT_INSTALLED);
        assert_eq!(remove(&mut reborn, true), "Couldn't remove the app");
        let _ = fs::remove_file(socket(&data(&reborn)));
    }
    assert_eq!(listed(&reborn), ["1"]);

    go_on(&reborn);
    let _launcher = Launcher::start(&data(&reborn));
    assert_eq!(install(&mut reborn, &newer), "Clock installed");
    reborn.until("the list", |r| listed(r) == ["2"]);
}

/// Ends Reborn's part in apps, and starts it again as the next Reborn does.
fn restart(reborn: &mut Reborn) {
    let apps = &mut reborn.rt.apps;
    let before = Instant::now();
    apps.shut_down(true, before).wait(&reborn.rt.log);
    assert!(before.elapsed() < LIMIT / 20, "it was waited for");
    let mut apps = AppManager::for_reborn(&reborn.folder.0, true);
    apps.installer.set_launcher(socket(&reborn.folder.0));
    reborn.rt.apps = apps;
}

#[test]
fn the_next_reborn_logs_what_became_of_the_last_job() {
    let (mut reborn, _launcher, key) = with_storage();
    let file = put(&reborn, &key, &clock("1"));
    let install = AppsRequest::Install(file);
    for (step, job, event, listing) in [
        // Up to here nothing was changed, so it is given up.
        (
            Step::Unpacked,
            install.clone(),
            "app_install_cut_off",
            [].as_slice(),
        ),
        (Step::Switched, install, "app_installed", ["1"].as_slice()),
        (
            Step::Locked,
            removal(false),
            "app_remove_cut_off",
            ["1"].as_slice(),
        ),
        (Step::Unlisted, removal(false), "app_removed", &[]),
    ] {
        idle(&mut reborn);
        let before = logged(&reborn, event).len();
        hold(&reborn, step);
        request(&mut reborn, job);
        until_held(&mut reborn);
        restart(&mut reborn);
        // The next Reborn asks at once, and is told to ask again. By then the
        // launcher has seen the last one go.
        request(&mut reborn, AppsRequest::Refresh);
        reborn.pass();
        idle(&mut reborn);
        go_on(&reborn);
        let ended = |r: &Reborn| {
            let lines = logged(r, event);
            let told = |line: &&String| line.contains("after Reborn had ended");
            lines.iter().skip(before).filter(told).count()
        };
        let end = Instant::now() + LIMIT;
        while ended(&reborn) == 0 {
            assert!(Instant::now() < end, "it is never told: {step:?}");
            // As a visit to the Apps page does.
            request(&mut reborn, AppsRequest::Refresh);
            reborn.pass();
            idle(&mut reborn);
        }
        idle(&mut reborn);
        reborn.until("the list", |r| listed(r) == listing);
        // Once, and not again by the one after.
        restart(&mut reborn);
        reborn.a_while();
        idle(&mut reborn);
        assert_eq!(ended(&reborn), 1, "{step:?}");
    }
}

#[test]
fn reborn_starts_apps_itself_only_as_root_and_without_a_launcher() {
    let folder = Folder::new();
    let there = folder.0.join("there");
    fs::write(&there, "").unwrap();
    let missing = folder.0.join("missing");
    for root in [false, true] {
        // Tests and a headless run.
        assert_eq!(way(None, root), Some(Way::Direct));
        assert_eq!(way(Some(&there), root), Some(Way::Launcher(&there)));
    }
    assert_eq!(way(Some(&missing), true), Some(Way::Direct));
    assert_eq!(way(Some(&missing), false), None);

    let player = AppManager::for_reborn(&folder.0, false);
    let socket = Path::new(mogrix_apphost::wire::SOCKET);
    assert_eq!(player.installer.launcher(), Some(socket));
    let headless = AppManager::for_reborn(&folder.0, true);
    assert_eq!(headless.installer.launcher(), None);
}

#[test]
fn every_refusal_of_a_start_has_one_message() {
    let did_not_start = "Clock did not start";
    let closing = "Another app is still closing";
    let space = Refusal::NoSpace { needed: 2, free: 1 };
    for (reason, said) in [
        (Refusal::NotThePlayer, NO_START),
        (Refusal::Silent, NO_START),
        (Refusal::Version, NO_START),
        (Refusal::BadRequest, did_not_start),
        (Refusal::BadFiles, did_not_start),
        (Refusal::SecondMessage, "Clock stopped unexpectedly"),
        (Refusal::Busy, closing),
        (Refusal::NoSuchApp, "That app is not installed"),
        (Refusal::NotInManifest, did_not_start),
        (Refusal::Leftovers, closing),
        (Refusal::Updating, "Clock is being updated"),
        (Refusal::AppRunning, did_not_start),
        (Refusal::Underway, did_not_start),
        (Refusal::NoKey, did_not_start),
        (Refusal::NotSigned, did_not_start),
        (Refusal::Damaged, did_not_start),
        (Refusal::BadPackage, did_not_start),
        (space, did_not_start),
        (Refusal::DiskFull, did_not_start),
        (Refusal::Stopped, did_not_start),
        (Refusal::Failed, did_not_start),
    ] {
        let message = message("Clock", Reason::Refused(reason));
        assert_eq!(message.as_deref(), Some(said), "{reason:?}");
    }
    for (reason, said) in [
        (Reason::NoLauncher, NO_START),
        (Reason::LauncherGone, "Clock stopped unexpectedly"),
    ] {
        assert_eq!(message("Clock", reason).as_deref(), Some(said));
    }
}

#[test]
fn every_refusal_of_an_install_or_a_removal_has_one_message() {
    let running = "Close the app first";
    let space = Refusal::NoSpace { needed: 2, free: 1 };
    for (reason, said) in [
        (Refusal::NoKey, NOT_SIGNED),
        (Refusal::NotSigned, NOT_SIGNED),
        (Refusal::Damaged, DAMAGED),
        (space, NO_SPACE),
        (Refusal::DiskFull, NO_SPACE),
        (Refusal::AppRunning, running),
        (Refusal::BadPackage, NOT_INSTALLED),
        (Refusal::Underway, NOT_INSTALLED),
        (Refusal::Stopped, NOT_INSTALLED),
        (Refusal::Failed, NOT_INSTALLED),
        (Refusal::NotThePlayer, NOT_INSTALLED),
        (Refusal::Silent, NOT_INSTALLED),
        (Refusal::Version, NOT_INSTALLED),
        (Refusal::BadRequest, NOT_INSTALLED),
        (Refusal::BadFiles, NOT_INSTALLED),
        (Refusal::SecondMessage, NOT_INSTALLED),
        (Refusal::Busy, NOT_INSTALLED),
        (Refusal::NoSuchApp, NOT_INSTALLED),
        (Refusal::NotInManifest, NOT_INSTALLED),
        (Refusal::Leftovers, NOT_INSTALLED),
        (Refusal::Updating, NOT_INSTALLED),
    ] {
        let failure = Failure::Refused(Refused::new(reason, "why"));
        assert_eq!(failure.message(), said, "{reason:?}");
        let removing = match reason {
            Refusal::AppRunning => running,
            _ => "Couldn't remove the app",
        };
        assert_eq!(failure.remove_message(), removing, "{reason:?}");
    }
    let nobody = Failure::NoLauncher("it is not there".into());
    assert_eq!(nobody.message(), NOT_INSTALLED);
}
