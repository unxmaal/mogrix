//! Installing and removing apps for `appd`, on a thread of its own.
//!
//! A package is first copied to a file that only root can open, and is checked
//! and unpacked from that copy: whoever sent it can change its own file at any
//! time.

use crate::appd::Config;
use crate::bundle::{Bundle, BundleError};
use crate::fsys;
use crate::install::{self, install, remove, InstallError, Step, Target, RESERVE};
use crate::sys;
use crate::unpack::UnpackError;
use crate::wire::{Answer, Outcome, Reason, Refused, Remove, MAX_WHY};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, PipeReader, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

/// The copy, below the folder of all apps. No app has such a name, and an
/// install by another program leaves it alone.
const COPY: &str = ".package";
/// The outcome that no player has been told of, in the same folder: the next
/// player may come after a restart of the whole system.
const OUTCOME: &str = ".outcome";
/// What can be left in the folder of all apps.
pub(crate) const LEFT: [&str; 2] = [COPY, OUTCOME];

/// The apps that must be left as they are, and those that must not start. Its
/// lock is never kept while anything else is done.
#[derive(Debug, Default)]
pub(crate) struct InUse(Mutex<Ids>);

/// The ids of the app that runs and of the one that is being installed or
/// removed: never the same.
#[derive(Debug, Default)]
struct Ids {
    running: Option<String>,
    updating: Option<String>,
}

impl InUse {
    fn ids(&self) -> MutexGuard<'_, Ids> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the app as it is until `app_ended`. False if it is being installed
    /// or removed now: then it must not start.
    pub(crate) fn app_starts(&self, id: &str) -> bool {
        let mut ids = self.ids();
        let free = ids.updating.as_deref() != Some(id);
        if free {
            ids.running = Some(id.to_owned());
        }
        free
    }

    pub(crate) fn app_ended(&self) {
        self.ids().running = None;
    }

    /// Keeps the app from starting for as long as the result is there.
    fn claim(&self, id: &str) -> Result<Updating<'_>, Refused> {
        let mut ids = self.ids();
        if ids.running.as_deref() == Some(id) {
            return Err(Refused::new(Reason::AppRunning, "the app is running"));
        }
        ids.updating = Some(id.to_owned());
        Ok(Updating(self))
    }
}

struct Updating<'a>(&'a InUse);

impl Drop for Updating<'_> {
    fn drop(&mut self) {
        self.0.ids().updating = None;
    }
}

pub(crate) enum Task {
    /// The package, as somebody else opened it.
    Install(File),
    Remove(Remove),
}

/// An install or a removal under way.
pub(crate) struct Job {
    stop: Arc<AtomicBool>,
    /// At its end once the thread is done, however that came.
    done: PipeReader,
    answer: Receiver<Answer>,
}

impl Job {
    pub(crate) fn start(task: Task, config: Arc<Config>, apps: Arc<InUse>) -> io::Result<Job> {
        let (done, not_done) = io::pipe()?;
        let (tell, answer) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        thread::Builder::new()
            .name("app-install".to_owned())
            .spawn(move || {
                // Closed last, also if this panics.
                let _not_done = not_done;
                // The music and the screen come first.
                sys::lower_thread_priority();
                let work = Work {
                    config: &config,
                    apps: &apps,
                    stop: &stopped,
                };
                // Nobody is listening once the launcher has ended.
                let _ = tell.send(work.answer(task));
            })?;
        Ok(Job { stop, done, answer })
    }

    /// Readable once the job is done.
    pub(crate) fn done(&self) -> BorrowedFd<'_> {
        self.done.as_fd()
    }

    /// Gives the job up at its next step, if it has only made files of its own.
    /// One that has begun to put them in place, or to remove an app, goes on.
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// How a job that is done went.
    pub(crate) fn answer(&self) -> Answer {
        self.answer
            .try_recv()
            .unwrap_or_else(|_| Answer::Refused(Refused::new(Reason::Failed, "the installer died")))
    }
}

/// Removes the copy that a launcher left which was killed.
pub(crate) fn remove_left_copy(apps: &Path) -> io::Result<()> {
    remove_if_there(&apps.join(COPY))
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Keeps this for the next player that asks, in place of an older one.
pub(crate) fn keep_outcome(apps: &Path, outcome: &Outcome) -> io::Result<()> {
    let path = apps.join(OUTCOME);
    remove_if_there(&path)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    serde_json::to_writer(&file, outcome)?;
    file.sync_all()
}

/// The outcome that was kept, which is then no more. One that cannot be read
/// is none.
pub(crate) fn take_outcome(apps: &Path) -> io::Result<Option<Outcome>> {
    let path = apps.join(OUTCOME);
    let text = match fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        text => text?,
    };
    // First, so that it is never told twice.
    fs::remove_file(&path)?;
    Ok(serde_json::from_slice(&text).ok())
}

struct Work<'a> {
    config: &'a Config,
    apps: &'a InUse,
    stop: &'a AtomicBool,
}

impl Work<'_> {
    fn answer(&self, task: Task) -> Answer {
        let done = match task {
            Task::Install(package) => self.install(package),
            Task::Remove(asked) => self.remove(&asked),
        };
        done.unwrap_or_else(Answer::Refused)
    }

    fn remove(&self, asked: &Remove) -> Result<Answer, Refused> {
        let _updating = self.apps.claim(&asked.id)?;
        let mut hook = |step| {
            self.passed(step);
            // After this step the app is no longer listed: then all of it goes.
            self.go_on(step == Step::Locked)
        };
        remove(&self.config.apps, &asked.id, asked.state, &mut hook).map_err(not_installed)?;
        Ok(Answer::Removed)
    }

    fn install(&self, package: File) -> Result<Answer, Refused> {
        let root = &self.config.apps;
        install::make_root(root).map_err(not_installed)?;
        let copy = self.copy(package)?;
        // This checks the signature first. Nothing the file says is used before.
        let bundle = Bundle::open(&copy.0, &self.config.key);
        // Its name has had its use. The rest goes when `bundle` does.
        drop(copy);
        let bundle = bundle.map_err(not_a_bundle)?;
        let manifest = bundle.manifest();
        let _updating = self.apps.claim(&manifest.id)?;
        let target = Target {
            root,
            users: self.config.app_users.unwrap_or_else(fsys::app_users),
            free_space: &*self.config.free_space,
        };
        let mut hook = |step| {
            self.passed(step);
            self.go_on(can_stop_after(step))
        };
        let installed = install(&bundle, &target, &mut hook).map_err(not_installed)?;
        let left_over = installed.cleanup_failed.map(|error| {
            let why = error.to_string();
            why.chars().take(MAX_WHY).collect()
        });
        Ok(Answer::Installed {
            name: manifest.name.clone(),
            left_over,
        })
    }

    fn passed(&self, step: Step) {
        if let Some(watch) = &self.config.watch {
            watch(step);
        }
    }

    /// An error if the job is to be given up and can be.
    fn go_on(&self, can_stop: bool) -> io::Result<()> {
        if can_stop && self.stop.load(Ordering::Relaxed) {
            Err(ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    }

    /// Copies as much of the package as it has now.
    fn copy(&self, package: File) -> Result<Copied, Refused> {
        let from = |error: io::Error| match error.kind() {
            // It became shorter while it was read.
            ErrorKind::UnexpectedEof => Refused::new(Reason::Damaged, "the package was cut short"),
            _ => Refused::new(Reason::Failed, format!("cannot read the package: {error}")),
        };
        let size = package.metadata().map_err(from)?.len();
        if size > self.config.package_limit {
            let why = format!("a package of {size} bytes is too big");
            return Err(Refused::new(Reason::BadPackage, why));
        }
        let root = &self.config.apps;
        let free = (self.config.free_space)(root)
            .map_err(|error| not_installed(InstallError::FreeSpace(error)))?;
        let needed = size.saturating_add(RESERVE);
        if free < needed {
            return Err(not_installed(InstallError::NoSpace { needed, free }));
        }

        let to = |error| not_installed(InstallError::Io(error));
        remove_left_copy(root).map_err(to)?;
        let path = root.join(COPY);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(to)?;
        let copy = Copied(path);
        let mut buffer = vec![0; 64 * 1024];
        let mut at = 0;
        while at < size {
            self.go_on(true)
                .map_err(|_| Refused::new(Reason::Stopped, "stopped while copying"))?;
            let left = usize::try_from(size - at).unwrap_or(usize::MAX);
            let room = left.min(buffer.len());
            let part = buffer.get_mut(..room).unwrap_or_default();
            package.read_exact_at(part, at).map_err(from)?;
            file.write_all(part).map_err(to)?;
            at += room as u64;
        }
        Ok(copy)
    }
}

/// The name of the copy, which goes when this is dropped.
struct Copied(PathBuf);

impl Drop for Copied {
    fn drop(&mut self) {
        // What stays is removed before the next copy, and when the launcher
        // starts.
        let _ = fs::remove_file(&self.0);
    }
}

/// Up to here an install has only made files of its own.
fn can_stop_after(step: Step) -> bool {
    use Step::{LeftoversRemoved, Locked, ManifestWritten, Measured, Synced, Unpacked};
    matches!(
        step,
        Locked | LeftoversRemoved | Measured | Unpacked | ManifestWritten | Synced
    )
}

fn not_a_bundle(error: BundleError) -> Refused {
    use BundleError::{
        BadSignature, Io, Key, Manifest, NotRegular, Openssl, TooShort, WrongHash, WrongSize,
    };
    let reason = match &error {
        Key(_) => Reason::NoKey,
        BadSignature => Reason::NotSigned,
        TooShort | WrongSize { .. } | WrongHash => Reason::Damaged,
        Io(e) | Openssl(e) if e.kind() == ErrorKind::UnexpectedEof => Reason::Damaged,
        Manifest(_) => Reason::BadPackage,
        NotRegular | Io(_) | Openssl(_) => Reason::Failed,
    };
    Refused::new(reason, error)
}

fn not_installed(error: InstallError) -> Refused {
    use InstallError::{
        BadId, Busy, FreeSpace, Io, NoSpace, NotAFolder, NotInstalled, PayloadHasManifest, State,
        Stopped, Unpack,
    };
    let full = |e: &io::Error| e.kind() == ErrorKind::StorageFull;
    let reason = match &error {
        Busy => Reason::Underway,
        &NoSpace { needed, free } => Reason::NoSpace { needed, free },
        Unpack(UnpackError::WrongHash | UnpackError::Truncated) => Reason::Damaged,
        Unpack(UnpackError::Archive(e)) if e.kind() == ErrorKind::UnexpectedEof => Reason::Damaged,
        Io(e) | State(e) | Unpack(UnpackError::Io(e)) if full(e) => Reason::DiskFull,
        Unpack(UnpackError::Io(_) | UnpackError::Openssl(_) | UnpackError::Exists) => {
            Reason::Failed
        }
        Unpack(_) | PayloadHasManifest => Reason::BadPackage,
        BadId | NotInstalled => Reason::NoSuchApp,
        Stopped(_) => Reason::Stopped,
        FreeSpace(_) | NotAFolder(_) | State(_) | Io(_) => Reason::Failed,
    };
    Refused::new(reason, error)
}
