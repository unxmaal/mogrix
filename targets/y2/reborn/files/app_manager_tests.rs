//! Runs `mogrix-testapp` under an `AppManager`, without graphics. Build it first:
//! `cargo build -p mogrix-apphost --bins`.
//!
//! Time limits are reached by passing a later `now`; the waits for the app's
//! process are real and have a deadline.
use super::{apply, AppManager, Change};
use mogrix_apphost::catalog;
use mogrix_apphost::spawn::{spawn, SpawnSpec, User};
use reborn_core::{AppModel, Screen};
use reborn_ui::Ui;
use std::{
    fs,
    os::unix::fs::{symlink, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
    thread::sleep,
    time::{Duration, Instant},
};

/// The longest any wait may take.
const LIMIT: Duration = Duration::from_secs(10);
const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

/// Held while a program is written and while a process is started: a child
/// forked in between would hold the program open, and it could not be run.
static STARTING: Mutex<()> = Mutex::new(());

pub(super) fn starting() -> MutexGuard<'static, ()> {
    STARTING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A folder for one test, removed when dropped.
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
    pub(super) fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("reborn-apps-{}-{n}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn testapp() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let path = exe.ancestors().nth(2).unwrap().join("mogrix-testapp");
    assert!(path.is_file(), "not built: {}", path.display());
    path
}

/// The player with the Apps screen open.
pub(super) struct Player {
    // First, so that the app is killed before its folder is removed.
    pub(super) apps: AppManager,
    pub(super) ui: Ui,
    pub(super) model: AppModel,
    pub(super) start: Instant,
    pub(super) folder: Folder,
}

impl Player {
    pub(super) fn new() -> Player {
        let folder = Folder::new();
        let model = AppModel {
            screen: Screen::Apps,
            ..AppModel::default()
        };
        Player {
            apps: AppManager::new(folder.0.clone(), None),
            ui: Ui::default(),
            model,
            start: Instant::now(),
            folder,
        }
    }

    /// Installs an app whose program is this shell script.
    pub(super) fn install_script(&self, id: &str, name: &str, body: &str) {
        let app = self.folder.0.join(id);
        let release = app.join("1.0-00000000");
        fs::create_dir_all(release.join("bin")).unwrap();
        let manifest = serde_json::json!({
            "schema": 1, "id": id, "name": name, "version": "1.0",
            "build": "00000000", "abi": 1, "arch": std::env::consts::ARCH,
            "exec": "bin/run", "payload_size": 1,
            "payload_sha256": "0".repeat(64),
        });
        fs::write(release.join("app.json"), manifest.to_string()).unwrap();
        let program = release.join("bin/run");
        {
            let _starting = starting();
            fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        }
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        symlink("1.0-00000000", app.join("current")).unwrap();
    }

    /// Installs the test app, to run in this mode.
    pub(super) fn install(&self, id: &str, name: &str, mode: &str) {
        let body = format!("exec '{}' {mode}", testapp().display());
        self.install_script(id, name, &body);
    }

    /// The test app in this mode, installed as Clock and started.
    pub(super) fn running(mode: &str) -> Player {
        let mut player = Player::new();
        player.install("clock", "Clock", mode);
        assert_eq!(player.launch("clock"), Change::Started("Clock".into()));
        player
    }

    pub(super) fn launch(&mut self, id: &str) -> Change {
        let change = {
            let _starting = starting();
            self.apps.launch(id, self.start)
        };
        apply(&mut self.ui, &mut self.model, &change);
        change
    }

    /// One pass of the main loop, `after` the start.
    pub(super) fn tick(&mut self, screen_off: bool, after: Duration) -> Vec<Change> {
        let now = self.start + after;
        let changes = self.apps.tick(self.model.screen, screen_off, now);
        for change in &changes {
            apply(&mut self.ui, &mut self.model, change);
        }
        changes
    }

    /// Ticks until `done`, which sees what each tick returned.
    fn until(
        &mut self,
        what: &str,
        screen_off: bool,
        after: Duration,
        mut done: impl FnMut(&Player, &[Change]) -> bool,
    ) {
        let end = Instant::now() + LIMIT;
        loop {
            let changes = self.tick(screen_off, after);
            if done(self, &changes) {
                return;
            }
            let ended = changes.iter().any(|c| matches!(c, Change::Ended(_)));
            assert!(!ended, "waiting for {what}, but: {changes:?}");
            assert!(Instant::now() < end, "timed out waiting for {what}");
            sleep(Duration::from_millis(2));
        }
    }

    /// Ticks until the app is over and returns what was said about it.
    pub(super) fn end(&mut self, after: Duration) -> Option<String> {
        let mut said = None;
        self.until("the end", false, after, |_, changes| {
            changes.iter().any(|change| match change {
                Change::Ended(message) => {
                    said = Some(message.clone());
                    true
                }
                _ => false,
            })
        });
        said.unwrap()
    }

    pub(super) fn first_frame(&mut self) {
        self.until("a frame", false, Duration::ZERO, |_, changes| {
            changes.contains(&Change::Frame)
        });
    }

    /// What the app has written to this file of its state folder.
    pub(super) fn state(&self, name: &str) -> String {
        let path = self.folder.0.join("state/clock").join(name);
        fs::read_to_string(path).unwrap_or_default()
    }

    pub(super) fn until_told(&mut self, line: &str, screen_off: bool, after: Duration) {
        self.until(line, screen_off, after, |player, _| {
            player.state("messages").lines().any(|l| l == line)
        });
    }

    fn assert_left(&self, screen: Screen) {
        assert_eq!(self.model.screen, screen);
        assert_eq!(self.ui.apps.running, None);
        assert_eq!(self.apps.frame(), &[] as &[u8]);
    }
}

#[test]
fn launch_shows_the_running_screen() {
    let mut player = Player::running("good");
    assert_eq!(player.model.screen, Screen::AppRunning);
    assert_eq!(player.ui.apps.running.as_deref(), Some("Clock"));
    assert!(!player.ui.apps.has_frame);
    player.first_frame();
    assert_eq!(player.model.screen, Screen::AppRunning);
}

#[test]
fn exit_returns_to_apps() {
    // `report` says HELLO and exits 0 by itself.
    let mut player = Player::running("report");
    assert_eq!(player.end(Duration::ZERO), None);
    player.assert_left(Screen::Apps);
    assert_eq!(player.ui.notice, "");
    // It is reported once.
    assert_eq!(player.tick(false, Duration::ZERO), []);
}

#[test]
fn crash_returns_to_apps_with_a_message() {
    let mut player = Player::running("crash");
    let said = player.end(Duration::ZERO);
    assert_eq!(said.as_deref(), Some("Clock stopped unexpectedly"));
    player.assert_left(Screen::Apps);
    assert_eq!(player.ui.notice, "Clock stopped unexpectedly");
}

#[test]
fn freeze_then_close_returns() {
    let mut player = Player::running("freeze");
    player.apps.close(player.start);
    assert_eq!(player.tick(false, Duration::from_millis(1999)), []);
    assert_eq!(player.model.screen, Screen::AppRunning);
    assert_eq!(player.end(2 * SECOND), None);
    player.assert_left(Screen::Apps);
    assert_eq!(player.ui.notice, "");
}

#[test]
fn second_launch_is_refused() {
    let mut player = Player::running("good");
    player.install("other", "Other", "good");
    player.first_frame();
    let refused = Change::Refused("Another app is still closing".into());
    assert_eq!(player.launch("other"), refused);
    assert_eq!(player.launch("clock"), refused);
    assert_eq!(player.model.screen, Screen::AppRunning);
    assert_eq!(player.ui.apps.running.as_deref(), Some("Clock"));

    player.apps.close(player.start);
    assert_eq!(player.launch("other"), refused);
    assert_eq!(player.end(Duration::ZERO), None);
    assert_eq!(player.launch("other"), Change::Started("Other".into()));
}

#[test]
fn unknown_app_is_a_message() {
    let mut player = Player::new();
    let refused = Change::Refused("That app is not installed".into());
    assert_eq!(player.launch("clock"), refused);
    assert_eq!(player.ui.notice, "That app is not installed");
    player.assert_left(Screen::Apps);
    assert_eq!(player.tick(false, Duration::ZERO), []);
}

#[test]
fn screen_off_hides_and_on_shows() {
    let mut player = Player::running("good");
    player.first_frame();
    player.until_told("VISIBLE 0", true, Duration::ZERO);
    assert!(!player.state("messages").contains("VISIBLE 1"));
    player.until_told("VISIBLE 1", false, Duration::ZERO);
    assert_eq!(player.model.screen, Screen::AppRunning);
}

#[test]
fn five_idle_minutes_close_it() {
    let mut player = Player::running("good");
    player.first_frame();
    let almost = 5 * MINUTE - Duration::from_millis(1);
    assert_eq!(player.tick(false, almost), []);
    // A CLOSE sent by that tick would reach the app before this.
    player.until_told("VISIBLE 0", true, almost);
    assert!(!player.state("messages").contains("CLOSE"));

    // The clock stands still, so the app is not killed: it has to exit.
    assert_eq!(player.end(5 * MINUTE), None);
    assert_eq!(player.state("counter"), "1", "it saved");
    player.assert_left(Screen::Apps);
}

#[test]
fn leaving_the_running_screen_closes_the_app() {
    let mut player = Player::running("good");
    player.first_frame();
    player.model.screen = Screen::Home;
    assert_eq!(player.end(Duration::ZERO), None);
    assert_eq!(player.state("counter"), "1", "it saved");
    player.assert_left(Screen::Home);
}

#[test]
fn frame_asks_for_a_redraw() {
    let mut player = Player::running("good");
    assert_eq!(player.apps.frame(), &[] as &[u8]);
    player.first_frame();
    assert!(player.ui.apps.has_frame);
    assert_eq!(player.apps.frame().len(), 480 * 360 * 4);
    assert!(player.apps.frame().chunks(4).all(|p| p[3] == 255));
    // Nothing new, so nothing to draw again.
    for _ in 0..50 {
        assert_eq!(player.tick(false, Duration::ZERO), []);
        sleep(Duration::from_millis(2));
    }
    // The test app draws again when it is shown again.
    player.until_told("VISIBLE 0", true, Duration::ZERO);
    player.first_frame();
}

/// The part of the next test that runs in a process of its own.
fn make_a_state_folder_under_umask_077() {
    let folder = Folder::new();
    let probe = folder.0.join("probe");
    fs::create_dir(&probe).unwrap();
    assert_eq!(mode_of(&probe), 0o700, "the umask is not 077");

    let mut player = Player::new();
    player.install("clock", "Clock", "good");
    // As the installer would leave it under that umask.
    fs::set_permissions(&player.folder.0, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(player.launch("clock"), Change::Started("Clock".into()));
    player.first_frame();

    let root = player.folder.0.clone();
    assert_eq!(mode_of(&root), 0o755);
    assert_eq!(mode_of(&root.join("state")), 0o755);
    assert_eq!(mode_of(&root.join("state/clock")), 0o700);
    assert!(root.join("state/clock/app.log").is_file());

    // A second start finds the folders there and sets them right again.
    player.apps.close(player.start);
    assert_eq!(player.end(Duration::ZERO), None);
    for path in [&root, &root.join("state"), &root.join("state/clock")] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o711)).unwrap();
    }
    assert_eq!(player.launch("clock"), Change::Started("Clock".into()));
    assert_eq!(mode_of(&root), 0o755);
    assert_eq!(mode_of(&root.join("state")), 0o755);
    assert_eq!(mode_of(&root.join("state/clock")), 0o700);
}

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn state_folder_is_reachable_under_umask_077() {
    // The umask belongs to the whole process, so this test runs itself again in
    // one of its own. Its environment is that of an app.
    if std::env::var_os("MOGRIX_APP_DIR").is_some() {
        return make_a_state_folder_under_umask_077();
    }
    let folder = Folder::new();
    let libraries = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let script = "umask 077; export LD_LIBRARY_PATH=\"$1\"; shift; exec \"$0\" \"$@\"";
    let test = "app_manager::tests::state_folder_is_reachable_under_umask_077";
    let spec = SpawnSpec {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            script.into(),
            std::env::current_exe().unwrap().into(),
            libraries,
            "--exact".into(),
            test.into(),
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
    let end = Instant::now() + 3 * LIMIT;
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

#[test]
fn an_app_may_have_64_processes() {
    let player = Player::new();
    player.install("clock", "Clock", "good");
    let root = player.folder.0.clone();
    // The limit is only for an app with a user of its own. Ours will do, as the
    // state folder can be given to it without being root.
    let ours = fs::metadata(&root).unwrap();
    let user = User {
        uid: ours.uid(),
        gid: ours.gid(),
    };
    let apps = AppManager::new(root.clone(), Some(user));
    let app = catalog::installed(&root).remove(0);
    assert_eq!(apps.spec(app).unwrap().max_processes, Some(64));
}

/// Else an app would run as Reborn's own user and reach all that it does.
#[test]
fn a_player_without_root_starts_no_app() {
    let mut player = Player::new();
    player.install("clock", "Clock", "good");
    // Root gives the folder away, as on the player today.
    if fs::metadata(&player.folder.0).unwrap().uid() == 0 {
        return;
    }
    player.apps = AppManager::for_reborn(&player.folder.0, false);
    player.apps.root = player.folder.0.clone();
    // There is no launcher here.
    let socket = player.folder.0.join("appd.sock");
    player.apps.installer.set_launcher(socket);
    let refused = Change::Refused("Apps can't start right now".into());
    assert_eq!(player.launch("clock"), refused);
    assert!(!player.apps.app_open());
    player.assert_left(Screen::Apps);
}

#[test]
fn messages_are_as_written() {
    let did_not_start = "Clock did not start";
    let stopped = "Clock stopped unexpectedly";

    // No HELLO within 5 seconds.
    let mut player = Player::running("nohello");
    assert_eq!(player.end(5 * SECOND).as_deref(), Some(did_not_start));

    // The program cannot be started.
    let mut player = Player::new();
    player.install("clock", "Clock", "good");
    fs::write(player.folder.0.join("state"), "in the way").unwrap();
    assert_eq!(
        player.launch("clock"),
        Change::Refused(did_not_start.into())
    );
    assert_eq!(player.ui.notice, did_not_start);
    player.assert_left(Screen::Apps);

    // Anything else.
    let mut player = Player::running("badmsg");
    assert_eq!(player.end(Duration::ZERO).as_deref(), Some(stopped));
    for (body, said) in [("exit 3", Some(stopped)), ("exit 0", None)] {
        let mut player = Player::new();
        player.install_script("clock", "Clock", body);
        assert_eq!(player.launch("clock"), Change::Started("Clock".into()));
        assert_eq!(player.end(Duration::ZERO).as_deref(), said, "{body}");
    }
}
