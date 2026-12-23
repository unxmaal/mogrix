//! Installing apps from `.run` files, on a thread of its own (mogrix).
use mogrix_apphost::bundle::BundleError;
use mogrix_apphost::fsys;
use mogrix_apphost::install::{InstallError, Step};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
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

impl Failure {
    /// What to say on the screen.
    pub(crate) fn message(&self) -> &'static str {
        todo!()
    }
}

/// At most one install at a time.
pub(crate) struct Installer {
    places: Arc<Places>,
}

impl Installer {
    pub(crate) fn new(places: Places) -> Installer {
        Installer {
            places: Arc::new(places),
        }
    }

    /// Begins to install this file.
    pub(crate) fn install(&mut self, _file: PathBuf) -> Result<(), Failure> {
        todo!()
    }

    #[cfg(test)]
    pub(crate) fn news(&mut self) {}

    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        true
    }
}
