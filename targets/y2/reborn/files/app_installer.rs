//! Installing apps from `.run` files, on a thread of its own (mogrix).
//!
//! The main loop asks, and looks for news in the passes that it makes anyway:
//! nothing here waits for the worker or wakes the loop.
use mogrix_apphost::bundle::{Bundle, BundleError};
use mogrix_apphost::fsys;
use mogrix_apphost::inbox::{waiting, Waiting};
use mogrix_apphost::install::{install, remove, InstallError, Step, Target};
use mogrix_apphost::unpack::UnpackError;
use reborn_observability::{Level, Observer};
use serde_json::json;
use std::{
    fmt, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    thread,
};

/// The key that apps for this player are signed with.
pub(crate) const KEY: &str = "/usr/share/mogrix/app-key.pub";

/// Where apps come from and go to.
pub(crate) struct Places {
    /// Where the installed apps are.
    pub(crate) root: PathBuf,
    /// The public key.
    pub(crate) key: PathBuf,
    /// The storage folders whose `Apps` folders are looked in.
    pub(crate) storage: Vec<PathBuf>,
    pub(crate) free_space: fn(&Path) -> io::Result<u64>,
    #[cfg(test)]
    pub(crate) watch: Option<Watch>,
}

/// Told by the worker where it is, which it may hold up.
#[cfg(test)]
pub(crate) type Watch = Arc<dyn Fn(Moment) + Send + Sync>;

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Moment {
    /// Before anything of a job is done.
    Start,
    Passed(Step),
    /// After it, with its news sent.
    End,
}

impl Places {
    pub(crate) fn new(root: PathBuf, key: PathBuf, storage: Vec<PathBuf>) -> Places {
        Places {
            root,
            key,
            storage,
            free_space: fsys::free_space,
            #[cfg(test)]
            watch: None,
        }
    }

    #[cfg(test)]
    fn at(&self, moment: Moment) {
        if let Some(watch) = &self.watch {
            watch(moment);
        }
    }
}

/// Why nothing was installed or removed.
#[derive(Debug)]
pub(crate) enum Failure {
    Bundle(BundleError),
    Install(InstallError),
    /// The app is running, or still closing.
    AppRunning,
    /// Another install or removal is under way.
    Underway,
    /// There is no worker: it could not be started, or it died.
    Worker(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Bundle(e) => e.fmt(f),
            Failure::Install(e) => e.fmt(f),
            Failure::AppRunning => f.write_str("the app is running"),
            Failure::Underway => f.write_str("another install or removal is under way"),
            Failure::Worker(why) => write!(f, "no installer thread: {why}"),
        }
    }
}

impl Failure {
    /// What to say on the screen.
    pub(crate) fn message(&self) -> &'static str {
        use InstallError::{Io, NoSpace, State, Unpack};
        let cut_short = |e: &io::Error| e.kind() == io::ErrorKind::UnexpectedEof;
        let full = |e: &io::Error| e.kind() == io::ErrorKind::StorageFull;
        match self {
            Failure::Bundle(BundleError::Key(_) | BundleError::BadSignature) => {
                "This app isn't signed for this player"
            }
            Failure::Bundle(
                BundleError::TooShort | BundleError::WrongSize { .. } | BundleError::WrongHash,
            )
            | Failure::Install(Unpack(UnpackError::WrongHash | UnpackError::Truncated)) => DAMAGED,
            // It became shorter while it was read.
            Failure::Bundle(BundleError::Io(e) | BundleError::Openssl(e))
            | Failure::Install(Unpack(UnpackError::Archive(e)))
                if cut_short(e) =>
            {
                DAMAGED
            }
            Failure::Install(NoSpace { .. }) => NO_SPACE,
            Failure::Install(Io(e) | State(e) | Unpack(UnpackError::Io(e))) if full(e) => NO_SPACE,
            Failure::AppRunning => "Close the app first",
            _ => "Couldn't install the app",
        }
    }

    /// The same when an app was to be removed.
    pub(crate) fn remove_message(&self) -> &'static str {
        match self {
            Failure::AppRunning => self.message(),
            _ => "Couldn't remove the app",
        }
    }
}

const DAMAGED: &str = "The file is damaged. Copy it again.";
const NO_SPACE: &str = "Not enough space";

/// What the worker has done.
pub(crate) enum News {
    /// These files wait to be installed.
    Waiting(Vec<Waiting>),
    Installed {
        name: String,
        /// Why old files are still there.
        left_over: Option<io::Error>,
    },
    Failed {
        file: PathBuf,
        why: Failure,
    },
    /// This app, by its id.
    Removed(String),
    NotRemoved {
        id: String,
        why: Failure,
    },
}

enum Job {
    Look,
    Install {
        file: PathBuf,
        _under_way: UnderWay,
    },
    /// `state`: what the app saved goes too.
    Remove {
        id: String,
        state: bool,
        _under_way: UnderWay,
    },
}

/// Says that an install or a removal is under way for as long as its job is
/// there: also if the worker dies, or never comes.
struct UnderWay(Arc<AtomicBool>);

impl UnderWay {
    fn new(flag: &Arc<AtomicBool>) -> UnderWay {
        flag.store(true, Ordering::Relaxed);
        UnderWay(flag.clone())
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// What the worker and the main loop both see. Neither keeps the lock while it
/// does anything else.
#[derive(Default)]
struct Shared {
    /// Reborn is ending.
    stop: AtomicBool,
    apps: Mutex<InUse>,
}

/// The ids of the app that runs and of the one being installed or removed: never the same.
#[derive(Default)]
struct InUse {
    running: Option<String>,
    updating: Option<String>,
}

impl Shared {
    fn apps(&self) -> MutexGuard<'_, InUse> {
        self.apps.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Held while an app is being replaced or removed.
struct Updating<'a>(&'a Shared);

impl<'a> Updating<'a> {
    fn claim(shared: &'a Shared, id: &str) -> Option<Updating<'a>> {
        let mut apps = shared.apps();
        if apps.running.as_deref() == Some(id) {
            return None;
        }
        apps.updating = Some(id.to_owned());
        Some(Updating(shared))
    }
}

impl Drop for Updating<'_> {
    fn drop(&mut self) {
        self.0.apps().updating = None;
    }
}

struct Worker {
    jobs: Sender<Job>,
    news: Receiver<News>,
}

/// At most one install or removal at a time.
pub(crate) struct Installer {
    places: Arc<Places>,
    shared: Arc<Shared>,
    /// Started for the first job. Without one it sleeps.
    worker: Option<Worker>,
    /// The file whose install has not been reported yet.
    installing: Option<PathBuf>,
    /// The id of the app whose removal has not been reported yet.
    removing: Option<String>,
    looking: bool,
    /// Something may have changed since the look under way began.
    look_again: bool,
    /// An install or a removal is being done. The worker says when it is over,
    /// without waiting for its news to be read.
    under_way: Arc<AtomicBool>,
}

impl Installer {
    pub(crate) fn new(places: Places) -> Installer {
        Installer {
            places: Arc::new(places),
            shared: Arc::default(),
            worker: None,
            installing: None,
            removing: None,
            looking: false,
            look_again: false,
            under_way: Arc::default(),
        }
    }

    /// The storage folders that are looked in.
    pub(crate) fn storage(&self) -> &[PathBuf] {
        &self.places.storage
    }

    /// Looks for waiting files. They come as news.
    pub(crate) fn look(&mut self) {
        if self.places.storage.is_empty() {
            return;
        }
        if self.looking {
            self.look_again = true;
        } else {
            self.looking = self.send(Job::Look).is_ok();
        }
    }

    /// Begins to install this file. How it went comes as news.
    pub(crate) fn install(&mut self, file: PathBuf) -> Result<(), Failure> {
        self.free()?;
        self.send(Job::Install {
            file: file.clone(),
            _under_way: UnderWay::new(&self.under_way),
        })?;
        self.installing = Some(file);
        Ok(())
    }

    pub(crate) fn installing(&self) -> Option<&PathBuf> {
        self.installing.as_ref()
    }

    /// Begins to remove this app, with what it saved if `state`. How it went comes as news.
    pub(crate) fn remove(&mut self, id: String, state: bool) -> Result<(), Failure> {
        self.free()?;
        let job = Job::Remove {
            id: id.clone(),
            state,
            _under_way: UnderWay::new(&self.under_way),
        };
        self.send(job)?;
        self.removing = Some(id);
        Ok(())
    }

    pub(crate) fn removing(&self) -> Option<&String> {
        self.removing.as_ref()
    }

    /// Whether an install or a removal is being done, for who must know at once.
    pub(crate) fn under_way(&self) -> Arc<AtomicBool> {
        self.under_way.clone()
    }

    /// One job at a time.
    fn free(&self) -> Result<(), Failure> {
        if self.installing.is_some() || self.removing.is_some() {
            return Err(Failure::Underway);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        self.free().is_ok() && !self.looking
    }

    /// What has happened since the last call.
    pub(crate) fn news(&mut self) -> Vec<News> {
        let mut all = Vec::new();
        while let Some(worker) = &self.worker {
            match worker.news.try_recv() {
                Ok(news) => {
                    match &news {
                        News::Waiting(_) => self.looking = false,
                        News::Installed { .. } | News::Failed { .. } => self.installing = None,
                        News::Removed(_) | News::NotRemoved { .. } => self.removing = None,
                    }
                    all.push(news);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.looking = false;
                    if let Some(file) = self.installing.take() {
                        let why = Failure::Worker("it died".to_owned());
                        all.push(News::Failed { file, why });
                    }
                    if let Some(id) = self.removing.take() {
                        let why = Failure::Worker("it died".to_owned());
                        all.push(News::NotRemoved { id, why });
                    }
                }
            }
        }
        if !self.looking && std::mem::take(&mut self.look_again) {
            self.look();
        }
        all
    }

    /// Keeps the app from being updated or removed, until `app_ended`. False if it is
    /// being updated or removed now: then it must not start.
    pub(crate) fn app_starts(&self, id: &str) -> bool {
        let mut apps = self.shared.apps();
        let free = apps.updating.as_deref() != Some(id);
        if free {
            apps.running = Some(id.to_owned());
        }
        free
    }

    pub(crate) fn app_ended(&self) {
        self.shared.apps().running = None;
    }

    /// Reborn is about to end. An install that has only made files of its own
    /// is given up at its next step. One that has begun to put them in place
    /// goes on, as that takes a moment. Neither is waited for: cut off
    /// anywhere, it leaves the old version or the new one. A removal is given
    /// up before it has begun, and otherwise goes on: cut off then, it leaves
    /// an app that is not listed, and files that its next install clears away.
    pub(crate) fn stop(&mut self) -> Option<LastJob> {
        self.shared.stop.store(true, Ordering::Relaxed);
        let news = self.worker.take()?.news;
        let file = self.installing.take();
        let what = file.map(Last::Install);
        let what = what.or_else(|| self.removing.take().map(Last::Remove))?;
        Some(LastJob { what, news })
    }

    fn send(&mut self, job: Job) -> Result<(), Failure> {
        let worker = match self.worker.take() {
            Some(worker) => worker,
            None => self
                .start()
                .map_err(|e| Failure::Worker(format!("it did not start: {e}")))?,
        };
        let sent = worker.jobs.send(job);
        // Also one that has died: `news` finds that out.
        self.worker = Some(worker);
        sent.map_err(|_| Failure::Worker("it died".to_owned()))
    }

    fn start(&self) -> io::Result<Worker> {
        let (jobs, todo) = mpsc::channel();
        let (done, news) = mpsc::channel();
        let (places, shared) = (self.places.clone(), self.shared.clone());
        thread::Builder::new()
            .name("app-install".to_owned())
            .spawn(move || {
                // The music and the screen come first. `openssl` inherits this.
                reborn_platform::lower_thread_priority();
                for job in todo {
                    #[cfg(test)]
                    places.at(Moment::Start);
                    let news = work(job, &places, &shared);
                    let sent = done.send(news);
                    #[cfg(test)]
                    places.at(Moment::End);
                    if sent.is_err() {
                        break;
                    }
                }
            })?;
        Ok(Worker { jobs, news })
    }
}

fn work(job: Job, places: &Places, shared: &Shared) -> News {
    match job {
        Job::Look => {
            let storage: Vec<&Path> = places.storage.iter().map(PathBuf::as_path).collect();
            News::Waiting(waiting(&storage, &places.key))
        }
        Job::Install { file, .. } => match install_file(&file, places, shared) {
            Ok((name, left_over)) => News::Installed { name, left_over },
            Err(why) => News::Failed { file, why },
        },
        Job::Remove { id, state, .. } => match remove_app(&id, state, places, shared) {
            Ok(()) => News::Removed(id),
            Err(why) => News::NotRemoved { id, why },
        },
    }
}

fn remove_app(id: &str, state: bool, places: &Places, shared: &Shared) -> Result<(), Failure> {
    let _updating = Updating::claim(shared, id).ok_or(Failure::AppRunning)?;
    let mut hook = |step| {
        #[cfg(test)]
        places.at(Moment::Passed(step));
        // After this step the app is no longer listed: then all of it goes.
        if step == Step::Locked && shared.stop.load(Ordering::Relaxed) {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    };
    remove(&places.root, id, state, &mut hook).map_err(Failure::Install)
}

/// Gives the app's name, and why old files are still there.
fn install_file(
    file: &Path,
    places: &Places,
    shared: &Shared,
) -> Result<(String, Option<io::Error>), Failure> {
    // This checks the signature first. Nothing the file says is used before.
    let bundle = Bundle::open(file, &places.key).map_err(Failure::Bundle)?;
    let manifest = bundle.manifest();
    let _updating = Updating::claim(shared, &manifest.id).ok_or(Failure::AppRunning)?;
    let target = Target {
        root: &places.root,
        user: fsys::app_user(),
        free_space: &places.free_space,
    };
    let mut hook = |step| {
        #[cfg(test)]
        places.at(Moment::Passed(step));
        if can_stop_after(step) && shared.stop.load(Ordering::Relaxed) {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    };
    let installed = install(&bundle, &target, &mut hook).map_err(Failure::Install)?;
    Ok((manifest.name.clone(), installed.cleanup_failed))
}

/// Up to here an install has only made files of its own.
fn can_stop_after(step: Step) -> bool {
    use Step::{LeftoversRemoved, Locked, ManifestWritten, Measured, Synced, Unpacked};
    matches!(
        step,
        Locked | LeftoversRemoved | Measured | Unpacked | ManifestWritten | Synced
    )
}

/// An install or a removal that was under way when Reborn began to end.
pub(crate) struct LastJob {
    what: Last,
    news: Receiver<News>,
}

enum Last {
    Install(PathBuf),
    /// The app's id.
    Remove(String),
}

impl LastJob {
    /// Says in Reborn's log how far it came, without waiting for it.
    pub(crate) fn log(&self, log: &Observer) {
        let (mut fields, cut_off, message) = match &self.what {
            Last::Install(file) => (
                json!({ "file": file }),
                "app_install_cut_off",
                "Reborn ended during an install",
            ),
            Last::Remove(id) => (
                json!({ "app": id }),
                "app_remove_cut_off",
                "Reborn ended during a removal",
            ),
        };
        let last = self
            .news
            .try_iter()
            .find(|news| !matches!(news, News::Waiting(_)));
        let (level, event, message) = match last {
            Some(News::Installed { .. }) => (
                Level::Info,
                "app_installed",
                "The app was installed before Reborn ended",
            ),
            Some(News::Removed(_)) => (
                Level::Info,
                "app_removed",
                "The app was removed before Reborn ended",
            ),
            last => {
                if let Some(News::Failed { why, .. } | News::NotRemoved { why, .. }) = last {
                    fields["why"] = why.to_string().into();
                }
                (Level::Warn, cut_off, message)
            }
        };
        log.emit(level, "core", event, message, None, fields);
    }
}
