//! The running app: starting it, watching it and saying how it ended (mogrix).
//!
//! The manager never touches playback. It returns `Change`s, which `apply` puts
//! on the screen.
use mogrix_apphost::catalog::{self, Installed};
use mogrix_apphost::session::{Event, Reason, Session};
use mogrix_apphost::spawn::{SpawnSpec, User};
use reborn_core::{AppModel, Screen};
use reborn_ui::Ui;
use std::{
    fs, io,
    os::unix::fs::{chown, PermissionsExt},
    path::{Path, PathBuf},
    time::Instant,
};

/// The most processes an app may have on the player.
const PROCESS_LIMIT: u32 = 32;

/// Something for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// The app of this name has started.
    Started(String),
    /// `AppManager::frame` holds a new picture.
    Frame,
    /// The app is over, with what to say about it.
    Ended(Option<String>),
    /// Nothing was started, and why.
    Refused(String),
}

pub(crate) fn apply(ui: &mut Ui, m: &mut AppModel, change: &Change) {
    match change {
        Change::Started(name) => ui.show_app(m, name),
        Change::Frame => ui.apps.has_frame = true,
        Change::Ended(message) => ui.leave_app(m, message.as_deref()),
        Change::Refused(message) => ui.flash(message.as_str()),
    }
}

/// The app has a session until its end has been reported.
struct Running {
    name: String,
    session: Session,
}

/// At most one app at a time.
pub(crate) struct AppManager {
    root: PathBuf,
    /// Who apps run as on the player. `None` in tests and headless.
    user: Option<User>,
    running: Option<Running>,
}

impl AppManager {
    pub(crate) fn new(root: PathBuf, user: Option<User>) -> Self {
        AppManager {
            root,
            user,
            running: None,
        }
    }

    /// Starts an installed app. As the app is killed when the calling thread
    /// ends, call this from the main loop's.
    pub(crate) fn launch(&mut self, id: &str, now: Instant) -> Change {
        if self.running.is_some() {
            return Change::Refused("Another app is still closing".into());
        }
        let mut apps = catalog::installed(&self.root).into_iter();
        let Some(app) = apps.find(|app| app.manifest.id == id) else {
            return Change::Refused("That app is not installed".into());
        };
        let name = app.manifest.name.clone();
        match self.start(app, now) {
            Ok(session) => {
                self.running = Some(Running {
                    name: name.clone(),
                    session,
                });
                Change::Started(name)
            }
            Err(_) => Change::Refused(did_not_start(&name)),
        }
    }

    fn start(&self, app: Installed, now: Instant) -> io::Result<Session> {
        let state_dir = self.state_dir(&app.manifest.id)?;
        let spec = SpawnSpec {
            program: app.program,
            args: Vec::new(),
            app_dir: app.folder,
            log: state_dir.join("app.log"),
            state_dir,
            user: self.user,
            max_processes: self.user.map(|_| PROCESS_LIMIT),
        };
        Session::start(spec, now)
    }

    /// The app's own folder, made if need be. The modes are set, not left to
    /// the umask: the app must get through to the folder that is its own.
    fn state_dir(&self, id: &str) -> io::Result<PathBuf> {
        let states = self.root.join("state");
        folder(&self.root, 0o755)?;
        folder(&states, 0o755)?;
        let own = states.join(id);
        folder(&own, 0o700)?;
        if let Some(user) = self.user {
            chown(&own, Some(user.uid), Some(user.gid))?;
        }
        Ok(own)
    }

    /// Asks the app to save and exit. `tick` reports its end.
    pub(crate) fn close(&mut self, now: Instant) {
        if let Some(running) = self.running.as_mut() {
            running.session.close(now);
        }
    }

    /// One pass of the main loop, with what is on the screen. An app is hidden
    /// while the screen is off, and closed once another screen has its place.
    pub(crate) fn tick(&mut self, screen: Screen, screen_off: bool, now: Instant) -> Vec<Change> {
        let Some(running) = self.running.as_mut() else {
            return Vec::new();
        };
        if screen != Screen::AppRunning {
            running.session.close(now);
        }
        running.session.set_visible(!screen_off, now);
        let mut changes = Vec::new();
        for event in running.session.poll(now) {
            match event {
                Event::Frame => changes.push(Change::Frame),
                Event::Ended(reason) => {
                    changes.push(Change::Ended(message(&running.name, reason)));
                }
            }
        }
        if matches!(changes.last(), Some(Change::Ended(_))) {
            self.running = None;
        }
        changes
    }

    /// The newest picture, as 480x360 RGBA. Empty before the first one and
    /// after the end.
    pub(crate) fn frame(&self) -> &[u8] {
        self.running
            .as_ref()
            .map_or(&[], |running| running.session.frame())
    }
}

fn folder(path: &Path, mode: u32) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

fn did_not_start(name: &str) -> String {
    format!("{name} did not start")
}

/// What to say about an app's end. Nothing, if it was an orderly one.
fn message(name: &str, reason: Reason) -> Option<String> {
    match reason {
        Reason::Exited(0) | Reason::CloseTimeout => None,
        Reason::NoHello => Some(did_not_start(name)),
        _ => Some(format!("{name} stopped unexpectedly")),
    }
}

#[cfg(test)]
#[path = "app_manager_tests.rs"]
mod tests;
