//! Installing apps from `.run` files, on a thread of its own (mogrix).
//!
//! The main loop asks, and looks for news in the passes that it makes anyway:
//! nothing here waits for the worker or wakes the loop.
use mogrix_apphost::bundle::{Bundle, BundleError};
use mogrix_apphost::fsys;
use mogrix_apphost::inbox::{waiting, Waiting};
use mogrix_apphost::install::{install, InstallError, Step, Target};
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

/// Why nothing was installed.
#[derive(Debug)]
pub(crate) enum Failure {
    Bundle(BundleError),
    Install(InstallError),
    /// The app is running, or still closing.
    AppRunning,
    /// Another install is under way.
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
            Failure::Underway => f.write_str("another install is under way"),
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
}

enum Job {
    Look,
    Install(PathBuf),
}

/// What the worker and the main loop both see. Neither keeps the lock while it
/// does anything else.
#[derive(Default)]
struct Shared {
    /// Reborn is ending.
    stop: AtomicBool,
    apps: Mutex<InUse>,
}

/// The ids of the app that runs and of the one being installed: never the same.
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

/// Held while an app is being replaced.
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

/// At most one install at a time.
pub(crate) struct Installer {
    places: Arc<Places>,
    shared: Arc<Shared>,
    /// Started for the first job. Without one it sleeps.
    worker: Option<Worker>,
    /// The file whose install has not been reported yet.
    installing: Option<PathBuf>,
    looking: bool,
    /// Something may have changed since the look under way began.
    look_again: bool,
}

impl Installer {
    pub(crate) fn new(places: Places) -> Installer {
        Installer {
            places: Arc::new(places),
            shared: Arc::default(),
            worker: None,
            installing: None,
            looking: false,
            look_again: false,
        }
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
        if self.installing.is_some() {
            return Err(Failure::Underway);
        }
        self.send(Job::Install(file.clone()))?;
        self.installing = Some(file);
        Ok(())
    }

    pub(crate) fn installing(&self) -> Option<&PathBuf> {
        self.installing.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        self.installing.is_none() && !self.looking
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
                }
            }
        }
        if !self.looking && std::mem::take(&mut self.look_again) {
            self.look();
        }
        all
    }

    /// Keeps the app from being updated, until `app_ended`. False if it is
    /// being updated now: then it must not start.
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
    /// anywhere, it leaves the old version or the new one.
    pub(crate) fn stop(&mut self) -> Option<LastInstall> {
        self.shared.stop.store(true, Ordering::Relaxed);
        let news = self.worker.take()?.news;
        let file = self.installing.take()?;
        Some(LastInstall { file, news })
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
        Job::Install(file) => match install_file(&file, places, shared) {
            Ok((name, left_over)) => News::Installed { name, left_over },
            Err(why) => News::Failed { file, why },
        },
    }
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

/// An install that was under way when Reborn began to end.
pub(crate) struct LastInstall {
    file: PathBuf,
    news: Receiver<News>,
}

impl LastInstall {
    /// Says in Reborn's log how far it came, without waiting for it.
    pub(crate) fn log(&self, log: &Observer) {
        let mut fields = json!({ "file": self.file });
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
            last => {
                if let Some(News::Failed { why, .. }) = last {
                    fields["why"] = why.to_string().into();
                }
                let message = "Reborn ended during an install";
                (Level::Warn, "app_install_cut_off", message)
            }
        };
        log.emit(level, "core", event, message, None, fields);
    }
}
