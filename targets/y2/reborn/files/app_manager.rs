//! The running app: starting it, watching it and saying how it ended (mogrix).
//!
//! The manager never touches playback. It returns `Change`s, which `apply` puts
//! on the screen. An app that has sound is a guest of Reborn's owner of the
//! output (`app_guest`), asked for in the hooks at the end.
//!
//! `mogrix-appd` starts the apps, as Reborn is not root. Reborn starts them
//! itself only while it still is root and there is no such launcher.
use crate::app_documents::{Finder, Handed, Origin};
use crate::app_files::CardAccess;
use crate::app_guest::{AppGuest, Desk, Shared};
use crate::app_input::{AppInput, Routed};
use crate::app_installer::{self, Failure, Installer, LastJob, News, Places};
use crate::app_party::{AppParty, Stage, Voice};
use crate::app_sound::{AppPlayer, AppSound, Device, Outlet, Output};
use crate::outputs::selected_peer_gone;
use crate::{sleep_timer, Runtime};
use mogrix_apphost::catalog::{self, Installed};
use mogrix_apphost::fsys;
use mogrix_apphost::inbox::{Trust, Waiting, STORAGE};
use mogrix_apphost::keyfile;
use mogrix_apphost::manifest::Near as Sees;
use mogrix_apphost::near::Near;
use mogrix_apphost::session::{Event, Key, Reason, Session};
use mogrix_apphost::spawn::{Document, SpawnSpec, User};
use mogrix_apphost::wire;
use reborn_core::{
    Action, AppModel, AppsRequest, AudioOutput, BluetoothPcm, Effect, NormalizedInput, Screen,
    Source,
};
use reborn_observability::{Level, Observer};
use reborn_platform::avrcp::{RemoteAction, View};
use reborn_ui::{AppRow, Fit, Ui, WaitingRow};
use serde_json::json;
use std::{
    fs, io,
    os::fd::BorrowedFd,
    os::unix::fs::{chown, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

/// The most processes an app may have on the player. Threads count.
const PROCESS_LIMIT: u32 = 64;
/// The shortest time between two pictures of an app, as between two of Reborn's
/// own frames. Nothing else slows an app down.
const FRAME_GAP: Duration = Duration::from_millis(34);
/// How long Reborn's end waits for an app when the player goes off or restarts.
const POWER_OFF_LIMIT: Duration = Duration::from_secs(2);
/// The same when only Reborn is stopped: its supervisor kills it about 2 seconds
/// after asking.
const STOP_LIMIT: Duration = Duration::from_millis(500);
/// How much longer that wait may be, for an app just killed to be gone.
const REAP_LIMIT: Duration = Duration::from_millis(100);
/// How often a closing app is looked at while Reborn ends.
const CLOSING_POLL: Duration = Duration::from_millis(5);
/// How often the main loop looks at an output that is opening, as it does while
/// music starts.
const STARTING_POLL: Duration = Duration::from_millis(50);
/// How long an app with sound may go without a button, as its session has it.
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
/// How long after a file could not be checked storage is looked at again.
const RECHECK_AFTER: Duration = Duration::from_secs(5);
/// The most such looks in a row. A visit to Home or Apps counts anew.
const RECHECKS: u32 = 3;
/// How often the open Apps screen, or Home without Apps, looks for files that
/// have come or gone.
const GLANCE_EVERY: Duration = Duration::from_secs(5);
/// Nobody is there to start an app.
const NO_START: &str = "Apps can't start right now";
const STILL_CLOSING: &str = "Another app is still closing";
const NOT_INSTALLED: &str = "That app is not installed";
/// The size of an app's picture.
const PICTURE: (u32, u32) = (480, 360);

/// Puts an app's picture in the renderer, or with `None` takes it away.
pub(crate) type Paint<'a> = &'a mut dyn FnMut(Option<&[u8]>) -> Result<(), String>;

/// Something for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// The app of this name has started.
    Started(String),
    /// It takes long to start, as what it has saved is given to its user first.
    Preparing,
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
        Change::Preparing => ui.apps.preparing = true,
        Change::Frame => ui.apps.has_frame = true,
        Change::Ended(message) => ui.leave_app(m, message.as_deref()),
        Change::Refused(message) => ui.flash(message.as_str()),
    }
}

/// Who starts, installs and removes apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way<'a> {
    /// The launcher that listens here.
    Launcher(&'a Path),
    /// Reborn itself.
    Direct,
}

/// `launcher`: where one is to be, if there is to be one. `root`: Reborn is
/// root. `None`: nobody can.
pub(crate) fn way(launcher: Option<&Path>, root: bool) -> Option<Way<'_>> {
    let Some(socket) = launcher else {
        return Some(Way::Direct);
    };
    match fs::symlink_metadata(socket) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => root.then_some(Way::Direct),
        // Also one that cannot be looked at: asking it will tell.
        _ => Some(Way::Launcher(socket)),
    }
}

/// Why an app did not start.
enum Trouble {
    /// There is no launcher that takes the request.
    NoLauncher(io::Error),
    Failed(io::Error),
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Trouble {
        Trouble::Failed(error)
    }
}

/// The app has a session until its end has been reported.
pub(crate) struct Running {
    id: String,
    pub(crate) name: String,
    /// The sound of an app that has some. Before the session, so that it stops
    /// first.
    desk: Option<Shared>,
    /// What it has of the SD card, if it may read that.
    pub(crate) card: Option<CardAccess>,
    pub(crate) session: Session,
    /// What it may see near the player.
    pub(crate) sees: Sees,
    /// When the newest picture came.
    taken: Option<Instant>,
    /// The renderer does not have the newest picture.
    unpainted: bool,
    /// A picture could not be uploaded: the app is closing.
    broken: bool,
    /// The keys that the app has been told are down, and not yet that they are up.
    held: Vec<Key>,
    /// When the app last had a button, or could still be heard.
    used: Instant,
    /// Nobody pressed anything for so long that the app is closed.
    idle: bool,
    /// It has had a media button since then.
    media: bool,
    /// The app has been asked to exit: it gets no more keys.
    pub(crate) closing: bool,
    /// Where its document is, if it was started with one.
    pub(crate) origin: Option<Origin>,
    /// What to say when it has closed in good order.
    pub(crate) farewell: Option<String>,
}

impl Running {
    /// How long the next picture still has to wait.
    fn rest(&self, now: Instant) -> Duration {
        self.taken.map_or(Duration::ZERO, |taken| {
            FRAME_GAP.saturating_sub(now.saturating_duration_since(taken))
        })
    }

    /// An app gets no press of Select before its first picture, as a session
    /// drops keys until the app is ready, and no release without its press.
    ///
    /// Before that picture nobody knows whether the session drops a key, and an
    /// app that starts in the dark has none for long: a media key then goes down
    /// and up at once, so that the app has both or neither.
    fn send_key(&mut self, key: Key, down: bool, now: Instant) {
        let drawn = !self.session.frame().is_empty();
        let early = down && !drawn && key != Key::Back;
        if self.closing || self.held.contains(&key) == down || (early && key == Key::Select) {
            return;
        }
        // The session would drop it, for as long as the launcher prepares the app.
        if key == Key::Back && !self.session.is_welcomed() {
            self.close(now);
            return;
        }
        // What the app has not heard yet comes before the key.
        self.tell_quiet();
        if let Some(desk) = self.desk.as_ref().filter(|_| down) {
            let mut desk = desk.borrow_mut();
            desk.pressed(key, now);
            // The rest of a song that is skipped is not to be heard. Play/Pause
            // leaves what waits: it would be missing when the app goes on.
            let skip = drawn && matches!(key, Key::Next | Key::Previous);
            if let Some(player) = desk.player.as_mut().filter(|_| skip) {
                player.quiet(now);
            }
            desk.key();
            self.media |= matches!(key, Key::PlayPause | Key::Next | Key::Previous);
        }
        self.used = now;
        self.session.send_key(key, down, now);
        if early {
            self.session.send_key(key, false, now);
        } else if down {
            self.held.push(key);
        } else {
            self.held.retain(|held| *held != key);
        }
    }

    /// A press that is over at once. It is none if that button is down.
    fn press_key(&mut self, key: Key, now: Instant) {
        if !self.held.contains(&key) {
            self.send_key(key, true, now);
            self.send_key(key, false, now);
        }
    }

    /// Stops the app's sound and tells the app so. After the next press of a
    /// key it can be heard again.
    fn quiet(&mut self, now: Instant) {
        if let Some(desk) = self.desk.as_ref() {
            desk.borrow_mut().quiet(now);
        }
        self.tell_quiet();
    }

    /// Tells the app of a stop that it has not heard of.
    fn tell_quiet(&mut self) {
        let desk = self.desk.as_ref();
        if desk.is_some_and(|desk| desk.borrow_mut().take_untold()) {
            self.session.quiet();
        }
    }

    /// `Desk::sounding`.
    fn sounding(&self, now: Instant) -> bool {
        let desk = self.desk.as_ref();
        desk.is_some_and(|desk| desk.borrow().sounding(now))
    }

    /// Asks the app to save and exit, with no button down.
    pub(crate) fn close(&mut self, now: Instant) {
        for key in std::mem::take(&mut self.held) {
            self.session.send_key(key, false, now);
        }
        self.closing = true;
        if let Some(desk) = self.desk.as_ref() {
            desk.borrow_mut().close();
        }
        self.session.close(now);
    }
}

/// An app with sound that has asked for the output and has not been answered.
pub(crate) struct Asking {
    pub(crate) app: Installed,
    /// What it is to be started with.
    pub(crate) document: Option<Handed>,
    desk: Shared,
    /// Music played when it was launched.
    played: bool,
}

/// At most one app at a time.
pub(crate) struct AppManager {
    pub(crate) root: PathBuf,
    /// Who apps run as on the player. `None` in tests and headless.
    user: Option<User>,
    pub(crate) running: Option<Running>,
    /// The buttons that went down in an app.
    input: AppInput,
    pub(crate) installer: Installer,
    pub(crate) documents: Finder,
    /// What the running app is told of what is near. It holds the radios until it is ended.
    pub(crate) near: Option<Near>,
    /// The card as last seen in Reborn's sources.
    pub(crate) card: Option<Source>,
    /// What our party is told of the running app.
    stage: Rc<Stage>,
    /// The installed apps are to be read again.
    pub(crate) refresh: bool,
    /// Storage is to be looked in again. That waits while one is `unmounting`.
    pub(crate) look: bool,
    unmounting: bool,
    /// The card is being repaired, or about to be.
    pub(crate) repairing: bool,
    /// When to look again for a file that could not be checked, and how often
    /// that has been done.
    recheck: Option<Instant>,
    rechecks: u32,
    /// When the open Apps screen looks for new files again.
    glance: Option<Instant>,
    /// Why the last app did not start, or ended badly or unused, for the log.
    why: Option<String>,
    /// The app that did not get its key, and why, for the log.
    key_trouble: Option<(String, String)>,
    /// The app that waits to be let in.
    pub(crate) waiting: Option<Asking>,
    /// `rt.listening.sound` is to be told that our guest leaves, and whether the music
    /// may go on. It is owed once for each guest that was let in or waited.
    leave: Option<bool>,
    /// What the app plays waits for headphones that dropped out.
    waits: bool,
    /// Where apps' sound comes out in a test.
    #[cfg(test)]
    outlet: Option<std::rc::Rc<dyn Outlet>>,
}

impl AppManager {
    /// Reborn's own manager. `data` is Reborn's data folder, which holds the
    /// apps of a headless run, their key and, in `storage`, their `.run` files.
    pub(crate) fn for_reborn(data: &Path, headless: bool) -> Self {
        let (root, user, key, storage) = if headless {
            let (key, storage) = (data.join("app-key.pub"), vec![data.join("storage")]);
            (data.join("apps"), None, key, storage)
        } else {
            let (user, key) = (Some(fsys::app_user()), app_installer::KEY.into());
            let storage = STORAGE.map(PathBuf::from).to_vec();
            ("/data/mogrix/apps".into(), user, key, storage)
        };
        let mut apps = Self::new(root.clone(), user);
        let mut places = Places::new(root, key, storage);
        places.launcher = (!headless).then(|| wire::SOCKET.into());
        apps.installer = Installer::new(places);
        apps
    }

    /// One that knows of no storage to find `.run` files in.
    pub(crate) fn new(root: PathBuf, user: Option<User>) -> Self {
        let key = app_installer::KEY.into();
        AppManager {
            installer: Installer::new(Places::new(root.clone(), key, Vec::new())),
            documents: Finder::default(),
            near: None,
            card: None,
            root,
            user,
            running: None,
            input: AppInput::default(),
            stage: Rc::default(),
            refresh: true,
            look: false,
            unmounting: false,
            repairing: false,
            recheck: None,
            rechecks: 0,
            glance: None,
            why: None,
            key_trouble: None,
            waiting: None,
            leave: None,
            waits: false,
            #[cfg(test)]
            outlet: None,
        }
    }

    /// Our part in Reborn's list of parties.
    pub(crate) fn party(&self) -> AppParty {
        AppParty::new(Rc::clone(&self.stage), self.installer.under_way())
    }

    /// Makes it this much later for whether an app can be heard.
    #[cfg(test)]
    pub(crate) fn set_later(&self, later: Duration) {
        self.stage.later.set(later);
    }

    /// Starts an installed app. As the app is killed when the calling thread
    /// ends, call this from the main loop's.
    #[cfg(test)]
    pub(crate) fn launch(&mut self, id: &str, now: Instant) -> Change {
        match self.find(id) {
            Ok(app) => self.run(app, None, None, now),
            Err(refused) => refused,
        }
    }

    /// The app of this id, if it can be started now. It is the installer's no
    /// more: `run` or `give_back` is to follow.
    fn find(&mut self, id: &str) -> Result<Installed, Change> {
        if self.app_open() {
            return Err(Change::Refused(STILL_CLOSING.into()));
        }
        if self.way().is_none() {
            self.why = Some("there is no launcher".into());
            return Err(Change::Refused(NO_START.into()));
        }
        // Asked first, or the installer could take the app after it was found.
        let free = self.installer.app_starts(id);
        let mut apps = catalog::installed(&self.root).into_iter();
        let Some(app) = apps.find(|app| app.manifest.id == id) else {
            if free {
                self.installer.app_ended();
            }
            return Err(Change::Refused(NOT_INSTALLED.into()));
        };
        if !free {
            let name = app.manifest.name;
            let removing = self.installer.removing().is_some_and(|gone| gone == id);
            let what = if removing { "removed" } else { "updated" };
            return Err(Change::Refused(format!("{name} is being {what}")));
        }
        Ok(app)
    }

    fn way(&self) -> Option<Way<'_>> {
        way(self.installer.launcher(), fsys::is_root())
    }

    /// The app that `find` gave is not started after all.
    pub(crate) fn give_back(&mut self) {
        self.installer.app_ended();
    }

    /// The guest of an app that has sound and is to be let in first.
    fn ask(&mut self, app: Installed, document: Option<Handed>, played: bool) -> AppGuest {
        let desk = Desk::shared(app.manifest.name.clone(), Rc::clone(&self.stage));
        let guest = AppGuest(Rc::clone(&desk));
        self.waiting = Some(Asking {
            app,
            document,
            desk,
            played,
        });
        guest
    }

    /// The app that waited, once Reborn has answered.
    fn answered(&mut self) -> Option<(Asking, Result<(), String>)> {
        let answer = self.waiting.as_ref()?.desk.borrow_mut().answer.take()?;
        Some((self.waiting.take()?, answer))
    }

    /// Reborn did not let the app's sound in: it is out, and owes no `leave`.
    fn turned_away(&mut self, name: &str, why: String) -> Change {
        self.waiting = None;
        self.give_back();
        self.why = Some(why);
        let name = did_not_start(name);
        Change::Refused(format!("{name}. The sound output is still in use."))
    }

    /// `guest`: the desk of the guest that Reborn let in for this app.
    fn run(
        &mut self,
        app: Installed,
        document: Option<Handed>,
        guest: Option<Shared>,
        now: Instant,
    ) -> Change {
        let (document, origin) = document.map(|d| (d.document, d.origin)).unzip();
        let sees = app.manifest.near;
        let (id, name) = (app.manifest.id.clone(), app.manifest.name.clone());
        match self.start(app, document, now) {
            Ok((session, player)) => {
                let desk = player.map(|player| {
                    let new = || Desk::shared(name.clone(), Rc::clone(&self.stage));
                    let desk = guest.unwrap_or_else(new);
                    let voice = Voice::new(Some(player.ear()));
                    *self.stage.voice.borrow_mut() = Arc::downgrade(&voice);
                    desk.borrow_mut().start(player, voice);
                    desk
                });
                self.running = Some(Running {
                    id,
                    name: name.clone(),
                    desk,
                    card: None,
                    session,
                    sees,
                    taken: None,
                    unpainted: false,
                    broken: false,
                    held: Vec::new(),
                    used: now,
                    idle: false,
                    media: false,
                    closing: false,
                    origin,
                    farewell: None,
                });
                Change::Started(name)
            }
            Err(trouble) => {
                self.give_back();
                self.leave = guest.map(|_| true);
                let (message, error) = match trouble {
                    Trouble::NoLauncher(error) => (NO_START.to_owned(), error),
                    Trouble::Failed(error) => (did_not_start(&name), error),
                };
                self.why = Some(error.to_string());
                Change::Refused(message)
            }
        }
    }

    /// The document is the app's alone once this returns: a file that stays open
    /// here would keep its card from being unmounted.
    fn start(
        &mut self,
        app: Installed,
        document: Option<Document>,
        now: Instant,
    ) -> Result<(Session, Option<AppPlayer>), Trouble> {
        let mut session = match self.way() {
            Some(Way::Launcher(socket)) => {
                let socket = socket.to_owned();
                self.ask_launcher(&socket, &app, document.as_ref(), now)?
            }
            Some(Way::Direct) => self.start_child(app, document, now)?,
            None => return Err(Trouble::NoLauncher(io::ErrorKind::NotFound.into())),
        };
        let sound = session.take_sound().map(AppSound::start).transpose()?;
        Ok((session, sound.map(AppPlayer::new)))
    }

    /// The launcher finds the app itself, and makes its folder. It says later
    /// whether the app started.
    fn ask_launcher(
        &mut self,
        socket: &Path,
        app: &Installed,
        document: Option<&Document>,
        now: Instant,
    ) -> Result<Session, Trouble> {
        let manifest = &app.manifest;
        let key = match &manifest.key_file {
            Some(name) => keyfile::find(self.installer.storage(), name),
            None => Ok(None),
        };
        let key = key.unwrap_or_else(|error| {
            // It starts without one too.
            self.key_trouble = Some((manifest.id.clone(), error.to_string()));
            None
        });
        Session::ask(
            socket,
            &manifest.id,
            manifest.gives(),
            key.as_ref(),
            document,
            now,
        )
        .map_err(Trouble::NoLauncher)
    }

    fn start_child(
        &mut self,
        app: Installed,
        document: Option<Document>,
        now: Instant,
    ) -> io::Result<Session> {
        // The launcher asks this itself.
        let opens = app.manifest.opens.as_ref();
        let fits = |d: &Document| opens.is_some_and(|opens| opens.accepts(&d.name));
        if !document.as_ref().is_none_or(fits) {
            let why = "the app does not open this document";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        let id = app.manifest.id.clone();
        let key_file = app.manifest.key_file.clone();
        let mut spec = self.spec(app)?;
        spec.document = document;
        if let Some(name) = key_file {
            // Before the start, so that the app finds it. It starts without one
            // too. At most 8 KiB is copied, so the main loop can do it.
            let storage = self.installer.storage();
            let handed = keyfile::hand_over(storage, &name, &spec.state_dir, self.user);
            self.key_trouble = handed.err().map(|error| (id, error.to_string()));
        }
        Session::start(spec, now)
    }

    /// What the app is started with.
    fn spec(&self, app: Installed) -> io::Result<SpawnSpec> {
        let state_dir = self.state_dir(&app.manifest.id)?;
        Ok(SpawnSpec {
            program: app.program,
            args: Vec::new(),
            app_dir: app.folder,
            log: state_dir.join("app.log"),
            state_dir,
            user: self.user,
            max_processes: self.user.map(|_| PROCESS_LIMIT),
            sound: app.manifest.sound,
            reads: app.manifest.reads,
            near: app.manifest.near.any(),
            network: app.manifest.network,
            document: None,
        })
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

    /// Asks the app to save and exit. `tick` reports its end. One that waits to
    /// be let in is withdrawn and never starts.
    pub(crate) fn close(&mut self, now: Instant) {
        if let Some(waiting) = self.waiting.take() {
            self.give_back();
            // One that Reborn has just refused is out already.
            let refused = matches!(waiting.desk.borrow().answer, Some(Err(_)));
            self.leave = (!refused).then_some(true);
        }
        if let Some(running) = self.running.as_mut() {
            running.close(now);
        }
    }

    /// Tells the app what is on the screen. It is `hidden` while the screen is
    /// off or a dialog is open, and closed once another screen has its place.
    fn show(&mut self, screen: Screen, hidden: bool, now: Instant) {
        if let Some(running) = self.running.as_mut() {
            running.tell_quiet();
            if screen != Screen::AppRunning {
                running.close(now);
            }
        }
        if hidden {
            self.hide(now);
        } else if let Some(running) = self.running.as_mut() {
            running.session.set_visible(true, now);
        }
    }

    /// Whether there is an app: from its launch until its end has been
    /// reported.
    pub(crate) fn app_open(&self) -> bool {
        self.running.is_some() || self.waiting.is_some()
    }

    /// Tells the app that it is hidden, without waiting for the next pass.
    pub(crate) fn hide(&mut self, now: Instant) {
        // The app hears first that Select is up.
        let released = self.input.blocked();
        self.act(released, now);
        if let Some(running) = self.running.as_mut() {
            // Also before a sleep, when no pass may follow.
            running.tell_quiet();
            running.session.set_visible(false, now);
        }
    }

    /// Reborn is about to end: asks the app to save and exit, without waiting.
    /// A thread sees to its end, so that Reborn's own saving neither waits for
    /// the app nor holds it up. If there can be no thread, the app is killed.
    pub(crate) fn shut_down(&mut self, powering_off: bool, now: Instant) -> Closing {
        let install = self.installer.stop();
        let Some(mut running) = self.running.take() else {
            return Closing { app: None, install };
        };
        running.close(now);
        let limit = if powering_off {
            POWER_OFF_LIMIT
        } else {
            STOP_LIMIT
        };
        let (name, until) = (running.name.clone(), now + limit);
        let desk = running.desk.take();
        let player = desk.and_then(|desk| desk.borrow_mut().finish());
        let session = running.session;
        let (over, end) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("app-close".to_owned())
            .spawn(move || {
                let reason = close_until(session, until);
                // Only now, as the app may still write. This frees the device.
                drop(player);
                // Nobody is listening if the limit has passed.
                let _ = over.send(reason);
            });
        let app = Some(LastApp { name, until, end });
        Closing { app, install }
    }

    /// Where this input goes while an app has the screen, or its button went
    /// down there. `None`: to Reborn's router, as without an app. Otherwise the
    /// app has had its part, and what is left for Reborn is returned.
    pub(crate) fn button(
        &mut self,
        ui: &Ui,
        m: &AppModel,
        input: NormalizedInput,
        now: Instant,
        last_activity: &mut Instant,
        full_speed: &mut dyn FnMut(),
    ) -> Option<Vec<Action>> {
        let has_screen = self.running.is_some() && m.screen == Screen::AppRunning;
        if !has_screen && !self.input.owns(input) {
            return None;
        }
        let routed = self
            .input
            .route(input, self.has_sound(), dialog_open(ui, m), m.screen_off);
        if routed.contains(&Routed::Reborn) {
            return None;
        }
        if !m.screen_off {
            *last_activity = now;
            full_speed();
        }
        let mut actions = self.act(routed, now);
        // The router does this for the buttons that are its own.
        let press = matches!(input, NormalizedInput::Press(_));
        if m.screen_off && press && ui.button_context(m).lights {
            actions.insert(0, Action::ScreenWake);
        }
        Some(actions)
    }

    /// A button of a car or Bluetooth headphones. Returns whether it was for an app.
    ///
    /// An app has one key for play and pause: what it does already is not asked of it, or
    /// a car's Pause would start it.
    pub(crate) fn remote(&mut self, request: RemoteAction, now: Instant) -> bool {
        let wanted = match request {
            RemoteAction::Play => Some(true),
            RemoteAction::Pause => Some(false),
            _ => None,
        };
        let desk = self.running.as_ref().and_then(|app| app.desk.as_ref());
        if desk.is_some_and(|desk| wanted == Some(desk.borrow().plays(now))) {
            return true;
        }
        let action = match request {
            RemoteAction::Play | RemoteAction::Pause | RemoteAction::Toggle => Action::PlayPause,
            RemoteAction::Next => Action::NextTrack,
            RemoteAction::Previous => Action::PreviousTrack,
        };
        self.media_action(action, now)
    }

    /// The same for an action that did not come from a button. An app that is
    /// starting or closing makes nothing of it, but it is not for the music.
    pub(crate) fn media_action(&mut self, action: Action, now: Instant) -> bool {
        let key = match action {
            Action::PlayPause => Key::PlayPause,
            Action::NextTrack => Key::Next,
            Action::PreviousTrack => Key::Previous,
            _ => return false,
        };
        let Some(app) = self.running.as_mut().filter(|app| app.desk.is_some()) else {
            return false;
        };
        app.press_key(key, now);
        true
    }

    /// Reborn's router has forgotten every button, and so do we.
    pub(crate) fn input_reset(&mut self, now: Instant) {
        let released = self.input.reset();
        self.act(released, now);
    }

    /// Gives the app its part. The music is left for Reborn, as the actions its
    /// own router has for these buttons.
    fn act(&mut self, routed: Vec<Routed>, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();
        for routed in routed {
            match (routed, self.running.as_mut()) {
                (Routed::Music(effect), _) => actions.extend(music(&effect)),
                (Routed::Key(key, down), Some(app)) => app.send_key(key, down, now),
                (Routed::Wheel(clicks), Some(app)) => {
                    app.used = now;
                    app.session.send_wheel(clicks, now);
                }
                (Routed::CloseApp, _) => self.close(now),
                _ => {}
            }
        }
        actions
    }

    /// `show`, then what the app has to say.
    pub(crate) fn tick(&mut self, screen: Screen, hidden: bool, now: Instant) -> Vec<Change> {
        self.show(screen, hidden, now);
        let sounding = self.sounding_at(now);
        let Some(running) = self.running.as_mut() else {
            return Vec::new();
        };
        if sounding {
            running.used = now;
            running.session.keep_alive(now);
        } else if now.saturating_duration_since(running.used) >= IDLE_LIMIT {
            // The session closes it now, and nobody may be listening.
            running.idle = true;
        }
        let mut changes = Vec::new();
        for event in running.session.poll(now) {
            match event {
                Event::Preparing => changes.push(Change::Preparing),
                Event::Frame => {
                    running.taken = Some(now);
                    running.unpainted = true;
                    changes.push(Change::Frame);
                }
                Event::Ended(reason) => {
                    let said = running.session.why().unwrap_or_default();
                    let unused = running.session.unused().map(|limit| {
                        let minutes = limit.as_secs() / 60;
                        format!("closed after {minutes} minutes without use, ")
                    });
                    let well = reason == Reason::Exited(0) && unused.is_none();
                    self.why = (!well).then(|| {
                        let unused = unused.unwrap_or_default();
                        format!("{}: {unused}{reason:?} {said}", running.name)
                            .trim_end()
                            .into()
                    });
                    let said = message(&running.name, reason).or(running.farewell.take());
                    changes.push(Change::Ended(said));
                }
            }
        }
        if let Some(why) = running.session.take_key_error() {
            self.key_trouble = Some((running.id.clone(), why));
        }
        if matches!(changes.last(), Some(Change::Ended(_))) {
            if let Some(desk) = running.desk.take() {
                // This frees the device. Reborn knows whether it sounded.
                drop(desk.borrow_mut().finish());
                self.leave = Some(!running.idle);
            }
            self.running = None;
            self.installer.app_ended();
            // The next app must not get the rest of a press.
            self.input.blocked();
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
        match request {
            AppsRequest::Refresh => self.refresh = true,
            AppsRequest::Launch(id) => {
                // Reborn goes through `launch_app`, which asks for the output.
                // This is the tests' way, without a `Runtime`.
                let change = match self.find(&id) {
                    Ok(app) if app.manifest.opens.is_some() => {
                        return self.show_documents(ui, m, &app);
                    }
                    Ok(app) => self.run(app, None, None, now),
                    Err(refused) => refused,
                };
                self.launched(ui, m, &id, &change, log);
            }
            AppsRequest::Open { id, document } => self.pick_document(ui, m, id, &document, log),
            AppsRequest::Close => self.close(now),
            AppsRequest::Install(file) => {
                if let Err(why) = self.installer.install(file.clone()) {
                    not_installed(ui, &file, &why, log);
                }
            }
            AppsRequest::Remove { id, state } => {
                if let Err(why) = self.installer.remove(id.clone(), state) {
                    not_removed(ui, &id, &why, log);
                }
            }
        }
    }

    /// Puts on the screen what came of a launch.
    fn launched(
        &mut self,
        ui: &mut Ui,
        m: &mut AppModel,
        id: &str,
        change: &Change,
        log: &Observer,
    ) {
        apply(ui, m, change);
        self.log_key_trouble(log);
        if let Change::Refused(message) = change {
            let fields = json!({"app": id, "why": self.why.take()});
            log.emit(
                Level::Warn,
                "core",
                "app_not_started",
                message,
                None,
                fields,
            );
        }
    }

    fn log_key_trouble(&mut self, log: &Observer) {
        if let Some((id, why)) = self.key_trouble.take() {
            let fields = json!({"app": id, "why": why});
            let message = "An app did not get its key";
            log.emit(Level::Warn, "core", "app_key", message, None, fields);
        }
    }

    /// Puts on the screen what the installer has done.
    fn installer_news(
        &mut self,
        ui: &mut Ui,
        m: &mut AppModel,
        now: Instant,
        log: &Observer,
    ) -> bool {
        let mut redraw = false;
        for news in self.installer.news() {
            match news {
                News::Glanced(None) => {}
                News::Waiting(files) | News::Glanced(Some(files)) => {
                    let unchecked = files.iter().any(|file| file.trust == Trust::Unchecked);
                    let again = unchecked && self.rechecks < RECHECKS;
                    self.recheck = again.then(|| now + RECHECK_AFTER);
                    let files = files.into_iter().map(waiting_row).collect();
                    redraw |= ui.set_waiting(m, files);
                }
                News::Installed { name, left_over } => {
                    ui.flash(format!("{name} installed"));
                    self.refresh = true;
                    redraw = true;
                    if let Some(error) = left_over {
                        let fields = json!({"app": name, "why": error.to_string()});
                        let message = "Old files of an app could not be removed";
                        log.emit(Level::Warn, "core", "app_left_over", message, None, fields);
                    }
                }
                News::Failed { file, why } => {
                    not_installed(ui, &file, &why, log);
                    // A file that has gone leaves the list.
                    self.refresh |= !file.exists();
                    redraw = true;
                }
                News::Removed(id) => {
                    // Its row is there until the list is read again, below.
                    let app = ui.apps.list.iter().find(|app| app.id == id);
                    let name = app.map_or(id, |app| app.name.clone());
                    ui.flash(format!("{name} removed"));
                    self.refresh = true;
                    redraw = true;
                }
                News::Earlier(outcome) => {
                    app_installer::log_earlier(&outcome, log);
                    self.refresh = true;
                }
                News::NotRemoved { id, why } => {
                    not_removed(ui, &id, &why, log);
                    // Part of it may have gone.
                    self.refresh = true;
                    redraw = true;
                }
            }
        }
        redraw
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
        let mut redraw = self.documents_pass(ui, m, now);
        self.card_pass(m, now, log);
        let hidden = m.screen_off || dialog_open(ui, m);
        if self
            .running
            .as_ref()
            .is_some_and(|app| !app.rest(now).is_zero())
        {
            self.show(m.screen, hidden, now);
        } else {
            for change in self.tick(m.screen, hidden, now) {
                apply(ui, m, &change);
                redraw = true;
                if matches!(change, Change::Ended(_)) {
                    self.ended(ui, paint.as_mut(), log);
                }
            }
            self.log_key_trouble(log);
        }
        redraw |= self.paint(m, now, paint.as_mut(), log);
        // In the dark nobody would see what is said: it waits for the light.
        if !m.screen_off {
            redraw |= self.installer_news(ui, m, now, log);
        }
        if ui.apps.installing.as_ref() != self.installer.installing() {
            ui.apps.installing = self.installer.installing().cloned();
            redraw = true;
        }
        if ui.apps.removing.as_ref() != self.installer.removing() {
            ui.apps.removing = self.installer.removing().cloned();
            redraw = true;
        }
        // After an end, which asks for it too.
        if std::mem::take(&mut ui.apps.refresh_wanted) | std::mem::take(&mut self.refresh) {
            redraw |= ui.set_apps(m, self.rows());
            self.look = true;
        }
        if self.look && !self.unmounting {
            self.look = false;
            self.installer.look();
            (self.recheck, self.rechecks) = (None, 0);
            redraw |= self.list_documents(ui, m);
        }
        self.look_again_if_due(ui, m, now);
        redraw
    }

    /// Looks by itself for files that have come or gone, as over USB, and for one
    /// that could not be checked, only while the Apps screen is there to show it.
    /// Home needs only the first file, which brings its Apps row. In the dark it
    /// waits for the light. No pass is asked for: the lit loop makes them anyway.
    fn look_again_if_due(&mut self, ui: &Ui, m: &AppModel, now: Instant) {
        let home = m.screen == Screen::Home && !ui.apps.any();
        if m.screen != Screen::Apps && !home {
            // The next visit looks.
            (self.recheck, self.glance) = (None, None);
            return;
        }
        // After the dark the light shows them at once.
        let wait = [GLANCE_EVERY, Duration::ZERO][usize::from(m.screen_off)];
        let glance = *self.glance.get_or_insert(now + wait);
        if m.screen_off || self.unmounting {
            return;
        }
        if self.recheck.is_some_and(|due| now >= due) {
            self.recheck = None;
            self.rechecks += 1;
            self.installer.look();
        } else if now >= glance {
            self.glance = Some(now + GLANCE_EVERY);
            self.installer.glance();
        }
    }

    fn ended(&mut self, ui: &Ui, paint: Option<&mut Paint>, log: &Observer) {
        self.refresh = true;
        if let Some(why) = self.why.take() {
            let fields = json!({ "why": why });
            log.emit(
                Level::Warn,
                "core",
                "app_ended",
                "An app ended",
                None,
                fields,
            );
        }
        // With a film on the screen the texture is the film's.
        if let Some(paint) = paint.filter(|_| ui.video.width == 0) {
            let _ = paint(None);
        }
    }

    /// Whether an app runs that may play sound.
    pub(crate) fn has_sound(&self) -> bool {
        self.running.as_ref().is_some_and(|app| app.desk.is_some())
    }

    /// What a car or headphones are told while the media buttons are an app's.
    pub(crate) fn for_car(&self, now: Instant) -> Option<View> {
        let app = self.running.as_ref()?;
        let plays = app.desk.as_ref()?.borrow().plays(now);
        Some(View::other(&app.name, plays))
    }

    /// Whether an app can be heard, which keeps the player awake as music does.
    pub(crate) fn sounding(&self) -> bool {
        self.sounding_at(Instant::now())
    }

    fn sounding_at(&self, now: Instant) -> bool {
        self.running.as_ref().is_some_and(|app| app.sounding(now))
    }

    /// For tests: as the app's output gives up a Bluetooth stream.
    #[cfg(test)]
    pub(crate) fn stop_output(&self) -> Option<()> {
        let desk = self.running.as_ref()?.desk.as_ref()?.borrow();
        desk.player.as_ref()?.stop_output()
    }

    /// For tests: as after the app's sound has failed.
    #[cfg(test)]
    pub(crate) fn set_quieted(&mut self, quieted: bool) {
        let desk = self.running.as_ref().and_then(|app| app.desk.as_ref());
        desk.unwrap().borrow_mut().quieted = quieted;
    }

    /// Whether an app with sound has had a media button since the last time.
    fn media_pressed(&mut self) -> bool {
        let running = self.running.as_mut();
        running.is_some_and(|app| std::mem::take(&mut app.media))
    }

    /// Whether this is of a media button and does nothing now: what the app
    /// has no key for, and the release of a button that went down before it
    /// came. Without this some would still move the paused music.
    pub(crate) fn drops(&self, effect: &Effect) -> bool {
        use Effect::{NextTrack, PreviousTrack, Seek, SeekTo, TogglePlayback};
        let media = matches!(
            effect,
            TogglePlayback | NextTrack | PreviousTrack | Seek(_) | SeekTo(_)
        );
        media && self.has_sound()
    }

    /// Whether `play` has a stream to start, for which it needs `Output::start`.
    pub(crate) fn sound_waits(&self) -> bool {
        let desk = self.running.as_ref().and_then(|app| app.desk.as_ref());
        desk.is_some_and(|desk| {
            let desk = desk.borrow();
            desk.player.as_ref().is_some_and(AppPlayer::waiting)
        })
    }

    /// Plays the app's sound, in every pass. If it cannot be played, the owner
    /// is told once and the app is quiet until the next key. Returns whether to
    /// draw again.
    pub(crate) fn play(&mut self, ui: &mut Ui, output: Output, now: Instant) -> bool {
        let Some(running) = self.running.as_mut() else {
            return false;
        };
        let Some(desk) = running.desk.as_ref() else {
            return false;
        };
        let log = output.log;
        let played = desk
            .borrow_mut()
            .player
            .as_mut()
            .map(|p| p.tick(now, output).map_err(|e| (e, p.output_stopped())));
        let Some(Err((error, stopped))) = played else {
            return false;
        };
        running.quiet(now);
        ui.flash(if stopped {
            // No fault of the app: it waits for Play, as music does.
            error.clone()
        } else {
            format!("{} has no sound: {error}", running.name)
        });
        let (message, fields) = ("An app's sound failed", json!({"why": error}));
        log.emit(Level::Warn, "audio", "app_sound", message, None, fields);
        true
    }

    /// Uploads the newest picture if the renderer lacks it and it can be seen.
    fn paint(
        &mut self,
        m: &AppModel,
        now: Instant,
        paint: Option<&mut Paint>,
        log: &Observer,
    ) -> bool {
        let (Some(running), Some(paint)) = (self.running.as_mut(), paint) else {
            return false;
        };
        let seen = m.screen == Screen::AppRunning && !m.screen_off;
        if !seen || !running.unpainted || running.broken {
            return false;
        }
        running.unpainted = false;
        if let Err(error) = paint(Some(self.frame())) {
            if let Some(running) = self.running.as_mut() {
                running.broken = true;
            }
            self.close(now);
            let (message, fields) = ("An app's picture failed", json!({ "why": error }));
            log.emit(
                Level::Error,
                "graphics",
                "app_picture",
                message,
                None,
                fields,
            );
        }
        true
    }

    /// The renderer lost the app's picture: the next `pass` uploads it again.
    pub(crate) fn picture_lost(&mut self) {
        if let Some(running) = self.running.as_mut() {
            running.unpainted = !running.session.frame().is_empty();
        }
    }

    /// What the main loop waits for, given how long it would wait without an app:
    /// the app's news too, unless it is too soon for its next picture.
    pub(crate) fn wait(
        &self,
        interval: Duration,
        now: Instant,
    ) -> (Duration, Option<BorrowedFd<'_>>) {
        let Some(running) = &self.running else {
            return (interval, self.documents.fd());
        };
        let starting = running.desk.as_ref().is_some_and(|desk| {
            let desk = desk.borrow();
            desk.player.as_ref().is_some_and(AppPlayer::starting)
        });
        let interval = if starting {
            interval.min(STARTING_POLL)
        } else {
            interval
        };
        let card = running.card.as_ref().filter(|_| !running.closing);
        let interval = card
            .and_then(|card| card.rest(now))
            .map_or(interval, |rest| interval.min(rest));
        let near = self.near.as_ref().and_then(|near| near.rest(now));
        let interval = near.map_or(interval, |rest| interval.min(rest));
        let rest = running.rest(now);
        if rest.is_zero() {
            (interval, Some(running.session.fd()))
        } else {
            (interval.min(rest), None)
        }
    }

    fn rows(&self) -> Vec<AppRow> {
        let row = |app: Installed| AppRow {
            id: app.manifest.id,
            name: app.manifest.name,
            version: app.manifest.version,
        };
        catalog::installed(&self.root)
            .into_iter()
            .map(row)
            .collect()
    }
}

/// An app that is closing while Reborn saves and ends, and an install or a
/// removal that is cut off.
#[must_use = "the app is given its time by `wait`"]
pub(crate) struct Closing {
    app: Option<LastApp>,
    install: Option<LastJob>,
}

struct LastApp {
    name: String,
    /// When it is killed.
    until: Instant,
    /// Why it is over, once it is. `None`: it was killed at `until`.
    end: Receiver<Option<Reason>>,
}

impl Closing {
    /// Waits until the app is over, or its time is. Reborn's log says which.
    pub(crate) fn wait(self, log: &Observer) {
        if let Some(app) = self.app {
            app.wait(log);
        }
        // Not waited for, so that it is told as late as possible.
        if let Some(install) = self.install {
            install.log(log);
        }
    }
}

impl LastApp {
    fn wait(self, log: &Observer) {
        let limit = self.until + REAP_LIMIT;
        let rest = limit.saturating_duration_since(Instant::now());
        let end = self.end.recv_timeout(rest).ok().flatten();
        let fields = json!({"app": self.name, "end": end.map(|end| format!("{end:?}"))});
        if end == Some(Reason::Exited(0)) {
            let message = "The app closed before Reborn ended";
            log.emit(Level::Info, "core", "app_closed", message, None, fields);
        } else {
            let message = "The app did not close in time, or not well";
            log.emit(Level::Warn, "core", "app_ended", message, None, fields);
        }
    }
}

/// Polls the app until it is over. At `until` it is killed, as it is whenever
/// its session is dropped.
fn close_until(mut session: Session, until: Instant) -> Option<Reason> {
    loop {
        let now = Instant::now();
        for event in session.poll(now) {
            if let Event::Ended(reason) = event {
                return Some(reason);
            }
        }
        if now >= until {
            return None;
        }
        thread::sleep(CLOSING_POLL.min(until - now));
    }
}

/// The hooks in Reborn's own files.
impl Runtime {
    pub(crate) fn mogrix_apps_request(&mut self, request: AppsRequest) {
        if let AppsRequest::Launch(id) = request {
            self.launch_app(&id, None);
        } else {
            let (ui, m) = (&mut self.ui, &mut self.model);
            self.apps.request(ui, m, request, Instant::now(), &self.log);
        }
        self.settle_guest();
    }

    /// An app that has sound first asks for the output, and starts in the pass
    /// after it was let in. A refusal that is known before that leaves the music
    /// alone. One that opens documents is started with one, or they are listed.
    pub(crate) fn launch_app(&mut self, id: &str, document: Option<Handed>) {
        let change = match self.apps.find(id) {
            Err(refused) => refused,
            Ok(app) if document.is_none() && app.manifest.opens.is_some() => {
                let (ui, m) = (&mut self.ui, &mut self.model);
                return self.apps.show_documents(ui, m, &app);
            }
            Ok(app) if !app.manifest.sound => self.apps.run(app, document, None, Instant::now()),
            Ok(app) => {
                let name = app.manifest.name.clone();
                let guest = self.apps.ask(app, document, self.music_active());
                match self.listening.sound.enter(Box::new(guest)) {
                    Ok(()) => return,
                    Err(why) => self.apps.turned_away(&name, why),
                }
            }
        };
        let (ui, m) = (&mut self.ui, &mut self.model);
        self.apps.launched(ui, m, id, &change, &self.log);
    }

    fn start_admitted_app(&mut self) {
        // A sleep that was prepared since: it starts after the wake.
        if self.sleep_prepared {
            return;
        }
        let Some((waiting, answer)) = self.apps.answered() else {
            return;
        };
        let manifest = &waiting.app.manifest;
        let (id, name) = (manifest.id.clone(), manifest.name.clone());
        let change = match answer {
            Ok(()) => {
                let (document, desk) = (waiting.document, Some(waiting.desk));
                self.apps.run(waiting.app, document, desk, Instant::now())
            }
            Err(why) => self.apps.turned_away(&name, why),
        };
        let (ui, m) = (&mut self.ui, &mut self.model);
        self.apps.launched(ui, m, &id, &change, &self.log);
        if waiting.played && matches!(change, Change::Started(_)) {
            self.ui.flash(format!("Music paused for {name}"));
        }
        self.dirty.mark_render();
    }

    /// Tells `rt.listening.sound` that our guest is gone, when it is.
    pub(crate) fn settle_guest(&mut self) {
        if let Some(resume) = self.apps.leave.take() {
            self.listening.sound.leave(resume);
        }
    }

    /// Reborn's actions for a button that went down in an app. `None`: this
    /// input is for Reborn's own router.
    pub(crate) fn app_input(&mut self, input: NormalizedInput) -> Option<Vec<Action>> {
        let (ui, m, now) = (&self.ui, &self.model, Instant::now());
        let (activity, hints) = (&mut self.last_activity, &mut self.interaction_hints);
        let mut full_speed = || hints.interactive();
        self.apps
            .button(ui, m, input, now, activity, &mut full_speed)
    }

    /// Whether this button of Bluetooth headphones was for an app.
    pub(crate) fn app_remote(&mut self, request: RemoteAction) -> bool {
        self.app_can_hear() && (self.app_rung() || self.apps.remote(request, Instant::now()))
    }

    /// The same for an action from the control socket.
    pub(crate) fn app_action(&mut self, action: Action) -> bool {
        self.app_can_hear() && (self.app_rung() || self.apps.media_action(action, Instant::now()))
    }

    /// The timer or an alarm rings over an app with sound: a key now is neither the app's, which would
    /// open the device under the tone, nor the music's.
    fn app_rung(&self) -> bool {
        self.ui.timer_rings() && self.apps.has_sound()
    }

    /// Not once sleep is prepared: the app would open the device again.
    fn app_can_hear(&self) -> bool {
        !self.sleep_prepared
    }

    pub(crate) fn apps_pass(&mut self) {
        self.start_picked();
        self.start_admitted_app();
        self.apps.unmounting = self.storage_goes();
        self.apps.repairing = self.card_repairs();
        let (ui, m, now) = (&mut self.ui, &mut self.model, Instant::now());
        let mut paint = self.graphics.as_mut().map(|graphics| {
            |picture: Option<&[u8]>| match picture {
                Some(rgba) => graphics.video(rgba, PICTURE.0, PICTURE.1),
                None => {
                    graphics.forget_video();
                    Ok(())
                }
            }
        });
        let paint = paint.as_mut().map(|paint| paint as Paint);
        if self.apps.pass(ui, m, now, paint, &self.log) {
            self.dirty.mark_render();
        }
        self.app_near_pass(now);
        if self.apps.media_pressed() {
            self.app_needs_wifi(now);
        }
        if self.apps.has_sound() {
            self.app_sound_pass(now);
        } else {
            self.apps.waits = false;
        }
        self.settle_guest();
    }

    /// Hands the app's sound what `load` would play music with.
    fn app_sound_pass(&mut self, now: Instant) {
        let waits = self.app_waits_for_headphones();
        // A tone or an alarm's song may still have the device, also once its alert is closed.
        let tone = self.listening.ring.is_some() || self.listening.alarm.rings.is_some();
        let free = !waits && !tone;
        let start = (free && self.apps.sound_waits()).then(|| {
            // The output may have changed since music last played, as in `load`.
            self.sync_bt_volume();
            self.follow_output_eq();
            self.app_sound_pcm()
        });
        if let Some(Err(error)) = &start {
            // As `fail` for music: nobody saw them go.
            if selected_peer_gone(&self.model.output, &self.bt_state, error) {
                return self.bluetooth_peer_lost("paused_after_failed_start");
            }
        }
        let (log, root) = (&self.log, self.root.as_path());
        let outlet: &dyn Outlet = &Device { log, root };
        #[cfg(test)]
        let pretend = self.apps.outlet.clone();
        #[cfg(test)]
        let outlet = pretend.as_deref().unwrap_or(outlet);
        let output = Output {
            output: &self.model.output,
            speaker: self.speaker_route(),
            volume: self.app_volume(),
            settings: &self.model.settings,
            start,
            loaded: &mut self.listening.loaded_dsp,
            outlet,
            log,
        };
        if self.apps.play(&mut self.ui, output, now) {
            self.dirty.mark_render();
        }
    }

    /// `wait_for_lost_peer` for an app: after a key its sound waits for the
    /// headphones that dropped out, and is given up when that is.
    fn app_waits_for_headphones(&mut self) -> bool {
        let pressed = |rt: &Runtime| {
            rt.listening
                .lost_peer
                .as_ref()
                .is_some_and(|l| l.play.is_some())
        };
        if self.apps.sound_waits() && !pressed(self) {
            self.wait_for_lost_peer();
        }
        let waits = pressed(self) && self.awaits_lost_peer();
        self.apps.waits = waits;
        waits
    }

    /// A media button for an app in the dark: Wi-Fi comes back as when the
    /// screen lights, and stays as long as after that.
    fn app_needs_wifi(&mut self, now: Instant) {
        self.wifi_glance = false;
        if let Some(since) = self.dark_since.as_mut() {
            *since = now;
            self.wifi_idle_restore();
        }
    }

    /// `sink_volume` for an app, which the sleep timer fades out as music.
    fn app_volume(&self) -> u8 {
        let until = self.model.sleep_timer.and_then(|timer| timer.until);
        let left = until.map_or(Duration::MAX, |until| {
            until.saturating_duration_since(Instant::now())
        });
        sleep_timer::faded(self.sink_volume(), left)
    }

    fn app_sound_pcm(&self) -> Result<Option<BluetoothPcm>, String> {
        match &self.model.output {
            AudioOutput::Bluetooth(address) => self.bt_state.playback_pcm(address).map(Some),
            AudioOutput::Wired => Ok(None),
        }
    }
}

/// An output change that failed puts back the model from before it. An app that
/// started or ended meanwhile did so all the same.
pub(crate) fn keep_app_screen(live: &mut AppModel, previous: &mut AppModel) {
    if [live.screen, previous.screen].contains(&Screen::AppRunning) {
        previous.screen = live.screen;
        previous.navigation = std::mem::take(&mut live.navigation);
    }
}

/// Whether something of Reborn's is open that takes the buttons.
pub(crate) fn dialog_open(ui: &Ui, m: &AppModel) -> bool {
    m.navigation.modal.is_some()
        || ui.alert.is_some()
        || ui.pairing.is_some()
        || ui.keyboard.is_some()
        || ui.lock_page_shows()
}

/// The action that Reborn's router has for this effect of a music button.
fn music(effect: &Effect) -> Option<Action> {
    Some(match effect {
        Effect::TogglePlayback => Action::PlayPause,
        Effect::NextTrack => Action::NextTrack,
        Effect::PreviousTrack => Action::PreviousTrack,
        Effect::Seek(1) => Action::SeekForward,
        Effect::Seek(-1) => Action::SeekBackward,
        _ => return None,
    })
}

/// Says that nothing was installed. The log has the reason in full.
fn not_installed(ui: &mut Ui, file: &Path, why: &Failure, log: &Observer) {
    let message = why.message();
    ui.flash(message);
    let fields = json!({"file": file.to_string_lossy(), "why": why.to_string()});
    log.emit(
        Level::Warn,
        "core",
        "app_not_installed",
        message,
        None,
        fields,
    );
}

/// The same for an app that was to be removed.
fn not_removed(ui: &mut Ui, id: &str, why: &Failure, log: &Observer) {
    let message = why.remove_message();
    ui.flash(message);
    let fields = json!({"app": id, "why": why.to_string()});
    log.emit(
        Level::Warn,
        "core",
        "app_not_removed",
        message,
        None,
        fields,
    );
}

fn waiting_row(file: Waiting) -> WaitingRow {
    let name = file.name();
    let fit = match file.trust {
        Trust::Trusted(_) => Fit::Good,
        Trust::Untrusted => Fit::NotSigned,
        Trust::Unreadable => Fit::Unreadable,
        Trust::Unchecked => Fit::Unchecked,
        Trust::Newer => Fit::Newer,
        Trust::Unfit => Fit::Unfit,
    };
    let (may, id, version) = match file.trust {
        Trust::Trusted(manifest) => (manifest.may(), manifest.id, manifest.version),
        _ => Default::default(),
    };
    WaitingRow {
        path: file.path,
        fit,
        id,
        name,
        version,
        size: file.size,
        may,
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
        Reason::NoLauncher => Some(NO_START.into()),
        Reason::Refused(reason) => Some(refusal(name, reason)),
        _ => Some(stopped(name)),
    }
}

fn stopped(name: &str) -> String {
    format!("{name} stopped unexpectedly")
}

/// What to say when the launcher refuses to start an app.
fn refusal(name: &str, reason: wire::Reason) -> String {
    use wire::Reason as R;
    match reason {
        // Another player's launcher, or one that is too busy to be asked.
        R::NotThePlayer | R::Silent | R::Version => NO_START.into(),
        R::Busy | R::Leftovers => STILL_CLOSING.into(),
        R::NoSuchApp => NOT_INSTALLED.into(),
        R::Updating => format!("{name} is being updated"),
        // It ran until then.
        R::SecondMessage => stopped(name),
        // The last ones are of installing and removing, and never come here.
        R::BadRequest
        | R::BadFiles
        | R::NotInManifest
        | R::Failed
        | R::AppRunning
        | R::Underway
        | R::NoKey
        | R::NotSigned
        | R::Damaged
        | R::BadPackage
        | R::NoSpace { .. }
        | R::DiskFull
        | R::Stopped => did_not_start(name),
    }
}

/// For tests elsewhere that write or start a program.
#[cfg(test)]
pub(crate) fn starting() -> std::sync::MutexGuard<'static, ()> {
    tests::starting()
}

#[cfg(test)]
#[path = "app_manager_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "app_keyfile_tests.rs"]
mod keyfile_tests;

#[cfg(test)]
#[path = "app_documents_tests.rs"]
mod documents_tests;

#[cfg(test)]
#[path = "app_files_tests.rs"]
mod files_tests;

#[cfg(test)]
#[path = "app_near_tests.rs"]
mod app_near_tests;

#[cfg(test)]
#[path = "app_loop_tests.rs"]
mod loop_tests;

#[cfg(test)]
#[path = "app_buttons_tests.rs"]
mod buttons_tests;

#[cfg(test)]
#[path = "app_life_tests.rs"]
mod life_tests;

#[cfg(test)]
#[path = "app_sound_life_tests.rs"]
mod sound_life_tests;

#[cfg(test)]
#[path = "app_sound_awake_tests.rs"]
mod sound_awake_tests;

#[cfg(test)]
#[path = "app_sound_output_tests.rs"]
mod sound_output_tests;

// Named so that `cargo test app_installer` finds them. Here, for `tests`' helpers.
#[cfg(test)]
#[path = "app_installer_tests.rs"]
mod app_installer_tests;

// The same for `cargo test app_journey`.
#[cfg(test)]
#[path = "app_journey_tests.rs"]
mod app_journey_tests;

#[cfg(test)]
#[path = "app_party_tests.rs"]
mod app_party_tests;

#[cfg(test)]
#[path = "app_guest_tests.rs"]
mod guest_tests;

#[cfg(test)]
#[path = "app_launcher_tests.rs"]
mod launcher_tests;
