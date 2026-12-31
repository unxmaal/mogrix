//! A running app: its messages, its frames and its end.
//!
//! The app is this process's own child, or that of `mogrix-appd`, which is asked
//! to start it and says how it ended. All the rest is the same.

use crate::client::{Connection, Heard};
use crate::proto::{FromApp, ProtoError, ToApp};
use crate::spawn::{spawn, App, Document, Gives, HostEnds, Process, SpawnSpec};
use crate::sys;
use crate::wire::{self, Answer, End, Request};
use std::fs::File;
use std::io::{self, ErrorKind, PipeReader};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// How long an app has to say HELLO, and before that the launcher to start it.
const HELLO_LIMIT: Duration = Duration::from_secs(5);
/// How long a launcher that prepares the app may say nothing. It says so once a second, but slow
/// storage may keep it from that.
const PREPARE_LIMIT: Duration = Duration::from_secs(30);
/// How long an app that has closed its socket has to exit.
const EXIT_LIMIT: Duration = Duration::from_secs(2);
/// How long an app that has been sent CLOSE has to exit.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);
/// How long an app may go without input before it is closed.
const IDLE_LIMIT: Duration = Duration::from_secs(5 * 60);
/// The same for an app with sound, which may be in use with nobody pressing.
const SOUND_IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The longest that dropping a `Session` waits for its app to be reaped.
const DROP_LIMIT: Duration = Duration::from_millis(500);
/// The most reads in one `poll`. An app that keeps the protocol has at most 3
/// messages waiting (HELLO, or a FRAME for each buffer), because no RELEASE is
/// sent until all have been read. So the 4th is refused, which ends the reading,
/// however fast the app sends. The rest is room for a reset of the socket. A
/// `poll` that does use them all sends nothing, so no buffer changes hands and
/// the next one reads on as if it were this one.
const READS: usize = 8;

/// What `Session::poll` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The launcher prepares the app, which can take long. Reported once.
    Preparing,
    /// `Session::frame` holds a new picture.
    Frame,
    /// The app is over. Reported once; nothing follows it.
    Ended(Reason),
}

/// Why an app is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// No HELLO within 5 seconds.
    NoHello,
    /// HELLO named a protocol version other than 1.
    WrongVersion(u16),
    /// The app broke the protocol.
    BadMessage(Fault),
    /// The app exited with this status.
    Exited(i32),
    /// The app was ended by this signal.
    Killed(i32),
    /// The app closed its socket and did not exit within 2 seconds.
    HungUp,
    /// The app was sent CLOSE and was killed, not having exited within 2
    /// seconds. Or it was closed while the launcher still prepared it.
    CloseTimeout,
    /// The host could not talk to the app. `WouldBlock` means that the app
    /// stopped reading.
    Io(io::ErrorKind),
    /// The launcher did not start the app, or ended it, for this reason.
    Refused(wire::Reason),
    /// The launcher ended, or did not answer within 5 seconds, before it had
    /// started the app. One that prepares it has 30 from each time it says so.
    NoLauncher,
    /// The launcher ended, and the app with it.
    LauncherGone,
}

/// A button of the player that goes to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Select,
    Back,
    /// Only an app with sound is sent this one and the two after it.
    PlayPause,
    Next,
    Previous,
}

/// How an app broke the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// A message of the wrong size or of an unknown type.
    Malformed(ProtoError),
    SecondHello,
    /// A FRAME before the host sent WELCOME.
    FrameBeforeWelcome,
    /// A FRAME for a buffer other than 0 or 1.
    NoSuchBuffer(u16),
    /// A FRAME for a buffer the host had not released.
    BufferReused(u16),
}

/// The host's side of one running app.
///
/// The main loop calls `poll` when `fd` is readable, and also at least once a
/// second, because the time limits have nothing to make `fd` readable.
///
/// Only `send_key` and `send_wheel` are input. Five minutes without any, from
/// the start or from the last, and `poll` does what `close` does. Frames and
/// visibility do not count. An app with sound has 30 minutes, and `keep_alive`
/// counts for it as input does.
///
/// Dropping it kills the app's process group and reaps the app, waiting at most
/// half a second for that. An app that takes longer to die, or a log that takes
/// longer to write, is left to a thread that finishes the work. An app of the
/// launcher's is not waited for: the launcher starts no other before it is gone.
#[derive(Debug)]
pub struct Session {
    /// First, so that the app is gone before its files are closed. Only `drop`
    /// takes it away.
    life: Option<Life>,
    ends: HostEnds,
    /// The app is one with sound.
    sound: bool,
    /// QUIET is to be sent after WELCOME.
    quieted: bool,
    /// How the app ended, once its exit status has been collected and its log is
    /// complete.
    collected: Option<Reason>,
    /// What `fd` gives out: the socket and `life`, while each has news.
    watch: sys::ReadSet,
    /// When it was asked for, and then when the launcher had started it.
    started: Instant,
    /// `Event::Preparing` has been reported.
    prepared: bool,
    greeted: bool,
    welcomed: bool,
    /// The buffers the app has sent and not been sent RELEASE for.
    held: [bool; 2],
    /// The held buffers, in the order they came.
    waiting: Vec<u16>,
    /// All that the app sent before it closed the socket has been read.
    closed: bool,
    /// Since when nothing can be sent, or nothing more will come.
    hung_up: Option<Instant>,
    /// When CLOSE was asked for.
    closing: Option<Instant>,
    /// The limit, if it is closed because nobody used it.
    unused: Option<Duration>,
    last_input: Instant,
    visible: bool,
    /// Why a message of the player's could not be sent. The next `poll` ends
    /// the app with it.
    failed: Option<Reason>,
    ended: bool,
    frame: Vec<u8>,
}

/// What keeps the app running, and tells its end.
#[derive(Debug)]
enum Life {
    Child {
        process: Process,
        /// Readable when the process has ended.
        ended: OwnedFd,
    },
    Launcher {
        connection: Connection,
        /// How often it has said that it prepares the app.
        prepares: u32,
        /// The launcher has started the app.
        started: bool,
        key_error: Option<String>,
        /// What the launcher said of a refusal.
        why: Option<String>,
    },
}

impl Life {
    /// Readable when there may be news of the end.
    fn fd(&self) -> BorrowedFd<'_> {
        match self {
            Life::Child { ended, .. } => ended.as_fd(),
            Life::Launcher { connection, .. } => connection.as_fd(),
        }
    }

    fn is_started(&self) -> bool {
        match self {
            Life::Child { .. } => true,
            Life::Launcher { started, .. } => *started,
        }
    }

    /// How often the launcher has said that it prepares the app.
    fn prepares(&self) -> u32 {
        match self {
            Life::Child { .. } => 0,
            Life::Launcher { prepares, .. } => *prepares,
        }
    }

    fn kill(&mut self) -> io::Result<()> {
        match self {
            Life::Child { process, .. } => process.kill(),
            Life::Launcher { connection, .. } => connection.give_up(),
        }
    }

    /// How the app ended, if it has.
    fn try_wait(&mut self) -> io::Result<Option<Reason>> {
        let (connection, prepares, started, key_error, why) = match self {
            Life::Child { process, .. } => return Ok(process.try_wait()?.map(exit_reason)),
            Life::Launcher {
                connection,
                prepares,
                started,
                key_error,
                why,
            } => (connection, prepares, started, key_error, why),
        };
        loop {
            let over = match connection.hear() {
                Heard::Nothing => return Ok(None),
                Heard::Answer(Answer::Preparing) => {
                    *prepares = prepares.saturating_add(1);
                    continue;
                }
                Heard::Answer(Answer::Started { key_error: error }) => {
                    *started = true;
                    *key_error = error;
                    continue;
                }
                Heard::Answer(Answer::Ended(End::Exit(code))) => Reason::Exited(code),
                Heard::Answer(Answer::Ended(End::Signal(signal))) => Reason::Killed(signal),
                Heard::Answer(Answer::Refused(refused)) => {
                    *why = Some(refused.why);
                    Reason::Refused(refused.reason)
                }
                // Nothing that was asked for: as good as no answer.
                Heard::Gone
                | Heard::Answer(
                    Answer::Installed { .. } | Answer::Removed | Answer::LastOutcome(_),
                ) => {
                    if *started {
                        Reason::LauncherGone
                    } else {
                        Reason::NoLauncher
                    }
                }
            };
            return Ok(Some(over));
        }
    }
}

impl Session {
    /// Starts the app. It has 5 seconds from `now` to say HELLO.
    ///
    /// As with `spawn`, the app is killed when the calling *thread* exits.
    pub fn start(spec: SpawnSpec, now: Instant) -> io::Result<Session> {
        // An error from here on drops `process`, which kills and reaps the app.
        let sound = spec.sound;
        let App { process, ends } = spawn(spec)?;
        let pid = libc::pid_t::try_from(process.pid()).map_err(|_| ErrorKind::InvalidData)?;
        let ended = sys::process_fd(pid)?;
        Session::new(Life::Child { process, ended }, ends, sound, now)
    }

    /// Asks the launcher at `socket` to start the app `id`, to
    /// which it `gives` these, and to hand it the key that `key` is open at, and the document. An
    /// error says that there is no launcher.
    ///
    /// The launcher has 5 seconds from `now` to answer, longer while it says that
    /// it prepares the app, and the app has 5 more to say HELLO. Everything else comes from `poll`.
    pub fn ask(
        socket: &Path,
        id: &str,
        gives: Gives,
        key: Option<&File>,
        document: Option<&Document>,
        now: Instant,
    ) -> io::Result<Session> {
        // The app's ends are closed here on return. Until the launcher has taken
        // them, the system keeps those that were sent.
        let (ends, given) = HostEnds::new(gives)?;
        let start = wire::Start {
            id: id.to_owned(),
            sound: gives.sound,
            reads: gives.reads,
            near: gives.near,
            key: key.is_some(),
            document: document.map(|document| document.name.clone()),
        };
        let mut files = vec![given.socket.as_fd(), ends.surface.fd()];
        files.extend(given.sound.as_ref().map(AsFd::as_fd));
        files.extend(key.map(AsFd::as_fd));
        files.extend(document.map(|document| document.file.as_fd()));
        files.extend(given.files.as_ref().map(AsFd::as_fd));
        files.extend(given.near.as_ref().map(AsFd::as_fd));
        let life = Life::Launcher {
            connection: Connection::ask(socket, &Request::start(start), &files)?,
            prepares: 0,
            started: false,
            key_error: None,
            why: None,
        };
        Session::new(life, ends, gives.sound, now)
    }

    fn new(life: Life, ends: HostEnds, sound: bool, now: Instant) -> io::Result<Session> {
        let watch = sys::ReadSet::new()?;
        watch.add(ends.socket.as_fd())?;
        watch.add(life.fd())?;
        Ok(Session {
            life: Some(life),
            ends,
            sound,
            quieted: false,
            collected: None,
            watch,
            started: now,
            prepared: false,
            greeted: false,
            welcomed: false,
            held: [false; 2],
            waiting: Vec::new(),
            closed: false,
            hung_up: None,
            closing: None,
            unused: None,
            last_input: now,
            visible: true,
            failed: None,
            ended: false,
            frame: Vec::new(),
        })
    }

    /// Why the launcher did not hand the app its key. Given once.
    pub fn take_key_error(&mut self) -> Option<String> {
        match &mut self.life {
            Some(Life::Launcher { key_error, .. }) => key_error.take(),
            _ => None,
        }
    }

    /// What the launcher said when it refused, for the log.
    pub fn why(&self) -> Option<&str> {
        match &self.life {
            Some(Life::Launcher { why, .. }) => why.as_deref(),
            _ => None,
        }
    }

    /// How long nobody had used the app, if it was closed for that.
    pub fn unused(&self) -> Option<Duration> {
        self.unused
    }

    /// Does what can be done without waiting.
    pub fn poll(&mut self, now: Instant) -> Vec<Event> {
        let mut events = Vec::new();
        if self.ended {
            self.reap();
        } else if let Err(reason) = self.step(now, &mut events) {
            // What `tell` met came first.
            let reason = self.failed.unwrap_or(reason);
            self.end(reason);
            events.push(Event::Ended(reason));
        }
        events
    }

    /// Asks the app to save and exit, without waiting. `poll` reports its exit
    /// status, or `CloseTimeout` if it has to be killed 2 seconds after `now`.
    /// An app not yet welcomed is sent CLOSE after WELCOME, in the same 2
    /// seconds. One that the launcher still prepares has nothing to save, and is
    /// over with the next `poll`. Asking again, or after the end, does nothing.
    pub fn close(&mut self, now: Instant) {
        if self.closing.is_some() {
            return;
        }
        self.closing = Some(now);
        if self.welcomed {
            self.tell(ToApp::Close, now);
        }
    }

    /// Whether the app has been welcomed. Before that it is sent no key.
    pub fn is_welcomed(&self) -> bool {
        self.welcomed
    }

    /// A button going down or up. It is dropped, without an error, before
    /// WELCOME, after `close` and after the end. A media button for an app
    /// without sound is dropped here, and does not count as input.
    ///
    /// This never waits. If the app has stopped reading and the socket is full,
    /// the app is killed and the next `poll` reports `Io(WouldBlock)`.
    pub fn send_key(&mut self, key: Key, down: bool, now: Instant) {
        let key = match key {
            Key::Select => 1,
            Key::Back => 2,
            // An app without sound is never sent these.
            Key::PlayPause | Key::Next | Key::Previous if !self.sound => return,
            Key::PlayPause => 3,
            Key::Next => 4,
            Key::Previous => 5,
        };
        self.input(ToApp::Key { key, down }, now);
    }

    /// Turns of the wheel, clockwise positive. Otherwise as `send_key`.
    pub fn send_wheel(&mut self, clicks: i32, now: Instant) {
        self.input(ToApp::Wheel { clicks }, now);
    }

    /// Tells an app with sound to stop it. Asked before WELCOME, it is sent
    /// after it. For an app without sound, or one that is closing or gone, this
    /// does nothing. Never waits; a full socket is as for `send_key`.
    pub fn quiet(&mut self) {
        if !self.sound || self.closing.is_some() {
            return;
        }
        if self.welcomed {
            // The time counts only if the app is found to have hung up.
            self.tell(ToApp::Quiet, Instant::now());
        } else {
            self.quieted = true;
        }
    }

    /// Puts the idle close of an app with sound off, as input at `now` would.
    /// An earlier time than the last input changes nothing, and neither does
    /// this for an app without sound.
    pub fn keep_alive(&mut self, now: Instant) {
        if self.sound {
            self.last_input = self.last_input.max(now);
        }
    }

    /// The read end of the app's sound pipe, as `App::take_sound` gives it.
    /// It can also be taken after the end.
    pub fn take_sound(&mut self) -> Option<PipeReader> {
        self.ends.sound.take()
    }

    /// The socket for the SD card, as `App::take_files` gives it.
    pub fn take_files(&mut self) -> Option<OwnedFd> {
        self.ends.files.take()
    }

    /// The socket for what is near, as `App::take_near` gives it.
    pub fn take_near(&mut self) -> Option<OwnedFd> {
        self.ends.near.take()
    }

    /// Makes `fd` readable while this file is, until it is closed. It is for the
    /// caller to read it.
    pub fn watch(&self, file: BorrowedFd<'_>) -> io::Result<()> {
        self.watch.add(file)
    }

    /// Whether the app can be seen, which it can at first. A change made before
    /// WELCOME is sent after it. Never waits; a full socket is as for
    /// `send_key`.
    pub fn set_visible(&mut self, visible: bool, now: Instant) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if self.welcomed {
            self.tell(ToApp::Visible { visible }, now);
        }
    }

    fn input(&mut self, message: ToApp, now: Instant) {
        self.last_input = now;
        if self.welcomed && self.closing.is_none() {
            self.tell(message, now);
        }
    }

    /// Sends from outside `poll`, which is left to report a failure.
    fn tell(&mut self, message: ToApp, now: Instant) {
        if self.ended || self.failed.is_some() {
            return;
        }
        if let Err(reason) = self.send(message, now) {
            self.failed = Some(reason);
            // Its end makes `fd` readable. `end` tries again if this fails.
            if let Some(life) = self.life.as_mut() {
                let _ = life.kill();
            }
        }
    }

    /// The newest picture, as 480x360 RGBA. Empty before the first one.
    pub fn frame(&self) -> &[u8] {
        &self.frame
    }

    /// Becomes readable when the app has sent something or has ended.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.watch.fd()
    }

    /// An error is the end of the app.
    fn step(&mut self, now: Instant, events: &mut Vec<Event>) -> Result<(), Reason> {
        if let Some(reason) = self.failed {
            return Err(reason);
        }
        let idle_limit = if self.sound {
            SOUND_IDLE_LIMIT
        } else {
            IDLE_LIMIT
        };
        if now.saturating_duration_since(self.last_input) >= idle_limit {
            if self.closing.is_none() {
                self.unused = Some(idle_limit);
            }
            self.close(now);
        }
        // Asked before reading: if it has ended, all it sent is waiting.
        let over = self.try_wait(now).map_err(io_reason)?;
        let prepares = self.life.as_ref().is_some_and(|life| life.prepares() > 0);
        if prepares && !self.prepared {
            self.prepared = true;
            events.push(Event::Preparing);
        }
        if !self.read(now)? {
            return Ok(());
        }
        self.answer(now, events)?;
        if let Some(over) = over {
            return Err(over);
        }
        let starting = self.life.as_ref().is_some_and(|life| !life.is_started());
        let preparing = self.prepared && starting;
        // Once closing, only the time since then counts.
        if let Some(since) = self.closing {
            return if preparing || now.saturating_duration_since(since) >= CLOSE_LIMIT {
                Err(Reason::CloseTimeout)
            } else {
                Ok(())
            };
        }
        let limit = if preparing {
            PREPARE_LIMIT
        } else {
            HELLO_LIMIT
        };
        match self.hung_up {
            Some(since) if now.saturating_duration_since(since) >= EXIT_LIMIT => {
                Err(Reason::HungUp)
            }
            None if !self.greeted && now.saturating_duration_since(self.started) >= limit => {
                Err(match &self.life {
                    Some(life) if !life.is_started() => Reason::NoLauncher,
                    _ => Reason::NoHello,
                })
            }
            _ => Ok(()),
        }
    }

    /// Takes every waiting message. False if some may be left.
    fn read(&mut self, now: Instant) -> Result<bool, Reason> {
        for _ in 0..READS {
            if self.closed {
                return Ok(true);
            }
            let mut bytes = [0; 16];
            let socket = self.ends.socket.as_fd();
            match sys::receive_now(socket, &mut bytes) {
                Ok(Some(length)) => {
                    // A longer message than the buffer is wrong anyway.
                    let message = bytes
                        .get(..length)
                        .ok_or(ProtoError::WrongSize(length))
                        .and_then(FromApp::decode)
                        .map_err(|error| Reason::BadMessage(Fault::Malformed(error)))?;
                    self.accept(message)?;
                }
                Ok(None) => {
                    self.closed = true;
                    self.hung_up.get_or_insert(now);
                    // A closed socket stays readable.
                    self.watch.remove(socket).map_err(io_reason)?;
                }
                Err(error) => match error.kind() {
                    ErrorKind::WouldBlock => return Ok(true),
                    // Reported once, ahead of what the app sent before it closed.
                    ErrorKind::ConnectionReset => {}
                    _ => return Err(io_reason(error)),
                },
            }
        }
        Ok(false)
    }

    fn accept(&mut self, message: FromApp) -> Result<(), Reason> {
        let bad = |fault| Err(Reason::BadMessage(fault));
        match message {
            FromApp::Hello { .. } if self.greeted => bad(Fault::SecondHello),
            FromApp::Hello { version: 1 } => {
                self.greeted = true;
                Ok(())
            }
            FromApp::Hello { version } => Err(Reason::WrongVersion(version)),
            FromApp::Frame { .. } if !self.welcomed => bad(Fault::FrameBeforeWelcome),
            FromApp::Frame { buffer } => match self.held.get_mut(usize::from(buffer)) {
                None => bad(Fault::NoSuchBuffer(buffer)),
                Some(true) => bad(Fault::BufferReused(buffer)),
                Some(held) => {
                    *held = true;
                    self.waiting.push(buffer);
                    Ok(())
                }
            },
        }
    }

    /// Sends what the messages read call for.
    fn answer(&mut self, now: Instant, events: &mut Vec<Event>) -> Result<(), Reason> {
        // Only now, so that a FRAME sent along with HELLO is refused.
        if self.greeted && !self.welcomed {
            self.welcomed = true;
            self.send(ToApp::Welcome, now)?;
            // What was asked for while it could not yet be told.
            if !self.visible {
                self.send(ToApp::Visible { visible: false }, now)?;
            }
            if self.quieted {
                self.send(ToApp::Quiet, now)?;
            }
            if self.closing.is_some() {
                self.send(ToApp::Close, now)?;
            }
        }
        let Some(&newest) = self.waiting.last() else {
            return Ok(());
        };
        // Before any RELEASE, after which the app may draw over it.
        self.ends
            .surface
            .copy_into(newest, &mut self.frame)
            .map_err(io_reason)?;
        events.push(Event::Frame);
        for buffer in std::mem::take(&mut self.waiting) {
            if let Some(held) = self.held.get_mut(usize::from(buffer)) {
                *held = false;
            }
            self.send(ToApp::Release { buffer }, now)?;
        }
        Ok(())
    }

    fn send(&mut self, message: ToApp, now: Instant) -> Result<(), Reason> {
        if self.hung_up.is_some() {
            return Ok(());
        }
        match sys::send_now(self.ends.socket.as_fd(), &message.encode()) {
            Ok(()) => Ok(()),
            // Gone, which is no fault of its own: its exit is what to report,
            // after whatever it sent first, which is still to be read.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
                ) =>
            {
                self.hung_up = Some(now);
                Ok(())
            }
            Err(error) => Err(io_reason(error)),
        }
    }

    fn end(&mut self, reason: Reason) {
        self.ended = true;
        if !self.closed {
            // Failure only means that `fd` stays readable.
            let _ = self.watch.remove(self.ends.socket.as_fd());
        }
        if self.collected != Some(reason) {
            if let Some(life) = self.life.as_mut() {
                // A failure leaves nothing else to try; dropping tries again.
                let _ = life.kill();
            }
        }
        self.reap();
    }

    /// Collects the status if it is there. Until then `fd` will tell when.
    fn reap(&mut self) {
        // The time counts only for an app that has yet to start.
        if matches!(self.try_wait(Instant::now()), Ok(Some(_))) {
            if let Some(life) = &self.life {
                // Fails if already removed.
                let _ = self.watch.remove(life.fd());
            }
        }
    }

    fn try_wait(&mut self, now: Instant) -> io::Result<Option<Reason>> {
        if self.collected.is_none() {
            let life = self.life.as_mut().ok_or(ErrorKind::NotFound)?;
            let before = (life.is_started(), life.prepares());
            self.collected = life.try_wait()?;
            if (life.is_started(), life.prepares()) != before {
                self.started = now;
                // Nobody can use the app before it has started.
                self.last_input = self.last_input.max(now);
            }
        }
        Ok(self.collected)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // With the status collected, there is nothing to wait for. The launcher
        // kills an app whose connection is closed, which this does.
        let Some(Life::Child { mut process, .. }) = self.life.take() else {
            return;
        };
        if self.collected.is_some() {
            return;
        }
        // A failure is tried again by `process`'s own drop.
        let _ = process.kill();
        // That drop waits for the process to die, which one in an
        // uninterruptible sleep does not, and then for the log to be written.
        // So it runs where the wait for it can be given up. If no thread can be
        // started, `process` is dropped here and now, without a limit.
        let (done, finished) = mpsc::channel();
        let reaper = thread::Builder::new()
            .name("app-reap".to_owned())
            .spawn(move || {
                drop(process);
                // Nobody is listening if the limit has passed.
                let _ = done.send(());
            });
        if let Ok(reaper) = reaper {
            if finished.recv_timeout(DROP_LIMIT).is_ok() {
                // It has nothing left to do but end.
                let _ = reaper.join();
            }
        }
    }
}

fn io_reason(error: io::Error) -> Reason {
    Reason::Io(error.kind())
}

fn exit_reason(status: ExitStatus) -> Reason {
    match (status.code(), status.signal()) {
        (Some(code), _) => Reason::Exited(code),
        (None, Some(signal)) => Reason::Killed(signal),
        (None, None) => Reason::Io(ErrorKind::InvalidData),
    }
}
