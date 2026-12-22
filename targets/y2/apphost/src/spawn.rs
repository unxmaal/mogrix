//! Starting an app as section 2.3 of the runbook says, and owning it until its
//! exit status is collected.

use crate::surface::Surface;
use std::ffi::OsString;
use std::io;
use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::process::ExitStatus;

/// The user and group an app runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct User {
    pub uid: u32,
    pub gid: u32,
}

/// What to start and where.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    /// The file to run. `PATH` is not searched.
    pub program: PathBuf,
    /// The arguments after the program's own name.
    pub args: Vec<OsString>,
    /// `MOGRIX_APP_DIR`; libraries are looked for in its `lib`.
    pub app_dir: PathBuf,
    /// The app's `HOME`.
    pub state_dir: PathBuf,
    /// Replaced by the app's standard output and error, up to 256 KiB.
    pub log: PathBuf,
    /// `None` keeps the caller's user and groups. Changing needs root.
    pub user: Option<User>,
    /// `None` leaves the process limit as it is.
    pub max_processes: Option<u32>,
}

/// A started app. Dropping it kills its process group and collects its status.
#[derive(Debug)]
pub struct App {}

impl App {
    /// The process id, which is also the process group id.
    pub fn pid(&self) -> u32 {
        todo!()
    }

    /// The host's end of the app's socket.
    pub fn socket(&self) -> BorrowedFd<'_> {
        todo!()
    }

    /// The frame memory the app was given.
    pub fn surface(&self) -> &Surface {
        todo!()
    }

    /// The exit status if the app has ended, without waiting.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        todo!()
    }

    /// Waits for the app to end.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        todo!()
    }

    /// Sends `SIGKILL` to the app's process group.
    pub fn kill(&mut self) -> io::Result<()> {
        todo!()
    }
}

/// Starts an app.
pub fn spawn(_spec: SpawnSpec) -> io::Result<App> {
    todo!()
}
