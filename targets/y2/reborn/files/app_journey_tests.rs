//! The whole journey of an app, from a signed `.run` file in storage to its
//! removal. Reborn is its own manager for a headless run, and is driven by
//! button events through what its main loop calls. Build `mogrix-testapp`
//! first: `cargo build -p mogrix-apphost --bins`.
//!
//! Each test runs itself again in a process of its own: what is counted belongs
//! to the whole process, and no other test writes programs or starts them there.
use super::tests::{starting, testapp, Folder};
use super::{AppManager, Paint};
use mogrix_apphost::spawn::{spawn, SpawnSpec};
use mogrix_apphost::testkit::{Builder, TestKey};
use reborn_core::{AppModel, Effect, Modal, NormalizedInput, PhysicalControl, Screen};
use reborn_graphics::Tex;
use reborn_observability::Observer;
use reborn_platform::input::{ActionRouter, InputEvent};
use reborn_ui::{Item, Ui};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};

use NormalizedInput::{LongPress, Press, Release, WheelClockwise, WheelCounterClockwise};
use PhysicalControl::{Back, Select};

const LIMIT: Duration = Duration::from_secs(10);
/// Longer than Select does nothing after the row in focus has changed.
const LOOK: Duration = Duration::from_millis(700);
/// The only row of an app's menu.
const REMOVE: usize = 0;
/// The second answer of a question.
const YES: usize = 1;
/// The two answers about saved data.
const KEEP: usize = 0;
const DELETE: usize = 1;

/// Runs `test`, of this name, in a process of its own. Its environment is that
/// of an app, and its temporary folder starts empty.
fn alone(name: &str, test: fn()) {
    if std::env::var_os("MOGRIX_APP_DIR").is_some() {
        return test();
    }
    let folder = Folder::new();
    let temporary = folder.0.join("tmp");
    fs::create_dir(&temporary).unwrap();
    let libraries = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let script = "export TMPDIR=\"$1\" LD_LIBRARY_PATH=\"$2\"; shift 2; exec \"$0\" \"$@\"";
    let module = module_path!().split_once("::").unwrap().1;
    let spec = SpawnSpec {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            script.into(),
            std::env::current_exe().unwrap().into(),
            temporary.into(),
            libraries,
            "--exact".into(),
            format!("{module}::{name}").into(),
            "--nocapture".into(),
        ],
        app_dir: folder.0.clone(),
        state_dir: folder.0.clone(),
        log: folder.0.join("log"),
        user: None,
        max_processes: None,
        sound: false,
        reads: false,
        near: false,
        network: false,
        document: None,
    };
    let mut child = {
        let _starting = starting();
        spawn(spec).unwrap()
    };
    let end = Instant::now() + 9 * LIMIT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < end, "timed out waiting for the child");
        sleep(Duration::from_millis(5));
    };
    let log = fs::read_to_string(folder.0.join("log")).unwrap();
    assert!(status.success() && log.contains("1 passed"), "{log}");
}

/// Reborn, as far as buttons, apps and the screen are concerned.
struct Reborn {
    // First, so that an app is killed before its folder is removed.
    apps: AppManager,
    ui: Ui,
    model: AppModel,
    router: ActionRouter,
    log: Observer,
    last_activity: Instant,
    /// How many pictures the renderer was given, and the newest.
    uploads: usize,
    picture: Vec<u8>,
    key: TestKey,
    data: Folder,
}

impl Reborn {
    /// On Home, with no app and no file yet.
    fn start() -> Reborn {
        let data = Folder::new();
        let key = TestKey::new().unwrap();
        fs::copy(key.public(), data.0.join("app-key.pub")).unwrap();
        fs::create_dir_all(data.0.join("storage/Apps")).unwrap();
        let model = AppModel {
            screen: Screen::Home,
            ..AppModel::default()
        };
        let mut reborn = Reborn {
            apps: AppManager::for_reborn(&data.0, true),
            ui: Ui::default(),
            model,
            router: ActionRouter::default(),
            log: Observer::new(&data.0.join("log")).unwrap(),
            last_activity: Instant::now(),
            uploads: 0,
            picture: Vec::new(),
            key,
            data,
        };
        reborn.pass();
        reborn
    }

    /// Puts a signed `.run` file of this version of Clock in storage. Its
    /// program notes the version it is, then runs the test app.
    fn put_clock(&self, version: &str) -> String {
        let program = format!(
            "#!/bin/sh\ncat \"$MOGRIX_APP_DIR/share/version\" >\"$HOME/ran\"\nexec '{}' good\n",
            testapp().display()
        );
        let name = format!("storage/Apps/clock-{version}.run");
        let path = self.data.0.join(name);
        Builder::new()
            .id("clock")
            .name("Clock")
            .version(version)
            .exec("bin/run")
            .file("bin/run", program.as_bytes())
            .file("share/version", version.as_bytes())
            .write(&self.key, &path)
            .unwrap();
        format!("run:{path:?}")
    }

    /// The manager's part of a pass of the main loop.
    fn pass(&mut self) {
        let (uploads, newest) = (&mut self.uploads, &mut self.picture);
        let mut paint = |picture: Option<&[u8]>| {
            if let Some(rgba) = picture {
                *uploads += 1;
                *newest = rgba.to_vec();
            }
            Ok(())
        };
        let paint: Paint = &mut paint;
        let (ui, m) = (&mut self.ui, &mut self.model);
        self.apps
            .pass(ui, m, Instant::now(), Some(paint), &self.log);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Reborn) -> bool) {
        let end = Instant::now() + LIMIT;
        self.pass();
        while !done(self) {
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}: {:?}, {:?}, said {:?}, app {:?}",
                self.model.screen,
                self.rows(),
                self.ui.notice,
                self.state("messages"),
            );
            sleep(Duration::from_millis(2));
            self.pass();
        }
    }

    /// One button event, as the main loop handles it, and the pass after it.
    fn input(&mut self, input: NormalizedInput) {
        self.router.set_context(self.ui.button_context(&self.model));
        let lit = !self.model.screen_off;
        let ours = self.apps.button(
            &self.ui,
            &self.model,
            input,
            Instant::now(),
            &mut self.last_activity,
            &mut || {},
        );
        let event = InputEvent {
            device: "test".into(),
            kernel_mono_us: None,
            input,
        };
        let actions = ours.unwrap_or_else(|| self.router.route(&event, lit));
        for action in actions {
            match self.ui.model_action(&mut self.model, action) {
                Effect::None => {}
                Effect::MogrixApps(request) => {
                    let (ui, m) = (&mut self.ui, &mut self.model);
                    self.apps.request(ui, m, request, Instant::now(), &self.log);
                }
                other => panic!("{input:?} asked Reborn for {other:?}"),
            }
        }
        self.pass();
    }

    fn click(&mut self, control: PhysicalControl) {
        self.input(Press(control));
        self.input(Release(control));
    }

    fn hold(&mut self, control: PhysicalControl) {
        self.input(Press(control));
        self.input(LongPress(control));
        self.input(Release(control));
    }

    fn rows(&self) -> Vec<Item> {
        self.ui.rows(&self.model, &[])
    }

    /// The screen's row of this key, and what stands beside its name.
    fn row(&self, key: &str) -> Option<String> {
        let row = self.rows().into_iter().find(|row| row.key == key);
        row.map(|row| row.secondary)
    }

    /// Whether a menu or question is open.
    fn asking(&self) -> bool {
        self.model.navigation.modal == Some(Modal::ContextMenu)
    }

    /// Turns the wheel to this row of the screen and presses Select.
    fn open(&mut self, key: &str) {
        let rows = self.rows();
        let at = rows.iter().position(|row| row.key == key);
        let at = at.unwrap_or_else(|| panic!("no row {key}: {rows:?}"));
        for _ in 0..rows.len() {
            if self.model.navigation.focus < at {
                self.input(WheelClockwise(1));
            } else if self.model.navigation.focus > at {
                self.input(WheelCounterClockwise(1));
            }
        }
        assert_eq!(self.model.navigation.focus, at, "the wheel reaches {key}");
        self.click(Select);
    }

    /// Turns the wheel to this answer of the open menu or question and presses
    /// Select. In a question, No is the first and in focus, and Yes is the
    /// second.
    fn choose(&mut self, answer: usize) {
        assert!(self.asking(), "there is something to answer");
        assert_eq!(self.model.navigation.modal_focus, 0);
        for _ in 0..answer {
            self.input(WheelClockwise(1));
        }
        assert_eq!(self.model.navigation.modal_focus, answer);
        self.click(Select);
    }

    /// Where Clock is installed, and what it saved.
    fn installed(&self) -> PathBuf {
        self.data.0.join("apps/clock")
    }

    fn saved(&self) -> PathBuf {
        self.data.0.join("apps/state/clock")
    }

    /// A file that Clock has written, or nothing.
    fn state(&self, name: &str) -> String {
        fs::read_to_string(self.saved().join(name)).unwrap_or_default()
    }

    fn version(&self) -> String {
        let file = self.installed().join("current/share/version");
        fs::read_to_string(file).unwrap_or_default()
    }

    /// Answers the question about this file with Yes, and waits until the app
    /// of this version is listed.
    fn install(&mut self, file: &str, version: &str) {
        self.ui.notice.clear();
        self.open(file);
        assert!(self.asking(), "it asks first");
        self.choose(YES);
        self.until("the install", |r| {
            r.ui.notice == "Clock installed" && r.row("app:clock").as_deref() == Some(version)
        });
        assert_eq!(self.version(), version);
        assert_eq!(self.row(file), None, "the file is no longer offered");
        sleep(LOOK);
    }

    /// Starts Clock from the list and waits for its picture to be on the screen.
    fn launch(&mut self) {
        let before = self.uploads;
        self.open("app:clock");
        assert_eq!(self.model.screen, Screen::AppRunning);
        self.until("a picture", |r| r.uploads > before);
        let quads = self.ui.draw(&self.model, &[], false);
        assert!(
            quads.iter().any(|quad| quad.tex == Tex::Video),
            "the picture is drawn"
        );
    }

    /// Holds Back, and waits until the app is over and the list is back.
    fn leave(&mut self) {
        self.hold(Back);
        self.until("the end", |r| !r.apps.app_open());
        assert_eq!(self.model.screen, Screen::Apps);
    }

    /// Removes Clock through its menu and both questions.
    fn remove(&mut self, saved_data: usize) {
        self.ui.notice.clear();
        self.open_menu("app:clock");
        self.choose(REMOVE);
        self.choose(YES);
        self.choose(saved_data);
        self.until("the removal", |r| {
            r.ui.notice == "Clock removed" && r.row("app:clock").is_none()
        });
        assert!(!self.installed().exists());
        sleep(LOOK);
    }

    /// Turns the wheel to this row and holds Select.
    fn open_menu(&mut self, key: &str) {
        let at = self.rows().iter().position(|row| row.key == key).unwrap();
        while self.model.navigation.focus > at {
            self.input(WheelCounterClockwise(1));
        }
        while self.model.navigation.focus < at {
            self.input(WheelClockwise(1));
        }
        self.hold(Select);
    }

    /// Back to Home and into Apps again, where storage is read once more.
    fn visit_apps_again(&mut self) {
        self.click(Back);
        assert_eq!(self.model.screen, Screen::Home);
        self.open("apps");
        assert_eq!(self.model.screen, Screen::Apps);
    }
}

fn journey() {
    let mut reborn = Reborn::start();
    assert_eq!(reborn.row("apps"), None, "nothing to show yet");

    // A file appears in the Apps folder. Home is read again on coming back.
    let first = reborn.put_clock("1");
    reborn.open("settings");
    reborn.click(Back);
    reborn.until("Apps on Home", |r| r.row("apps").is_some());
    reborn.open("apps");
    assert_eq!(reborn.model.screen, Screen::Apps);

    // It is offered, asked about and installed.
    reborn.until("the offer", |r| r.row(&first).as_deref() == Some("Install"));
    reborn.install(&first, "1");

    // It is started from the list and shows a picture.
    reborn.launch();
    assert_eq!(reborn.state("ran"), "1");

    // It gets the buttons.
    let still = reborn.picture.clone();
    reborn.input(WheelClockwise(1));
    reborn.until("a new picture", |r| r.picture != still);
    reborn.click(Select);
    reborn.click(Back);
    reborn.until("the keys", |r| r.state("messages").contains("KEY 2 0"));
    let messages = reborn.state("messages");
    let told: Vec<&str> = messages
        .lines()
        .filter(|l| l.starts_with("WHEEL") || l.starts_with("KEY"))
        .collect();
    assert_eq!(
        told,
        ["WHEEL 1", "KEY 1 1", "KEY 1 0", "KEY 2 1", "KEY 2 0"]
    );
    assert!(reborn.apps.app_open(), "a short Back is the app's");

    // It is left with Back, and saves.
    reborn.leave();
    assert_eq!(reborn.state("counter"), "1");

    // A newer version is offered and installed.
    let second = reborn.put_clock("2");
    reborn.visit_apps_again();
    reborn.until("the update", |r| {
        r.row(&second).as_deref() == Some("Update")
    });
    sleep(LOOK);
    reborn.install(&second, "2");
    assert_eq!(reborn.row(&first), None, "an older file is no update");

    // What it saved is there for the new version.
    assert_eq!(reborn.state("counter"), "1");
    reborn.launch();
    assert_eq!(reborn.state("ran"), "2");
    reborn.leave();
    assert_eq!(reborn.state("counter"), "2");

    // Removed, but not what it saved, which the next install finds.
    reborn.remove(KEEP);
    assert_eq!(reborn.state("counter"), "2");
    reborn.until("the offer", |r| r.row(&second).is_some());
    reborn.install(&second, "2");
    reborn.launch();
    reborn.leave();
    assert_eq!(reborn.state("counter"), "3");

    // Removed with what it saved.
    reborn.remove(DELETE);
    assert!(!reborn.saved().exists());
}

/// The files that this process has open.
pub(super) fn open_paths() -> Vec<PathBuf> {
    let open = fs::read_dir("/proc/self/fd").unwrap().flatten();
    // One that is closed meanwhile has no path any more.
    open.filter_map(|fd| fs::read_link(fd.path()).ok())
        .collect()
}

/// What this process holds, and what is in its temporary folder.
#[derive(Debug, PartialEq)]
struct Held {
    open_files: usize,
    threads: usize,
    child_processes: usize,
    temporary: BTreeSet<PathBuf>,
}

impl Held {
    fn now() -> Held {
        let count = |folder: &str| fs::read_dir(folder).unwrap().count();
        let me = std::process::id().to_string();
        // Also one that has ended and was not collected.
        let child_processes = fs::read_dir("/proc/")
            .unwrap()
            .filter_map(|entry| fs::read_to_string(entry.ok()?.path().join("stat")).ok())
            .filter(|stat| {
                let after = stat.rsplit_once(") ").map(|(_, after)| after);
                after.and_then(|after| after.split(' ').nth(1)) == Some(&me)
            })
            .count();
        let mut temporary = BTreeSet::new();
        below(&std::env::temp_dir(), &mut temporary);
        Held {
            open_files: count("/proc/self/fd"),
            threads: count("/proc/self/task"),
            child_processes,
            temporary,
        }
    }
}

fn below(folder: &Path, found: &mut BTreeSet<PathBuf>) {
    // One that goes while it is read is not there.
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            below(&entry.path(), found);
        }
        found.insert(entry.path());
    }
}

impl Reborn {
    /// What is held once the installer has nothing to do and `good` accepts it,
    /// or else at the time limit.
    fn at_rest(&mut self, good: impl Fn(&Held) -> bool) -> Held {
        let end = Instant::now() + LIMIT / 2;
        loop {
            self.until("the installer", |r| r.apps.installer.idle());
            let held = Held::now();
            if good(&held) || Instant::now() >= end {
                return held;
            }
            sleep(Duration::from_millis(2));
        }
    }
}

fn hundred_launches() {
    let mut reborn = Reborn::start();
    // It stays in storage, so that each look there checks its signature.
    let file = reborn.put_clock("1");
    reborn.open("settings");
    reborn.click(Back);
    reborn.until("Apps on Home", |r| r.row("apps").is_some());
    reborn.open("apps");
    reborn.install(&file, "1");
    // The first run makes the files that stay.
    reborn.launch();
    reborn.leave();
    let before = reborn.at_rest(|held| held.child_processes == 0);
    assert_eq!(before.child_processes, 0);

    for launch in 1..=100 {
        reborn.launch();
        reborn.leave();
        let after = reborn.at_rest(|held| *held == before);
        assert_eq!(after, before, "after launch {launch}");
    }
    assert_eq!(reborn.state("counter"), "101", "every one ran");
}

#[test]
fn install_launch_leave_update_remove() {
    alone("install_launch_leave_update_remove", journey);
}

#[test]
fn hundred_launches_leak_nothing() {
    alone("hundred_launches_leak_nothing", hundred_launches);
}
