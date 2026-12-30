//! A launcher on a thread, installed apps for it, and a player that asks.
// Not every test file needs all of it.
#![allow(dead_code)]

use mogrix_apphost::appd::{serve, Config};
use mogrix_apphost::proto::{FromApp, ToApp};
use mogrix_apphost::spawn::Gives;
use mogrix_apphost::surface::Surface;
use mogrix_apphost::sys;
use mogrix_apphost::wire::{Answer, Request, Start, MAX_BYTES};
use std::fs::{self, File};
use std::io::{self, ErrorKind, PipeReader, PipeWriter};
use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, sleep, JoinHandle};
use std::time::{Duration, Instant};

/// The longest any wait may take.
pub const LIMIT: Duration = Duration::from_secs(10);
pub const TESTAPP: &str = env!("CARGO_BIN_EXE_mogrix-testapp");

pub fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + LIMIT;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        sleep(Duration::from_millis(5));
    }
}

/// Whether a process has ended, reaped or not.
pub fn is_dead(pid: u32) -> bool {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let state = stat
        .rsplit_once(") ")
        .and_then(|(_, rest)| rest.chars().next());
    matches!(state, None | Some('Z' | 'X'))
}

/// The number a file holds, once it is there with its newline.
pub fn number_in(path: &Path) -> u32 {
    until("a number in a file", || {
        fs::read_to_string(path)
            .ok()?
            .strip_suffix('\n')?
            .parse()
            .ok()
    })
}

/// One test at a time: a process that another test starts has copies of all
/// files until it runs its program, so that closing one here is not yet seen at
/// its other end.
static ALONE: Mutex<()> = Mutex::new(());

/// A folder with `apps` in it, removed when dropped.
pub struct Folder(pub PathBuf, MutexGuard<'static, ()>);

impl Folder {
    pub fn new() -> Folder {
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("appd-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir(path.join("apps")).unwrap();
        fs::create_dir(path.join("run")).unwrap();
        Folder(path, alone)
    }

    /// One that another process made. It is not removed here.
    pub fn of_parent(path: PathBuf) -> ManuallyDrop<Folder> {
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        ManuallyDrop::new(Folder(path, alone))
    }

    /// For apps that run as the launcher's own user, and players of that user.
    pub fn config(&self) -> Config {
        // SAFETY: getuid takes no arguments.
        let own = unsafe { libc::getuid() };
        assert_ne!(
            own, 0,
            "these tests are not for root: apps would run as root"
        );
        Config {
            socket: self.0.join("run/appd.sock"),
            group: None,
            players: vec![own],
            apps: self.0.join("apps"),
            app_users: None,
            max_processes: None,
            key: self.0.join("key.pub"),
            package_limit: 10 << 20,
            free_space: Arc::new(|_| Ok(1 << 40)),
            watch: None,
            ask_limit: Duration::from_secs(5),
            end_limit: Duration::from_secs(5),
        }
    }

    /// Installs a shell script as the app `id`. `more` goes into its manifest.
    pub fn install(&self, id: &str, more: &str, script: &str) {
        let folder = self.0.join("apps").join(id).join("1-00000000");
        fs::create_dir_all(&folder).unwrap();
        let manifest = format!(
            r#"{{"schema":1,"id":"{id}","name":"{id}","version":"1","build":"00000000","abi":1,
            "arch":"{}","exec":"run","payload_size":1,"payload_sha256":"{}"{more}}}"#,
            if cfg!(target_arch = "x86_64") {
                "x86_64"
            } else {
                "armv7hf"
            },
            "0".repeat(64)
        );
        fs::write(folder.join("app.json"), manifest).unwrap();
        fs::write(folder.join("run"), format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(folder.join("run"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("1-00000000", self.0.join("apps").join(id).join("current")).unwrap();
    }

    /// The test app in one of its modes.
    pub fn install_testapp(&self, id: &str, more: &str, mode: &str) {
        self.install(id, more, &format!("exec {TESTAPP} {mode}"));
    }

    /// The state folder of an app.
    pub fn home(&self, id: &str) -> PathBuf {
        self.0.join("apps/state").join(id)
    }

    pub fn socket(&self) -> PathBuf {
        self.0.join("run/appd.sock")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A launcher on a thread of its own. Dropping it stops it.
pub struct Launcher {
    thread: Option<JoinHandle<io::Result<()>>>,
    stop: Option<PipeWriter>,
    /// The number of its thread.
    pub task: libc::pid_t,
}

impl Launcher {
    pub fn start(config: Config) -> Launcher {
        let socket = config.socket.clone();
        let (stopped, stop) = io::pipe().unwrap();
        let (tell, task) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            // SAFETY: gettid takes no arguments.
            tell.send(unsafe { libc::gettid() }).unwrap();
            serve(config, stopped.as_fd())
        });
        let task = task.recv().unwrap();
        until("the launcher", || {
            if thread.is_finished() {
                return Some(());
            }
            // A connection that is given up at once.
            sys::connect(&socket).ok().map(drop)
        });
        Launcher {
            thread: Some(thread),
            stop: Some(stop),
            task,
        }
    }

    pub fn stop(mut self) -> io::Result<()> {
        self.stop = None;
        self.thread.take().unwrap().join().unwrap()
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            let result = thread.join();
            if !thread::panicking() {
                result.unwrap().unwrap();
            }
        }
    }
}

/// The next answer, or `None` if the launcher has closed.
pub fn answer(connection: BorrowedFd<'_>) -> Option<Answer> {
    until("an answer", || {
        let mut bytes = [0; MAX_BYTES];
        match sys::receive_now(connection, &mut bytes) {
            Ok(length) => Some(length.map(|length| Answer::decode(&bytes[..length]).unwrap())),
            // Reported once, ahead of what was sent before the close.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::WouldBlock | ErrorKind::ConnectionReset
                ) =>
            {
                None
            }
            Err(error) => panic!("{error}"),
        }
    })
}

/// Connects, also if many others are waiting to be accepted.
pub fn connect(socket: &Path) -> OwnedFd {
    until("room for a connection", || match sys::connect(socket) {
        Err(error) if error.kind() == ErrorKind::WouldBlock => None,
        result => Some(result.unwrap()),
    })
}

/// The player's ends of all that belongs to one app.
pub struct Player {
    pub connection: OwnedFd,
    pub host: OwnedFd,
    pub sound: PipeReader,
    /// For an app that reads the card.
    pub files: Option<OwnedFd>,
    /// For an app that sees what is near.
    pub near: Option<OwnedFd>,
}

impl Player {
    /// Asks for an app, with sound and key as given.
    pub fn ask(socket: &Path, id: &str, sound: bool, key: Option<&File>) -> Player {
        let connection = connect(socket);
        Player::ask_on(connection, id, sound, key)
    }

    pub fn ask_on(connection: OwnedFd, id: &str, sound: bool, key: Option<&File>) -> Player {
        Player::ask_with(connection, id, sound, key, None)
    }

    /// Asks for an app, with a document of this name too.
    pub fn ask_with(
        connection: OwnedFd,
        id: &str,
        sound: bool,
        key: Option<&File>,
        document: Option<(&str, &File)>,
    ) -> Player {
        let gives = Gives {
            sound,
            ..Gives::default()
        };
        Player::ask_all(connection, id, gives, key, document)
    }

    /// Asks for an app, with all that it `gives`.
    pub fn ask_all(
        connection: OwnedFd,
        id: &str,
        gives: Gives,
        key: Option<&File>,
        document: Option<(&str, &File)>,
    ) -> Player {
        let Gives { sound, reads, near } = gives;
        let surface = Surface::new().unwrap();
        let (host, app) = sys::socket_pair().unwrap();
        let (read, write) = sys::sized_pipe(16 * 1024).unwrap();
        let start = Start {
            id: id.to_owned(),
            sound,
            reads,
            near,
            key: key.is_some(),
            document: document.map(|(name, _)| name.to_owned()),
        };
        let mut files = vec![app.as_fd(), surface.fd()];
        files.extend(sound.then(|| write.as_fd()));
        files.extend(key.map(AsFd::as_fd));
        files.extend(document.map(|(_, file)| file.as_fd()));
        let (files_host, files_app) = sys::socket_pair().unwrap();
        files.extend(reads.then(|| files_app.as_fd()));
        let (near_host, near_app) = sys::socket_pair().unwrap();
        files.extend(near.then(|| near_app.as_fd()));
        // The launcher may have refused the connection by now. Its answer is
        // then there to read all the same.
        match Request::start(start).send(connection.as_fd(), &files) {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
            result => result.unwrap(),
        }
        Player {
            connection,
            host,
            sound: read,
            files: reads.then_some(files_host),
            near: near.then_some(near_host),
        }
    }

    /// Asks for an app and sees it started.
    pub fn start(socket: &Path, id: &str) -> Player {
        let player = Player::ask(socket, id, false, None);
        player.expect_started();
        player
    }

    pub fn expect_started(&self) {
        self.prepared();
    }

    /// Sees the app started, and whether the launcher had to prepare it.
    pub fn prepared(&self) -> bool {
        let mut prepared = false;
        loop {
            match self.answer() {
                Some(Answer::Preparing) => prepared = true,
                answer => {
                    assert_eq!(answer, Some(Answer::Started { key_error: None }));
                    return prepared;
                }
            }
        }
    }

    pub fn answer(&self) -> Option<Answer> {
        answer(self.connection.as_fd())
    }

    /// Takes the app's HELLO and answers it.
    pub fn welcome(&self) {
        until("HELLO", || {
            let mut bytes = [0; 8];
            sys::receive_now(self.host.as_fd(), &mut bytes).ok()?;
            assert_eq!(FromApp::decode(&bytes), Ok(FromApp::Hello { version: 1 }));
            Some(())
        });
        self.tell(ToApp::Welcome);
    }

    pub fn tell(&self, message: ToApp) {
        sys::send_now(self.host.as_fd(), &message.encode()).unwrap();
    }
}

/// Asks for something that is over with one answer. The connection stays open
/// for as long as the caller keeps it.
pub fn ask(socket: &Path, request: &Request, files: &[BorrowedFd<'_>]) -> OwnedFd {
    let connection = connect(socket);
    // As in `Player::ask_on`.
    match request.send(connection.as_fd(), files) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
        result => result.unwrap(),
    }
    connection
}
