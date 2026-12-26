//! The player's end of a connection to `mogrix-appd`.
//!
//! `wire` has the messages. Nothing here waits.

use crate::sys;
use crate::wire::{Answer, Request, MAX_BYTES};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

/// What there is to read from the launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    Nothing,
    Answer(Answer),
    /// The launcher has closed, or cannot be understood. Nothing more comes.
    Gone,
}

/// A connection that has asked for one thing, which lasts as long as it does.
#[derive(Debug)]
pub struct Connection(OwnedFd);

impl Connection {
    /// Asks the launcher at `path`, and sends copies of `files` with it. An
    /// error says that there is no launcher, or one that is stuck.
    pub fn ask(path: &Path, request: &Request, files: &[BorrowedFd<'_>]) -> io::Result<Connection> {
        let socket = sys::connect(path)?;
        match request.send(socket.as_fd(), files) {
            // Refused before it was asked. The answer says why.
            Err(error) if is_closed(&error) => {}
            result => result?,
        }
        Ok(Connection(socket))
    }

    pub fn hear(&self) -> Heard {
        loop {
            let mut bytes = [0; MAX_BYTES];
            return match sys::receive_now(self.0.as_fd(), &mut bytes) {
                Ok(Some(length)) => bytes
                    .get(..length)
                    .and_then(|bytes| Answer::decode(bytes).ok())
                    .map_or(Heard::Gone, Heard::Answer),
                Ok(None) => Heard::Gone,
                Err(error) => match error.kind() {
                    ErrorKind::WouldBlock => Heard::Nothing,
                    // Reported once, ahead of what was sent before the close.
                    ErrorKind::ConnectionReset => continue,
                    _ => Heard::Gone,
                },
            };
        }
    }

    /// Ends what was asked for. The launcher still says how it ended.
    pub fn give_up(&self) -> io::Result<()> {
        match sys::stop_sending(self.0.as_fd()) {
            // It is over already.
            Err(error) if error.kind() == ErrorKind::NotConnected => Ok(()),
            result => result,
        }
    }
}

impl AsFd for Connection {
    /// Readable while there is something to hear.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

fn is_closed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
    )
}
