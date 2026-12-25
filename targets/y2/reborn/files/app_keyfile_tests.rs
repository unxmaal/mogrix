//! The key file that an app names is in its home when it starts. Build
//! `mogrix-testapp` first: `cargo build -p mogrix-apphost --bins`.
//!
//! Reborn is its own manager for a headless run, whose storage is
//! `data/storage`. The apps come from signed `.run` files made by `testkit`.
use super::tests::{starting, testapp, Folder};
use super::AppManager;
use mogrix_apphost::catalog;
use mogrix_apphost::testkit::{Builder, TestKey};
use reborn_core::{AppModel, AppsRequest, Screen};
use reborn_observability::Observer;
use reborn_ui::Ui;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    thread::sleep,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(10);
/// The key file that the apps here name.
const NAME: &str = "openai-key";
/// A key that no log and no notice may show. It has none of the words for which
/// Reborn's log would hide a text by itself.
const KEY: &str = "sk-proj-7Qm2vXc9";

struct Reborn {
    // First, so that the app is killed before its folder is removed.
    apps: AppManager,
    ui: Ui,
    model: AppModel,
    log: Observer,
    logs: Folder,
    data: Folder,
    key: TestKey,
}

impl Reborn {
    fn new() -> Reborn {
        let (data, logs) = (Folder::new(), Folder::new());
        let key = TestKey::new().unwrap();
        fs::copy(key.public(), data.0.join("app-key.pub")).unwrap();
        fs::create_dir(data.0.join("storage")).unwrap();
        Reborn {
            apps: AppManager::for_reborn(&data.0, true),
            ui: Ui::default(),
            model: AppModel {
                screen: Screen::Apps,
                ..AppModel::default()
            },
            log: Observer::new(&logs.0).unwrap(),
            logs,
            data,
            key,
        }
    }

    /// Installs an app from a `.run` file. Its program, run by `shell`, keeps
    /// what it finds of the key as it starts, and then is the test app.
    fn install_with(&mut self, id: &str, key_file: Option<&str>, shell: &str) {
        let program = format!(
            "#!{shell}\nrm -f \"$HOME/seen\"\n\
             [ -f \"$HOME/{NAME}\" ] && cat \"$HOME/{NAME}\" >\"$HOME/seen\"\n\
             echo >>\"$HOME/starts\"\nexec '{}' good\n",
            testapp().display()
        );
        let mut run = Builder::new()
            .id(id)
            .name(id)
            .exec("bin/run")
            .file("bin/run", program.as_bytes());
        if let Some(name) = key_file {
            run = run.key_file(name);
        }
        let file = self.data.0.join(format!("storage/{id}.run"));
        run.write(&self.key, &file).unwrap();

        // Nothing is started while the program is written.
        let _starting = starting();
        self.request(AppsRequest::Install(file));
        let root = self.data.0.join("apps");
        self.until("the install", |reborn| {
            reborn.apps.installer.installing().is_none()
                && catalog::installed(&root)
                    .iter()
                    .any(|app| app.manifest.id == id)
        });
    }

    fn install(&mut self, id: &str, key_file: Option<&str>) {
        self.install_with(id, key_file, "/bin/sh");
    }

    fn request(&mut self, request: AppsRequest) {
        let (ui, m) = (&mut self.ui, &mut self.model);
        self.apps.request(ui, m, request, Instant::now(), &self.log);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Reborn) -> bool) {
        let end = Instant::now() + LIMIT;
        loop {
            let (ui, m) = (&mut self.ui, &mut self.model);
            self.apps.pass(ui, m, Instant::now(), None, &self.log);
            if done(self) {
                return;
            }
            assert!(Instant::now() < end, "timed out waiting for {what}");
            sleep(Duration::from_millis(2));
        }
    }

    /// Asks for the app, which has to start, and waits until its program has
    /// looked for the key.
    fn launch(&mut self, id: &str) {
        let starts = self.state(id, "starts").len();
        {
            let _starting = starting();
            self.request(AppsRequest::Launch(id.into()));
        }
        assert_eq!(self.model.screen, Screen::AppRunning, "{}", self.ui.notice);
        self.until("the start", |reborn| {
            reborn.state(id, "starts").len() > starts
        });
    }

    fn close(&mut self) {
        self.request(AppsRequest::Close);
        self.until("the end", |reborn| !reborn.apps.app_open());
    }

    fn put_key(&self, contents: &str) {
        fs::write(self.stored(), contents).unwrap();
    }

    fn stored(&self) -> PathBuf {
        self.data.0.join("storage").join(NAME)
    }

    fn home(&self, id: &str) -> PathBuf {
        self.data.0.join("apps/state").join(id)
    }

    fn state(&self, id: &str, name: &str) -> String {
        fs::read_to_string(self.home(id).join(name)).unwrap_or_default()
    }

    /// The warnings about a key, each with its fields.
    fn warnings(&self) -> Vec<String> {
        let events = self.log.events(1000, None, None, None);
        events
            .into_iter()
            .filter(|e| e.event == "app_key")
            .map(|e| {
                assert_eq!(format!("{:?}", e.level), "Warn");
                format!("{} {}", e.message, e.fields)
            })
            .collect()
    }
}

#[test]
fn an_app_gets_its_key_before_it_starts() {
    let mut reborn = Reborn::new();
    reborn.put_key("sk-one\n");
    reborn.install("clock", Some(NAME));
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), "sk-one\n", "as it started");
    let mode = fs::metadata(reborn.home("clock").join(NAME)).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    assert_eq!(reborn.warnings(), Vec::<String>::new());
    reborn.close();

    // A program that cannot even be started shows that the key does not come
    // after the start: there is no start for it to come after.
    reborn.install_with("broken", Some(NAME), "/nonexistent/sh");
    {
        let _starting = starting();
        reborn.request(AppsRequest::Launch("broken".into()));
    }
    assert_eq!(reborn.ui.notice, "broken did not start");
    assert_eq!(reborn.state("broken", NAME), "sk-one\n");
}

#[test]
fn a_changed_key_is_there_at_the_next_start() {
    let mut reborn = Reborn::new();
    reborn.put_key("sk-one\n");
    reborn.install("clock", Some(NAME));
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), "sk-one\n");
    reborn.close();

    reborn.put_key("sk-second\n");
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), "sk-second\n");
}

#[test]
fn an_app_that_names_no_key_gets_none() {
    let mut reborn = Reborn::new();
    reborn.put_key("sk-one\n");
    reborn.install("clock", Some(NAME));
    reborn.install("plain", None);
    // That there is a key to be had.
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), "sk-one\n");
    reborn.close();

    reborn.launch("plain");
    assert!(!reborn.home("plain").join(NAME).exists());
    assert_eq!(reborn.warnings(), Vec::<String>::new());
}

#[test]
fn without_a_key_the_app_starts() {
    let mut reborn = Reborn::new();
    reborn.install("clock", Some(NAME));
    reborn.launch("clock");
    assert!(!reborn.home("clock").join(NAME).exists());
    assert_eq!(reborn.warnings(), Vec::<String>::new());
    reborn.close();

    // And gets it once it is there.
    reborn.put_key("sk-one\n");
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), "sk-one\n");
}

#[test]
fn a_key_that_cannot_be_read_does_not_stop_the_app() {
    let mut reborn = Reborn::new();
    reborn.put_key("sk-one\n");
    reborn.install("clock", Some(NAME));
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), "sk-one\n");
    reborn.close();

    reborn.put_key("sk-second\n");
    fs::set_permissions(reborn.stored(), fs::Permissions::from_mode(0o000)).unwrap();
    assert!(fs::read(reborn.stored()).is_err(), "not to be run as root");
    reborn.launch("clock");
    // The app has the key from before.
    assert_eq!(reborn.state("clock", "seen"), "sk-one\n");
    let warnings = reborn.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains(r#""app":"clock""#), "{warnings:?}");
    assert!(warnings[0].contains("Permission denied"), "{warnings:?}");

    // It is said of the start that it was so, and of no other.
    reborn.close();
    fs::set_permissions(reborn.stored(), fs::Permissions::from_mode(0o600)).unwrap();
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), "sk-second\n");
    assert_eq!(reborn.warnings().len(), 1);
}

#[test]
fn the_log_does_not_show_the_key() {
    let mut reborn = Reborn::new();
    reborn.put_key(KEY);
    reborn.install("clock", Some(NAME));
    reborn.launch("clock");
    assert_eq!(reborn.state("clock", "seen"), KEY);
    reborn.close();

    // Too long, so it is read and then refused.
    reborn.put_key(&KEY.repeat(1000));
    reborn.launch("clock");
    assert_eq!(reborn.warnings().len(), 1);
    assert!(!reborn.ui.notice.contains("7Qm2vX"), "{}", reborn.ui.notice);

    let events = reborn.log.events(1000, None, None, None);
    for e in events {
        let line = format!("{} {} {}", e.event, e.message, e.fields);
        assert!(!line.contains("7Qm2vX"), "{line}");
    }
    let file = reborn.logs.0.join("reborn-current.jsonl");
    let end = Instant::now() + LIMIT;
    let written = loop {
        let written = fs::read_to_string(&file).unwrap_or_default();
        if written.contains("app_key") {
            break written;
        }
        assert!(Instant::now() < end, "nothing was written");
        sleep(Duration::from_millis(2));
    };
    assert!(!written.contains("7Qm2vX"), "{written}");
}
