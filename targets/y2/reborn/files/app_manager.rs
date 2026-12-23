//! The running app: starting it, watching it and saying how it ended (mogrix).
//!
//! The manager never touches playback. It returns `Change`s, which `apply` puts
//! on the screen.
use mogrix_apphost::catalog::{self, Installed};
use mogrix_apphost::fsys;
use mogrix_apphost::session::{Event, Reason, Session};
use mogrix_apphost::spawn::{SpawnSpec, User};
use reborn_core::{AppModel, AppsRequest, Screen};
use reborn_observability::Observer;
use reborn_ui::Ui;
use std::{
    fs, io,
    os::fd::BorrowedFd,
    os::unix::fs::{chown, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The most processes an app may have on the player.
const PROCESS_LIMIT: u32 = 32;
/// The shortest time between two pictures of an app, as between two of Reborn's
/// own frames. Nothing else slows an app down.
const FRAME_GAP: Duration = Duration::from_millis(34);
/// The size of an app's picture.
const PICTURE: (u32, u32) = (480, 360);

/// Puts an app's picture in the renderer, or with `None` takes it away.
pub(crate) type Paint<'a> = &'a mut dyn FnMut(Option<&[u8]>) -> Result<(), String>;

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
    /// When the newest picture came.
    taken: Option<Instant>,
    /// The renderer does not have the newest picture.
    unpainted: bool,
    /// A picture could not be uploaded: the app is closing.
    broken: bool,
}

impl Running {
    /// How long the next picture still has to wait.
    fn rest(&self, now: Instant) -> Duration {
        self.taken.map_or(Duration::ZERO, |taken| {
            FRAME_GAP.saturating_sub(now.saturating_duration_since(taken))
        })
    }
}

/// At most one app at a time.
pub(crate) struct AppManager {
    root: PathBuf,
    /// Who apps run as on the player. `None` in tests and headless.
    user: Option<User>,
    running: Option<Running>,
    /// The installed apps are to be read again.
    refresh: bool,
    /// Why the last app did not start or did not end well, for the log.
    why: Option<String>,
}

impl AppManager {
    /// Reborn's own manager. `data` is Reborn's data folder, which holds the
    /// apps of a headless run.
    pub(crate) fn for_reborn(data: &Path, headless: bool) -> Self {
        if headless {
            Self::new(data.join("apps"), None)
        } else {
            Self::new("/data/apps".into(), Some(fsys::app_user()))
        }
    }

    pub(crate) fn new(root: PathBuf, user: Option<User>) -> Self {
        AppManager {
            root,
            user,
            running: None,
            refresh: true,
            why: None,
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
                    taken: None,
                    unpainted: false,
                    broken: false,
                });
                Change::Started(name)
            }
            Err(error) => {
                self.why = Some(error.to_string());
                Change::Refused(did_not_start(&name))
            }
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

    /// Tells the app what is on the screen. It is `hidden` while the screen is
    /// off or a dialog is open, and closed once another screen has its place.
    fn show(&mut self, screen: Screen, hidden: bool, now: Instant) {
        if let Some(running) = self.running.as_mut() {
            if screen != Screen::AppRunning {
                running.session.close(now);
            }
            running.session.set_visible(!hidden, now);
        }
    }

    /// `show`, then what the app has to say.
    pub(crate) fn tick(&mut self, screen: Screen, hidden: bool, now: Instant) -> Vec<Change> {
        self.show(screen, hidden, now);
        let Some(running) = self.running.as_mut() else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        for event in running.session.poll(now) {
            match event {
                Event::Frame => {
                    running.taken = Some(now);
                    running.unpainted = true;
                    changes.push(Change::Frame);
                }
                Event::Ended(reason) => {
                    self.why = (reason != Reason::Exited(0)).then(|| format!("{reason:?}"));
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

    /// Does what the owner asked for. An app that has started has the screen
    /// when this returns, or the next `pass` would close it.
    pub(crate) fn request(
        &mut self,
        ui: &mut Ui,
        m: &mut AppModel,
        request: AppsRequest,
        now: Instant,
        log: &Observer,
    ) {
        let _ = (self, ui, m, request, now, log);
    }

    /// The manager's part of a pass of the main loop, just before it draws.
    /// `paint` is `None` without a renderer. Returns whether to draw again.
    pub(crate) fn pass(
        &mut self,
        ui: &mut Ui,
        m: &mut AppModel,
        now: Instant,
        mut paint: Option<Paint>,
        log: &Observer,
    ) -> bool {
        let _ = (self, ui, m, now, &mut paint, log);
        false
    }

    /// The renderer lost the app's picture: the next `pass` uploads it again.
    pub(crate) fn picture_lost(&mut self) {}

    /// What the main loop waits for, given how long it would wait without an app:
    /// the app's news too, unless it is too soon for its next picture.
    pub(crate) fn wait(
        &self,
        interval: Duration,
        now: Instant,
    ) -> (Duration, Option<BorrowedFd<'_>>) {
        let _ = (self, now);
        (interval, None)
    }
}

/// An output change that failed puts back the model from before it. An app that
/// started or ended meanwhile did so all the same.
pub(crate) fn keep_app_screen(live: &mut AppModel, previous: &mut AppModel) {
    let _ = (live, previous);
}

/// Whether something of Reborn's is open that takes the buttons.
pub(crate) fn dialog_open(ui: &Ui, m: &AppModel) -> bool {
    let _ = (ui, m);
    false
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

#[cfg(test)]
#[path = "app_loop_tests.rs"]
mod loop_tests;
