//! Apps that `mogrix-appd` starts, with Reborn as the user it is and without
//! root. The launcher is the real one, in a process of its own, with folders of
//! the test and no user to change to. Build `mogrix-testapp` first:
//! `cargo build -p mogrix-apphost --bins`.
use super::sound_life_tests::{Reborn, Who, LIMIT, SILENT, TONE};
use super::tests::{starting, Folder};
use super::{message, way, AppManager, Reason, Way};
use mogrix_apphost::appd::{serve, Config};
use mogrix_apphost::fsys;
use mogrix_apphost::spawn::{spawn, App, SpawnSpec};
use mogrix_apphost::sys;
use mogrix_apphost::wire::Reason as Refusal;
use reborn_core::{AppsRequest, Effect, PlaybackState, Screen};
use std::{
    fs, io,
    os::fd::AsFd,
    path::{Path, PathBuf},
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

const NO_START: &str = "Apps can't start right now";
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
        app_user: None,
        max_processes: None,
        key: data.join("app-key.pub"),
        package_limit: 10 << 20,
        free_space: Arc::new(|_| Ok(1 << 40)),
        watch: None,
        ask_limit: Duration::from_secs(5),
        end_limit: Duration::from_secs(5),
    };
    // It is killed.
    let (never, _open) = io::pipe().unwrap();
    serve(config, never.as_fd()).unwrap();
}

/// The launcher of these folders. Dropping it kills it.
struct Launcher(App);

impl Launcher {
    fn start(data: &Path) -> Launcher {
        let _ = fs::create_dir(data.join("run"));
        let home = data.join("launcher");
        let _ = fs::create_dir(&home);
        let libraries = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
        let script = "export LD_LIBRARY_PATH=\"$1\"; exec \"$0\" --exact \"$2\" --nocapture";
        let module = module_path!().split_once("::").unwrap().1;
        let app = {
            let _starting = starting();
            spawn(SpawnSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    script.into(),
                    std::env::current_exe().unwrap().into(),
                    libraries,
                    format!("{module}::launcher_process").into(),
                ],
                app_dir: data.to_owned(),
                log: home.join("log"),
                state_dir: home,
                user: None,
                max_processes: None,
                sound: false,
            })
            .unwrap()
        };
        let end = Instant::now() + LIMIT;
        while sys::connect(&socket(data)).is_err() {
            assert!(Instant::now() < end, "the launcher does not listen");
            sleep(Duration::from_millis(5));
        }
        Launcher(app)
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
    reborn.rt.apps.launcher = Some(socket(&data));
    reborn
}

fn state(reborn: &Reborn, name: &str) -> String {
    let file = reborn.folder.0.join("apps/state/clock").join(name);
    fs::read_to_string(file).unwrap_or_default()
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

    let close = Effect::Apps(AppsRequest::Close);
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
    assert_eq!(player.launcher.as_deref(), Some(socket));
    assert_eq!(AppManager::for_reborn(&folder.0, true).launcher, None);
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
