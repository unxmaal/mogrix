//! Starting an app as section 2.3 of the runbook says, and owning it until its
//! exit status is collected.

use crate::documents;
use crate::manifest;
use crate::surface::Surface;
use crate::sys;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, PipeReader, PipeWriter, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

/// The most of an app's output that is kept.
const LOG_CAP: usize = 256 * 1024;
/// The most that is still read once the app has ended: more than a pipe holds,
/// and an end to the reading if another process goes on writing.
const LAST_READ_CAP: usize = 1024 * 1024;
/// What the sound pipe holds: about 93 ms of S16LE stereo at 44100 Hz.
const SOUND_PIPE_BYTES: libc::c_int = 16 * 1024;

/// The user and group an app runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct User {
    pub uid: u32,
    pub gid: u32,
}

/// What an app is given besides its socket and the frame memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gives {
    /// A pipe for its sound.
    pub sound: bool,
    /// A socket for the SD card.
    pub reads: bool,
    /// A socket for what is near.
    pub near: bool,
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
    /// The app is given a pipe to write its sound to, as descriptor 5, which
    /// `MOGRIX_SOUND_FD` names: S16LE, stereo, 44100 Hz, no header.
    pub sound: bool,
    /// The app is given a socket to ask for files on the SD card, as its last
    /// descriptor but that for `near`, which `MOGRIX_FILES_FD` names. `files` tells what is said.
    pub reads: bool,
    /// The app is given a socket to ask what is near, as its last descriptor, which
    /// `MOGRIX_NEAR_FD` names.
    pub near: bool,
    /// The app may use the network.
    pub network: bool,
    /// The file the app is handed as descriptor 5, or 6 with sound, which `MOGRIX_DOCUMENT_FD` says. `MOGRIX_DOCUMENT_NAME` has its name.
    pub document: Option<Document>,
}

impl SpawnSpec {
    fn gives(&self) -> Gives {
        Gives {
            sound: self.sound,
            reads: self.reads,
            near: self.near,
        }
    }
}

/// A file that an app is handed, open for reading alone. Whether its manifest has
/// such a file is for the caller to ask, with `Opens::accepts`.
///
/// Every copy of the open file shares the place where it is read, so an app that
/// still has it moves it for the next one. Each start sets it to 0.
#[derive(Debug, Clone)]
pub struct Document {
    /// Without a folder.
    pub name: String,
    pub file: Arc<File>,
}

/// The app's ends of what its host made for it.
#[derive(Debug)]
pub struct Ends<'a> {
    pub socket: BorrowedFd<'a>,
    /// The frame memory.
    pub frame: BorrowedFd<'a>,
    /// The write end of the sound pipe, exactly if the app has sound.
    pub sound: Option<BorrowedFd<'a>>,
    /// The socket for the SD card, exactly if the app reads it.
    pub files: Option<BorrowedFd<'a>>,
    /// The socket for what is near, exactly if the app sees that.
    pub near: Option<BorrowedFd<'a>>,
}

/// The host's ends of the same.
#[derive(Debug)]
pub(crate) struct HostEnds {
    pub(crate) socket: OwnedFd,
    pub(crate) surface: Surface,
    pub(crate) sound: Option<PipeReader>,
    pub(crate) files: Option<OwnedFd>,
    pub(crate) near: Option<OwnedFd>,
}

/// What an app gets besides the frame memory. The host must close its copies
/// once the app has its own: kept open, the pipe would never end.
#[derive(Debug)]
pub(crate) struct AppEnds {
    pub(crate) socket: OwnedFd,
    pub(crate) sound: Option<PipeWriter>,
    pub(crate) files: Option<OwnedFd>,
    pub(crate) near: Option<OwnedFd>,
}

impl HostEnds {
    /// Makes the socket and the frame memory for an app, and what it `gives` besides.
    pub(crate) fn new(gives: Gives) -> io::Result<(HostEnds, AppEnds)> {
        let Gives { sound, reads, near } = gives;
        let surface = Surface::new()?;
        let (socket, app_socket) = sys::socket_pair()?;
        let (sound, app_sound) = if sound {
            let (read, write) = sys::sized_pipe(SOUND_PIPE_BYTES)?;
            (Some(read), Some(write))
        } else {
            (None, None)
        };
        let (files, app_files) = reads.then(sys::socket_pair).transpose()?.unzip();
        let (near, app_near) = near.then(sys::socket_pair).transpose()?.unzip();
        let host = HostEnds {
            socket,
            surface,
            sound,
            files,
            near,
        };
        let app = AppEnds {
            socket: app_socket,
            sound: app_sound,
            files: app_files,
            near: app_near,
        };
        Ok((host, app))
    }
}

/// A started app with the host's ends of what it was given. Dropping it kills
/// its process group and collects its status.
#[derive(Debug)]
pub struct App {
    /// First, so that the app is gone before its files are closed.
    pub(crate) process: Process,
    pub(crate) ends: HostEnds,
}

impl App {
    /// The process id, which is also the process group id.
    pub fn pid(&self) -> u32 {
        self.process.pid()
    }

    /// The host's end of the app's socket.
    pub fn socket(&self) -> BorrowedFd<'_> {
        self.ends.socket.as_fd()
    }

    /// The read end of the app's sound pipe, which does not block. It is given
    /// once, and is `None` for an app without sound.
    ///
    /// It ends once every writer has gone: the app and what it started. Those
    /// still in its process group are killed by the time `try_wait` or `wait`
    /// gives the exit status. If nobody takes it, it is closed with the `App`.
    pub fn take_sound(&mut self) -> Option<PipeReader> {
        self.ends.sound.take()
    }

    /// The host's end of the socket for the SD card, for `Files::start`. Given
    /// once, and `None` for an app that does not read the card.
    pub fn take_files(&mut self) -> Option<OwnedFd> {
        self.ends.files.take()
    }

    /// The host's end of the socket for what is near. Given once, and `None` for an
    /// app that does not see that.
    pub fn take_near(&mut self) -> Option<OwnedFd> {
        self.ends.near.take()
    }

    /// The frame memory the app was given.
    pub fn surface(&self) -> &Surface {
        &self.ends.surface
    }

    /// As `Process::try_wait`.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.process.try_wait()
    }

    /// As `Process::wait`.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.process.wait()
    }

    /// As `Process::kill`.
    pub fn kill(&mut self) -> io::Result<()> {
        self.process.kill()
    }
}

/// The process of a started app. Dropping it kills its process group and
/// collects its status.
#[derive(Debug)]
pub struct Process {
    pid: libc::pid_t,
    status: Option<ExitStatus>,
    log: Option<LogThread>,
}

impl Process {
    /// The process id, which is also the process group id.
    pub fn pid(&self) -> u32 {
        self.pid.unsigned_abs()
    }

    /// The exit status if the app has ended, without waiting.
    ///
    /// Once it has, the rest of its process group is killed and the log is
    /// complete.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.status.is_none() && sys::child_ended(self.pid, false)? {
            self.collect()?;
        }
        Ok(self.status)
    }

    /// Waits for the app to end, then does as `try_wait` does.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        sys::child_ended(self.pid, true)?;
        self.collect()
    }

    /// Sends `SIGKILL` to the app's process group. Does nothing once the exit
    /// status has been collected.
    pub fn kill(&mut self) -> io::Result<()> {
        match self.status {
            Some(_) => Ok(()),
            None => sys::kill_child_group(self.pid),
        }
    }

    /// For an app that has ended or is about to.
    fn collect(&mut self) -> io::Result<ExitStatus> {
        // While the app is not reaped, no other group can have its number.
        self.kill()?;
        let status = sys::reap(self.pid)?;
        self.status = Some(status);
        if let Some(log) = self.log.take() {
            log.finish();
        }
        Ok(status)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Nothing can be done with an error here. Waiting after a failed kill
        // could block for ever.
        if self.kill().is_ok() {
            let _ = self.wait();
        }
    }
}

/// The thread that copies an app's output to its log.
#[derive(Debug)]
struct LogThread {
    thread: JoinHandle<()>,
    stop: PipeWriter,
}

impl LogThread {
    fn start(output: PipeReader, log: File) -> io::Result<LogThread> {
        let (stopped, stop) = io::pipe()?;
        let thread = thread::Builder::new()
            .name("app-log".to_owned())
            .spawn(move || copy_output(output, &stopped, log))?;
        Ok(LogThread { thread, stop })
    }

    /// Copies what is waiting and ends the thread, whoever else still has the
    /// output open.
    fn finish(mut self) {
        // This fails only if the thread has ended and closed its end.
        let _ = self.stop.write_all(&[0]);
        // An error means it panicked, and there is nothing left to wait for.
        let _ = self.thread.join();
    }
}

/// Reads the output to its end, or until `stopped` can be read, and writes the
/// first `LOG_CAP` bytes to the log. Reading never stops at the cap, so the app
/// is never held up.
fn copy_output(mut output: PipeReader, stopped: &PipeReader, mut log: File) {
    let mut buffer = [0; 4096];
    let mut room = LOG_CAP;
    let mut stopping = false;
    let mut last = LAST_READ_CAP;
    while last > 0 {
        let Ok([waiting, stop]) = sys::readable([output.as_fd(), stopped.as_fd()], !stopping)
        else {
            return;
        };
        stopping |= stop;
        if !waiting {
            if stopping {
                return;
            }
            continue;
        }
        let length = match output.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(length) => length,
        };
        if stopping {
            last = last.saturating_sub(length);
        }
        let kept = length.min(room);
        // A log that cannot be written, as on a full disk, is given up.
        room = match buffer.get(..kept).map(|bytes| log.write_all(bytes)) {
            Some(Ok(())) => room - kept,
            _ => 0,
        };
    }
}

fn c_string(value: impl AsRef<OsStr>) -> io::Result<CString> {
    CString::new(value.as_ref().as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

/// The whole environment of an app.
fn environment(spec: &SpawnSpec) -> io::Result<Vec<CString>> {
    let library_path = spec.app_dir.join("lib");
    // The files that not every app has are numbered from 5, in the order of `start`.
    let numbers: Vec<_> = [
        ("MOGRIX_SOUND_FD", spec.sound),
        ("MOGRIX_DOCUMENT_FD", spec.document.is_some()),
        ("MOGRIX_FILES_FD", spec.reads),
        ("MOGRIX_NEAR_FD", spec.near),
    ]
    .into_iter()
    .filter(|(_, given)| *given)
    .zip(5..)
    .map(|((name, _), number)| (name, number.to_string()))
    .collect();
    let numbers = numbers.iter().map(|(name, n)| (*name, OsStr::new(n)));
    let document = spec.document.as_ref();
    let document = document.map(|document| ("MOGRIX_DOCUMENT_NAME", OsStr::new(&document.name)));
    [
        ("MOGRIX_HOST_FD", OsStr::new("3")),
        ("MOGRIX_FB_FD", OsStr::new("4")),
        ("MOGRIX_APP_DIR", spec.app_dir.as_os_str()),
        ("HOME", spec.state_dir.as_os_str()),
        ("PATH", OsStr::new("/usr/bin:/bin")),
        ("LD_LIBRARY_PATH", library_path.as_os_str()),
        ("SDL_VIDEODRIVER", OsStr::new("mogrix")),
        ("SDL_RENDER_DRIVER", OsStr::new("software")),
        ("SDL_AUDIODRIVER", OsStr::new("dummy")),
    ]
    .into_iter()
    .chain(numbers)
    .chain(document)
    .map(|(name, value)| {
        let mut entry = OsString::from(name);
        entry.push("=");
        entry.push(value);
        c_string(entry)
    })
    .collect()
}

/// A new, empty file in place of whatever had the name: a link that an app left
/// there must not be written through. Where there can be none, the app starts
/// all the same and what it says is lost.
fn new_log(path: &PathBuf) -> io::Result<File> {
    use io::ErrorKind::{NotFound, ReadOnlyFilesystem, StorageFull};
    let removed = match fs::remove_file(path) {
        Err(error) if error.kind() != NotFound => Err(error),
        _ => Ok(()),
    };
    let new = || OpenOptions::new().write(true).create_new(true).open(path);
    match removed.and_then(|()| new()) {
        Err(error) if matches!(error.kind(), ReadOnlyFilesystem | StorageFull) => {
            OpenOptions::new().write(true).open("/dev/null")
        }
        log => log,
    }
}

/// Starts an app, and makes the sockets, the frame memory and the pipe for it.
///
/// The app is sent `SIGKILL` when the *thread* that called this exits, even if
/// the process lives on, so call it from a thread that lasts as long as the app
/// should.
pub fn spawn(spec: SpawnSpec) -> io::Result<App> {
    // The app's ends are closed here on return.
    let (ends, given) = HostEnds::new(spec.gives())?;
    let process = start(
        &spec,
        &Ends {
            socket: given.socket.as_fd(),
            frame: ends.surface.fd(),
            sound: given.sound.as_ref().map(AsFd::as_fd),
            files: given.files.as_ref().map(AsFd::as_fd),
            near: given.near.as_ref().map(AsFd::as_fd),
        },
    )?;
    Ok(App { process, ends })
}

/// Starts an app with ends that somebody else made, and which the caller must
/// close. For the calling thread, as for `spawn`.
pub fn start(spec: &SpawnSpec, ends: &Ends<'_>) -> io::Result<Process> {
    let given = Gives {
        sound: ends.sound.is_some(),
        reads: ends.files.is_some(),
        near: ends.near.is_some(),
    };
    if spec.gives() != given {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if let Some(Document { name, file }) = &spec.document {
        if !manifest::plain_file_name(name) || !documents::is_read_only_file(file)? {
            let why = "the document is not a regular file open for reading alone, with a name";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        file.as_ref().seek(SeekFrom::Start(0))?;
    }
    let program = c_string(&spec.program)?;
    let mut args = vec![program.clone()];
    for arg in &spec.args {
        args.push(c_string(arg)?);
    }
    let env = environment(spec)?;

    let (output, app_output) = io::pipe()?;
    let input = File::open("/dev/null")?;
    let log = new_log(&spec.log)?;
    // Each file's place is its number in the app.
    let mut files = vec![
        input.as_fd(),
        app_output.as_fd(),
        app_output.as_fd(),
        ends.socket,
        ends.frame,
    ];
    files.extend(ends.sound);
    files.extend(spec.document.as_ref().map(|document| document.file.as_fd()));
    files.extend(ends.files);
    files.extend(ends.near);
    let pid = sys::fork_exec(&sys::Exec {
        program: &program,
        args: &args,
        env: &env,
        files: &files,
        user: spec.user.map(|user| (user.uid, user.gid)),
        max_processes: spec.max_processes,
        network: spec.network,
    })?;

    let mut process = Process {
        pid,
        status: None,
        log: None,
    };
    // On failure, dropping `process` kills and reaps the app.
    process.log = Some(LogThread::start(output, log)?);
    Ok(process)
}
