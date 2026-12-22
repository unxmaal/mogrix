//! A running app: its messages, its frames and its end.

use crate::proto::ProtoError;
use crate::spawn::{spawn, App, SpawnSpec};
use std::io;
use std::os::fd::BorrowedFd;
use std::time::Instant;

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
    /// The host could not talk to the app. `WouldBlock` means that the app
    /// stopped reading.
    Io(io::ErrorKind),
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
#[derive(Debug)]
pub struct Session {
    app: App,
}

impl Session {
    /// Starts the app. It has 5 seconds from `now` to say HELLO.
    pub fn start(spec: SpawnSpec, now: Instant) -> io::Result<Session> {
        let _ = now;
        Ok(Session { app: spawn(spec)? })
    }

    /// Does what can be done without waiting.
    pub fn poll(&mut self, now: Instant) -> Vec<Event> {
        let _ = now;
        todo!()
    }

    /// The newest picture, as 480x360 RGBA. Empty before the first one.
    pub fn frame(&self) -> &[u8] {
        &[]
    }

    /// Becomes readable when `poll` has something to do.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.app.socket()
    }
}
