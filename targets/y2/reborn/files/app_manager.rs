//! The running app: starting it, watching it and saying how it ended (mogrix).
//!
//! The manager never touches playback. It returns `Change`s, which `apply` puts
//! on the screen. Reborn's music makes way for an app that has sound in the
//! hooks at the end.
use crate::app_input::{AppInput, Routed};
use crate::app_installer::{self, Failure, Installer, LastJob, News, Places};
use crate::app_party::{AppParty, Stage, Voice};
use crate::app_sound::{AppPlayer, AppSound, Device, Outlet, Output};
use crate::outputs::selected_peer_gone;
use crate::{sleep_timer, Runtime, HEADPHONES_LOST};
use mogrix_apphost::catalog::{self, Installed};
use mogrix_apphost::fsys;
use mogrix_apphost::inbox::{Trust, Waiting, STORAGE};
use mogrix_apphost::session::{Event, Key, Reason, Session};
use mogrix_apphost::spawn::{SpawnSpec, User};
use reborn_core::{
    Action, AppModel, AppsRequest, AudioOutput, BluetoothPcm, Effect, HpLevel, NormalizedInput,
    PlaybackState, Screen,
};
use reborn_observability::{Level, Observer};
use reborn_platform::avrcp::RemoteAction;
use reborn_ui::{AppRow, Ui, WaitingRow};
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
/// How the refusal of music begins, which is said as it is.
pub(crate) const MUSIC_OFF: &str = "Music stays paused";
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
    /// The sound of an app that has some. Before the session, so that it stops
    /// first.
    sound: Option<AppPlayer>,
    /// What Reborn's parties hear of it.
    voice: Arc<Voice>,
    session: Session,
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
    /// Its sound has been stopped, until the next key.
    quieted: bool,
    /// Where its sound went in the last pass. `None`: nowhere yet, or its
    /// headphones have gone since.
    route: Option<Route>,
    /// The owner has chosen an output since then.
    chosen: bool,
    /// It has had a media button since then.
    media: bool,
    /// The app has been asked to exit: it gets no more keys.
    closing: bool,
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
        if let Some(sound) = self.sound.as_mut().filter(|_| down) {
            // The rest of a song that is skipped is not to be heard. Play/Pause
            // leaves what waits: it would be missing when the app goes on.
            if drawn && matches!(key, Key::Next | Key::Previous) {
                sound.quiet(now);
            }
            // Before the app has the key, or the start of its answer could be lost.
            sound.key();
            self.quieted = false;
            self.tell_party();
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
        if let Some(sound) = self.sound.as_mut() {
            sound.quiet(now);
        }
        self.quieted = true;
        self.tell_party();
        self.session.quiet();
    }

    /// To follow every change of `quieted` and `closing`.
    fn tell_party(&self) {
        self.voice.hush(self.closing || self.quieted);
    }

    /// Lets go of the output, so that what the app writes next goes to the new
    /// one. What waited for the old one is dropped.
    fn open_again(&mut self, now: Instant) {
        if let Some(sound) = self.sound.as_mut() {
            // If it is late, the next start says so.
            let _ = sound.release(now);
            if !self.quieted {
                sound.key();
            }
        }
    }

    /// Whether the app can be heard. One that is closing does not count: it is
    /// not to hold off what the owner does next.
    fn sounding(&self, now: Instant) -> bool {
        let sound = self.sound.as_ref();
        !self.closing && !self.quieted && sound.is_some_and(|sound| sound.sounding(now))
    }

    /// Asks the app to save and exit, with no button down.
    fn close(&mut self, now: Instant) {
        for key in std::mem::take(&mut self.held) {
            self.session.send_key(key, false, now);
        }
        self.closing = true;
        self.tell_party();
        self.session.close(now);
    }
}

/// Where sound goes, as far as another place needs the output opened again.
#[derive(Clone, PartialEq)]
struct Route {
    output: AudioOutput,
    speaker: bool,
    /// The level of the jack and the speaker, which the amplifier takes only
    /// when it powers up.
    level: Option<HpLevel>,
    /// Which stream of the Bluetooth headphones, if there is one now.
    transport: Option<u64>,
}

/// Music that was paused for an app.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Interrupted {
    /// When, as `Runtime::paused_at` has it.
    at: Option<Instant>,
    /// It played on the speaker.
    speaker: bool,
}

/// At most one app at a time.
pub(crate) struct AppManager {
    root: PathBuf,
    /// Who apps run as on the player. `None` in tests and headless.
    user: Option<User>,
    running: Option<Running>,
    /// The buttons that went down in an app.
    input: AppInput,
    installer: Installer,
    /// What our party is told of the running app.
    stage: Rc<Stage>,
    /// The installed apps are to be read again.
    refresh: bool,
    /// Why the last app did not start or did not end well, for the log.
    why: Option<String>,
    /// What goes on after the app, unless that makes a sound.
    interrupted: Option<Interrupted>,
    /// The app that waits to be let in. None does yet.
    #[allow(dead_code)] // So far only tests ask.
    waiting: Option<()>,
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
            ("/data/apps".into(), user, key, storage)
        };
        let mut apps = Self::new(root.clone(), user);
        apps.installer = Installer::new(Places::new(root, key, storage));
        apps
    }

    /// One that knows of no storage to find `.run` files in.
    pub(crate) fn new(root: PathBuf, user: Option<User>) -> Self {
        let key = app_installer::KEY.into();
        AppManager {
            installer: Installer::new(Places::new(root.clone(), key, Vec::new())),
            root,
            user,
            running: None,
            input: AppInput::default(),
            stage: Rc::default(),
            refresh: true,
            why: None,
            interrupted: None,
            waiting: None,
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
            Ok(app) => self.run(app, now),
            Err(refused) => refused,
        }
    }

    /// The app of this id, if it can be started now. It is the installer's no
    /// more: `run` or `give_back` is to follow.
    fn find(&mut self, id: &str) -> Result<Installed, Change> {
        if self.running.is_some() {
            return Err(Change::Refused("Another app is still closing".into()));
        }
        // Asked first, or the installer could take the app after it was found.
        let free = self.installer.app_starts(id);
        let mut apps = catalog::installed(&self.root).into_iter();
        let Some(app) = apps.find(|app| app.manifest.id == id) else {
            if free {
                self.installer.app_ended();
            }
            return Err(Change::Refused("That app is not installed".into()));
        };
        if !free {
            let name = app.manifest.name;
            let removing = self.installer.removing().is_some_and(|gone| gone == id);
            let what = if removing { "removed" } else { "updated" };
            return Err(Change::Refused(format!("{name} is being {what}")));
        }
        Ok(app)
    }

    /// The app that `find` gave is not started after all.
    fn give_back(&mut self) {
        self.installer.app_ended();
    }

    fn run(&mut self, app: Installed, now: Instant) -> Change {
        let name = app.manifest.name.clone();
        match self.start(app, now) {
            Ok((session, sound)) => {
                let voice = Voice::new(sound.as_ref().map(AppPlayer::ear));
                *self.stage.voice.borrow_mut() = Arc::downgrade(&voice);
                self.running = Some(Running {
                    name: name.clone(),
                    sound,
                    voice,
                    session,
                    taken: None,
                    unpainted: false,
                    broken: false,
                    held: Vec::new(),
                    used: now,
                    quieted: false,
                    route: None,
                    chosen: false,
                    media: false,
                    closing: false,
                });
                Change::Started(name)
            }
            Err(error) => {
                self.give_back();
                self.why = Some(error.to_string());
                Change::Refused(did_not_start(&name))
            }
        }
    }

    fn start(&self, app: Installed, now: Instant) -> io::Result<(Session, Option<AppPlayer>)> {
        let mut session = Session::start(self.spec(app)?, now)?;
        let sound = session.take_sound().map(AppSound::start).transpose()?;
        Ok((session, sound.map(AppPlayer::new)))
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

    /// Asks the app to save and exit. `tick` reports its end.
    pub(crate) fn close(&mut self, now: Instant) {
        if let Some(running) = self.running.as_mut() {
            running.close(now);
        }
    }

    /// Tells the app what is on the screen. It is `hidden` while the screen is
    /// off or a dialog is open, and closed once another screen has its place.
    fn show(&mut self, screen: Screen, hidden: bool, now: Instant) {
        if let Some(running) = self.running.as_mut() {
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

    /// Whether there is an app, which there is until its end has been reported.
    pub(crate) fn app_open(&self) -> bool {
        self.running.is_some()
    }

    /// Tells the app that it is hidden, without waiting for the next pass.
    pub(crate) fn hide(&mut self, now: Instant) {
        // The app hears first that Select is up.
        let released = self.input.blocked();
        self.act(released, now);
        if let Some(running) = self.running.as_mut() {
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
        let (over, end) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("app-close".to_owned())
            .spawn(move || {
                let reason = close_until(running, until);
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
        Some(self.act(routed, now))
    }

    /// A button of Bluetooth headphones, which see Reborn's paused music and so
    /// may ask for either of Play and Pause. Returns whether it was for an app.
    pub(crate) fn remote(&mut self, request: RemoteAction, now: Instant) -> bool {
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
        let Some(app) = self.running.as_mut().filter(|app| app.sound.is_some()) else {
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
            self.interrupted = None;
        }
        let mut changes = Vec::new();
        for event in running.session.poll(now) {
            match event {
                Event::Frame => {
                    running.taken = Some(now);
                    running.unpainted = true;
                    changes.push(Change::Frame);
                }
                Event::Ended(reason) => {
                    self.why = (reason != Reason::Exited(0))
                        .then(|| format!("{}: {reason:?}", running.name));
                    changes.push(Change::Ended(message(&running.name, reason)));
                }
            }
        }
        if matches!(changes.last(), Some(Change::Ended(_))) {
            if running.sound.as_ref().is_some_and(AppPlayer::ever_sounded) {
                self.interrupted = None;
            }
            // This frees the device.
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
                let change = match self.find(&id) {
                    Ok(app) => self.run(app, now),
                    Err(refused) => refused,
                };
                self.launched(ui, m, &id, &change, log);
            }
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

    /// Puts on the screen what the installer has done.
    fn installer_news(&mut self, ui: &mut Ui, m: &mut AppModel, log: &Observer) -> bool {
        let mut redraw = false;
        for news in self.installer.news() {
            match news {
                News::Waiting(files) => {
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
        let mut redraw = false;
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
        }
        redraw |= self.paint(m, now, paint.as_mut(), log);
        // In the dark nobody would see what is said: it waits for the light.
        if !m.screen_off {
            redraw |= self.installer_news(ui, m, log);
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
            self.installer.look();
        }
        redraw
    }

    fn ended(&mut self, ui: &Ui, paint: Option<&mut Paint>, log: &Observer) {
        self.refresh = true;
        if let Some(why) = self.why.take() {
            let fields = json!({ "why": why });
            log.emit(
                Level::Warn,
                "core",
                "app_ended",
                "An app did not end well",
                None,
                fields,
            );
        }
        // With a film on the screen the texture is the film's.
        if let Some(paint) = paint.filter(|_| ui.video.width == 0) {
            let _ = paint(None);
        }
    }

    /// Whether an app is open that may play sound.
    pub(crate) fn has_sound(&self) -> bool {
        self.running.as_ref().is_some_and(|app| app.sound.is_some())
    }

    /// Whether an app can be heard, which keeps the player awake as music does.
    pub(crate) fn sounding(&self) -> bool {
        self.sounding_at(Instant::now())
    }

    fn sounding_at(&self, now: Instant) -> bool {
        #[cfg(test)]
        let now = now + self.stage.later.get();
        self.running.as_ref().is_some_and(|app| app.sounding(now))
    }

    /// When the app last made a sound.
    fn last_sound(&self) -> Option<Instant> {
        let sound = self.running.as_ref()?.sound.as_ref()?;
        #[cfg(test)]
        return sound.last_sound()?.checked_sub(self.stage.later.get());
        #[cfg(not(test))]
        sound.last_sound()
    }

    /// The owner has chosen an output, which the app follows, also out loud.
    pub(crate) fn output_chosen(&mut self) {
        if let Some(running) = self.running.as_mut() {
            running.chosen = true;
        }
    }

    /// For tests: as after the app's sound has failed.
    #[cfg(test)]
    pub(crate) fn set_quieted(&mut self, quieted: bool) {
        self.running.as_mut().unwrap().quieted = quieted;
    }

    /// Whether an app with sound has had a media button since the last time.
    fn media_pressed(&mut self) -> bool {
        let running = self.running.as_mut();
        running.is_some_and(|app| std::mem::take(&mut app.media))
    }

    /// Why no music can start now: `Runtime::load` asks, which every way to
    /// music goes through.
    pub(crate) fn music_refused(&self) -> Option<String> {
        let app = self.running.as_ref().filter(|_| self.has_sound())?;
        Some(format!("{MUSIC_OFF} while {} is open", app.name))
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

    /// Before sleep: the app is to be quiet, and the device is free when this
    /// returns. After the next key the app can be heard again. The music that
    /// made way does not go on: nobody may be listening.
    pub(crate) fn release_sound(&mut self, now: Instant) -> Result<(), String> {
        self.interrupted = None;
        let Some(running) = self.running.as_mut() else {
            return Ok(());
        };
        let Some(sound) = running.sound.as_mut() else {
            return Ok(());
        };
        let released = sound.release(now);
        running.quieted = true;
        running.tell_party();
        running.session.quiet();
        released
    }

    /// Whether `play` has a stream to start, for which it needs `Output::start`.
    pub(crate) fn sound_waits(&self) -> bool {
        let sound = self.running.as_ref().and_then(|app| app.sound.as_ref());
        sound.is_some_and(AppPlayer::waiting)
    }

    /// Plays the app's sound, in every pass. If it cannot be played, the owner
    /// is told once and the app is quiet until the next key. Returns whether to
    /// draw again.
    pub(crate) fn play(&mut self, ui: &mut Ui, output: Output, now: Instant) -> bool {
        let Some(running) = self.running.as_mut() else {
            return false;
        };
        let Some(sound) = running.sound.as_mut() else {
            return false;
        };
        let log = output.log;
        let Err(error) = sound.tick(now, output) else {
            return false;
        };
        running.quiet(now);
        ui.flash(format!("{} has no sound: {error}", running.name));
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
            return (interval, None);
        };
        let starting = running.sound.as_ref().is_some_and(AppPlayer::starting);
        let interval = if starting {
            interval.min(STARTING_POLL)
        } else {
            interval
        };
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
fn close_until(mut running: Running, until: Instant) -> Option<Reason> {
    loop {
        let now = Instant::now();
        for event in running.session.poll(now) {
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
    pub(crate) fn apps_request(&mut self, request: AppsRequest) {
        if let AppsRequest::Launch(id) = request {
            return self.launch_app(&id);
        }
        let (ui, m) = (&mut self.ui, &mut self.model);
        self.apps.request(ui, m, request, Instant::now(), &self.log);
    }

    /// For an app that has sound the music pauses first. A refusal that is
    /// known before that leaves it alone.
    fn launch_app(&mut self, id: &str) {
        let mut paused = None;
        let change = match self.apps.find(id) {
            Err(refused) => refused,
            Ok(app) if !app.manifest.sound => self.apps.run(app, Instant::now()),
            Ok(app) => match self.music_makes_way() {
                Ok(interrupted) => {
                    self.apps.interrupted = interrupted;
                    paused = interrupted.map(|_| app.manifest.name.clone());
                    self.apps.run(app, Instant::now())
                }
                Err(why) => {
                    self.apps.give_back();
                    self.apps.why = Some(why);
                    let name = did_not_start(&app.manifest.name);
                    Change::Refused(format!("{name}. The sound output is still in use."))
                }
            },
        };
        let (ui, m) = (&mut self.ui, &mut self.model);
        self.apps.launched(ui, m, id, &change, &self.log);
        if let (Change::Started(_), Some(name)) = (&change, paused) {
            self.ui.flash(format!("Music paused for {name}"));
        }
    }

    /// Pauses the music and frees the device, also from a pause or a click that
    /// still has it. Returns what was playing. It waits as long as a change of
    /// track may.
    fn music_makes_way(&mut self) -> Result<Option<Interrupted>, String> {
        let playing = matches!(
            self.model.playback,
            PlaybackState::Playing | PlaybackState::Buffering
        );
        let speaker = self.speaker_route();
        if playing {
            // As its button does, which keeps a song that is still starting.
            self.effect(Effect::TogglePlayback)?;
        }
        // The headphones it waits for, if any, will be the app's.
        if let Some(lost) = self.lost_peer.as_mut() {
            lost.play = None;
        }
        // Not `release_hold_with(true)`, which would be a second wait.
        self.release_hold();
        self.playback.stop_and_wait(self.model.generation)?;
        let at = self.paused_at;
        Ok(playing.then_some(Interrupted { at, speaker }))
    }

    /// Once no app is open, also after one that did not start: the music that
    /// was paused for it goes on, unless the app made a sound, someone has
    /// paused it since, or it would now play out loud.
    fn app_gives_music_back(&mut self) {
        if self.apps.app_open() || self.sleep_prepared {
            return;
        }
        let Some(interrupted) = self.apps.interrupted.take() else {
            return;
        };
        let paused = self.model.playback == PlaybackState::Paused;
        let out_loud = self.speaker_route() && !interrupted.speaker;
        if !paused || self.paused_at != interrupted.at || out_loud {
            return;
        }
        if let Err(error) = self.effect(Effect::TogglePlayback) {
            self.fail("playback", error);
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
        self.app_can_hear() && self.apps.remote(request, Instant::now())
    }

    /// The same for an action from the control socket.
    pub(crate) fn app_action(&mut self, action: Action) -> bool {
        self.app_can_hear() && self.apps.media_action(action, Instant::now())
    }

    /// Not once sleep is prepared: the app would open the device again.
    fn app_can_hear(&self) -> bool {
        !self.sleep_prepared
    }

    pub(crate) fn apps_pass(&mut self) {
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
        if self.apps.media_pressed() {
            self.app_needs_wifi(now);
        }
        if self.apps.has_sound() {
            self.app_sound_pass(now);
        } else if std::mem::take(&mut self.apps.waits) {
            // The headphones it waited for start nothing when they are back.
            if let Some(lost) = self.lost_peer.as_mut() {
                lost.play = None;
            }
        }
        self.app_gives_music_back();
    }

    /// Hands the app's sound what `load` would play music with.
    fn app_sound_pass(&mut self, now: Instant) {
        self.app_follows_output(now);
        let waits = self.app_waits_for_headphones();
        let start = (!waits && self.apps.sound_waits()).then(|| {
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
            loaded: &mut self.loaded_dsp,
            outlet,
            log,
        };
        if self.apps.play(&mut self.ui, output, now) {
            self.dirty.mark_render();
        }
    }

    /// Another output, volume level or Bluetooth stream: the app goes on there,
    /// as music does. Only the owner takes it from headphones to the speaker.
    fn app_follows_output(&mut self, now: Instant) {
        let (transport, level) = match &self.model.output {
            AudioOutput::Bluetooth(address) => {
                let pcm = self.bt_state.playback_pcm(address).ok();
                (pcm.map(|pcm| pcm.transport_generation), None)
            }
            AudioOutput::Wired => (None, Some(self.model.settings.hp_level)),
        };
        let mut route = Route {
            output: self.model.output.clone(),
            speaker: self.speaker_route(),
            level,
            transport,
        };
        let Some(app) = self.apps.running.as_mut() else {
            return;
        };
        let chosen = std::mem::take(&mut app.chosen);
        let old = app.route.take();
        if let Some(old) = old.as_ref().filter(|old| old.output == route.output) {
            // Not known just now: what is open goes on, or says that it cannot.
            route.transport = route.transport.or(old.transport);
        }
        app.route = Some(route.clone());
        let Some(old) = old.filter(|old| *old != route) else {
            return;
        };
        if route.speaker && !old.speaker && !chosen {
            if self.app_loses_headphones() {
                self.ui.flash(HEADPHONES_LOST);
            }
        } else if !self.apps.waits {
            // One that waits has nothing open, and keeps what it has to play.
            app.open_again(now);
        }
    }

    /// The headphones are gone, and with them the app's sound until the next
    /// key, as music pauses. Returns whether that is news.
    pub(crate) fn app_loses_headphones(&mut self) -> bool {
        // Music would have paused as well.
        self.apps.interrupted = None;
        let Some(app) = self.apps.running.as_mut().filter(|app| app.sound.is_some()) else {
            return false;
        };
        // What is open is closed here, so that the next output is no change.
        app.route = None;
        if app.quieted {
            return false;
        }
        let told = !app.closing;
        let _ = self.apps.release_sound(Instant::now());
        told
    }

    /// The part of `jack_changed` for an app.
    pub(crate) fn app_jack_changed(&mut self, plugged: bool) {
        let wired = self.model.output == AudioOutput::Wired;
        if wired && !plugged && self.app_loses_headphones() {
            self.ui.flash(HEADPHONES_LOST);
        }
    }

    /// `wait_for_lost_peer` for an app: after a key its sound waits for the
    /// headphones that dropped out, and is given up when that is.
    fn app_waits_for_headphones(&mut self) -> bool {
        let pressed = |rt: &Runtime| rt.lost_peer.as_ref().is_some_and(|l| l.play.is_some());
        if self.apps.sound_waits() && !pressed(self) {
            self.wait_for_lost_peer();
        }
        let waits = pressed(self) && self.awaits_lost_peer();
        let waited = std::mem::replace(&mut self.apps.waits, waits);
        if waited && !waits && self.model.output == AudioOutput::Wired {
            self.app_loses_headphones();
        }
        waits
    }

    /// A media button for an app in the dark: Wi-Fi comes back as when the
    /// screen lights, and stays as long as after that.
    fn app_needs_wifi(&mut self, now: Instant) {
        if let Some(since) = self.dark_since.as_mut() {
            *since = now;
            self.wifi_idle_restore();
        }
    }

    /// Since when an app has been silent on Bluetooth headphones that are
    /// connected: their Play button works as long as after a pause of music.
    pub(crate) fn app_headset_hold(&self) -> Option<Instant> {
        let AudioOutput::Bluetooth(address) = &self.model.output else {
            return None;
        };
        let mut devices = self.bt_state.devices.iter();
        let connected = devices.any(|d| d.connected && d.address.eq_ignore_ascii_case(address));
        self.apps.last_sound().filter(|_| connected)
    }

    /// `sink_volume` for an app, which the sleep timer fades out as music.
    fn app_volume(&self) -> u8 {
        let until = self.model.sleep_timer.and_then(|timer| timer.until);
        let left = until.map_or(Duration::MAX, |until| {
            until.saturating_duration_since(Instant::now())
        });
        sleep_timer::faded(self.sink_volume(), left)
    }

    /// The minutes of the sleep timer are over, for an app as for music.
    pub(crate) fn sleep_timer_quiets_app(&mut self) {
        if self.apps.sounding() {
            self.ui.flash("Sleep timer paused playback");
        }
        self.apps.interrupted = None;
        // Also one that is silent just now.
        if let Some(app) = self.apps.running.as_mut() {
            app.quiet(Instant::now());
        }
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
    let fields = json!({"file": file, "why": why.to_string()});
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
    let (trusted, id, version) = match file.trust {
        Trust::Trusted(manifest) => (true, manifest.id, manifest.version),
        Trust::Untrusted => (false, String::new(), String::new()),
    };
    WaitingRow {
        path: file.path,
        trusted,
        id,
        name,
        version,
        size: file.size,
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

/// For tests elsewhere that write or start a program.
#[cfg(test)]
pub(crate) fn starting() -> std::sync::MutexGuard<'static, ()> {
    tests::starting()
}

#[cfg(test)]
#[path = "app_manager_tests.rs"]
mod tests;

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
