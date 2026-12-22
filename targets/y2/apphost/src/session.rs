//! A running app: its messages, its frames and its end.

use crate::proto::{FromApp, ProtoError, ToApp};
use crate::spawn::{spawn, App, SpawnSpec};
use crate::sys;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

/// How long an app has to say HELLO.
const HELLO_LIMIT: Duration = Duration::from_secs(5);
/// How long an app that has closed its socket has to exit.
const EXIT_LIMIT: Duration = Duration::from_secs(2);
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
    /// seconds.
    CloseTimeout,
    /// The host could not talk to the app. `WouldBlock` means that the app
    /// stopped reading.
    Io(io::ErrorKind),
}

/// A button of the player that goes to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Select,
    Back,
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
#[derive(Debug)]
pub struct Session {
    app: App,
    /// Readable when the app's process has ended.
    process: OwnedFd,
    /// What `fd` gives out: the socket and the process, while each has news.
    watch: sys::ReadSet,
    started: Instant,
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
    ended: bool,
    frame: Vec<u8>,
}

impl Session {
    /// Starts the app. It has 5 seconds from `now` to say HELLO.
    ///
    /// As with `spawn`, the app is killed when the calling *thread* exits.
    pub fn start(spec: SpawnSpec, now: Instant) -> io::Result<Session> {
        // An error from here on drops `app`, which kills and reaps it.
        let app = spawn(spec)?;
        let pid = libc::pid_t::try_from(app.pid()).map_err(|_| ErrorKind::InvalidData)?;
        let process = sys::process_fd(pid)?;
        let watch = sys::ReadSet::new()?;
        watch.add(app.socket())?;
        watch.add(process.as_fd())?;
        Ok(Session {
            app,
            process,
            watch,
            started: now,
            greeted: false,
            welcomed: false,
            held: [false; 2],
            waiting: Vec::new(),
            closed: false,
            hung_up: None,
            ended: false,
            frame: Vec::new(),
        })
    }

    /// Does what can be done without waiting.
    pub fn poll(&mut self, now: Instant) -> Vec<Event> {
        let mut events = Vec::new();
        if self.ended {
            self.reap();
        } else if let Err(reason) = self.step(now, &mut events) {
            self.end(reason);
            events.push(Event::Ended(reason));
        }
        events
    }

    pub fn close(&mut self, _now: Instant) {
        todo!()
    }

    pub fn send_key(&mut self, _key: Key, _down: bool, _now: Instant) {
        todo!()
    }

    pub fn send_wheel(&mut self, _clicks: i32, _now: Instant) {
        todo!()
    }

    pub fn set_visible(&mut self, _visible: bool, _now: Instant) {
        todo!()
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
        // Asked before reading: if it has ended, all it sent is waiting.
        let status = self.app.try_wait().map_err(io_reason)?;
        if !self.read(now)? {
            return Ok(());
        }
        self.answer(now, events)?;
        if let Some(status) = status {
            return Err(exit_reason(status));
        }
        match self.hung_up {
            Some(since) if now.saturating_duration_since(since) >= EXIT_LIMIT => {
                Err(Reason::HungUp)
            }
            None if !self.greeted && now.saturating_duration_since(self.started) >= HELLO_LIMIT => {
                Err(Reason::NoHello)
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
            match sys::receive_now(self.app.socket(), &mut bytes) {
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
                    self.watch.remove(self.app.socket()).map_err(io_reason)?;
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
        }
        let Some(&newest) = self.waiting.last() else {
            return Ok(());
        };
        // Before any RELEASE, after which the app may draw over it.
        self.app
            .surface()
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
        match sys::send_now(self.app.socket(), &message.encode()) {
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
            let _ = self.watch.remove(self.app.socket());
        }
        if !matches!(reason, Reason::Exited(_) | Reason::Killed(_)) {
            // A failure leaves nothing else to try; dropping tries again.
            let _ = self.app.kill();
        }
        self.reap();
    }

    /// Collects the status if it is there. Until then `fd` will tell when.
    fn reap(&mut self) {
        if matches!(self.app.try_wait(), Ok(Some(_))) {
            // Fails if already removed.
            let _ = self.watch.remove(self.process.as_fd());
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
