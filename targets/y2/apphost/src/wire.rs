//! What the player and `mogrix-appd` say to each other, version 1.
//!
//! Over a `SOCK_SEQPACKET` socket, one JSON message to a packet, of at most
//! 4 KiB. The player sends one request, with the files it is about, and closes
//! the connection to end what it asked for. Whatever it sends is not trusted.
//!
//! ```text
//! {"version":1,"ask":{"start":{"id":"clock","sound":true,"key":false}}}
//! {"started":{"key_error":null}}
//! {"ended":{"exit":0}}      {"ended":{"signal":9}}
//! {"refused":{"reason":"busy","why":"an app is running"}}
//! ```

use crate::surface;
use crate::sys;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;

pub const VERSION: u32 = 1;
/// The most bytes a message may have.
pub const MAX_BYTES: usize = 4096;
/// The most characters kept of the text of a refusal.
pub(crate) const MAX_WHY: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    version: u32,
    ask: Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    Start(Start),
}

/// Starts an app. With it come, in this order: the app's end of a
/// `SOCK_SEQPACKET` socket pair, the frame memory, the write end of the sound
/// pipe if `sound`, and the key file open for reading if `key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub id: String,
    pub sound: bool,
    pub key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// The app runs. `key_error` says why it was not handed the key.
    Started { key_error: Option<String> },
    /// The app and every process of its user are gone. The last message.
    Ended(End),
    /// Nothing runs for this connection, or no longer. The last message.
    Refused(Refused),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Exit(i32),
    Signal(i32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refused {
    pub reason: Reason,
    /// For the log, not for the screen.
    pub why: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The peer is not the player.
    NotThePlayer,
    /// No request came in time.
    Silent,
    /// Another version of these messages.
    Version,
    /// Not a message, or one that is too long.
    BadRequest,
    /// Files that are missing, too many, or not what they should be.
    BadFiles,
    /// A second message, which ended the app.
    SecondMessage,
    /// Another app is running or being asked for.
    Busy,
    /// No such app is installed whole.
    NoSuchApp,
    /// Sound or a key that the app's manifest does not have, or no sound for
    /// one that has it.
    NotInManifest,
    /// Processes of an earlier app cannot be ended.
    Leftovers,
    /// The system did not let the app start.
    Failed,
}

impl Refused {
    pub fn new(reason: Reason, why: impl ToString) -> Refused {
        let why = why.to_string().chars().take(MAX_WHY).collect();
        Refused { reason, why }
    }
}

impl Request {
    pub fn start(start: Start) -> Request {
        Request {
            version: VERSION,
            ask: Ask::Start(start),
        }
    }

    /// Sends the request with its files.
    pub fn send(&self, socket: BorrowedFd<'_>, files: &[BorrowedFd<'_>]) -> io::Result<()> {
        sys::send_with_files(socket, &serde_json::to_vec(self)?, files)
    }

    fn decode(bytes: &[u8]) -> Result<Ask, Refused> {
        /// All that is asked of a message before its version is known.
        #[derive(Deserialize)]
        struct Versioned {
            version: u32,
        }
        let bad = |error| Refused::new(Reason::BadRequest, error);
        let Versioned { version } = serde_json::from_slice(bytes).map_err(bad)?;
        if version != VERSION {
            let why = format!("version {version} was asked for, and this is {VERSION}");
            return Err(Refused::new(Reason::Version, why));
        }
        let request: Request = serde_json::from_slice(bytes).map_err(bad)?;
        Ok(request.ask)
    }
}

impl Answer {
    /// Sends the answer without waiting. A peer that does not read is an error.
    pub fn send(&self, socket: BorrowedFd<'_>) -> io::Result<()> {
        sys::send_now(socket, &serde_json::to_vec(self)?)
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Answer> {
        Ok(serde_json::from_slice(bytes)?)
    }
}

/// The files of a start, each looked at and found to be what it should be.
#[derive(Debug)]
pub struct Handed {
    pub socket: OwnedFd,
    pub frame: OwnedFd,
    pub sound: Option<OwnedFd>,
    pub key: Option<File>,
}

impl Handed {
    fn check(start: &Start, files: Vec<OwnedFd>) -> Result<Handed, Refused> {
        let (got, wanted) = (
            files.len(),
            2 + usize::from(start.sound) + usize::from(start.key),
        );
        let count = || {
            let why = format!("{got} files came, and {wanted} were to come");
            Refused::new(Reason::BadFiles, why)
        };
        if got != wanted {
            return Err(count());
        }
        let mut files = files.into_iter();
        let socket = files.next().ok_or_else(count)?;
        let frame = files.next().ok_or_else(count)?;
        let mut optional = |wanted: bool| wanted.then(|| files.next().ok_or_else(count));
        let sound = optional(start.sound).transpose()?;
        let key = optional(start.key).transpose()?.map(File::from);

        // An error is that of a question which does not suit the file.
        let must = |good: io::Result<bool>, why| match good {
            Ok(true) => Ok(()),
            _ => Err(Refused::new(Reason::BadFiles, why)),
        };
        must(
            sys::is_pair_end(socket.as_fd()),
            "the socket is not an end of a packet socket pair",
        )?;
        must(
            sys::is_shared_memory(frame.as_fd(), surface::BYTES),
            "the frame memory is not a sealed memfd of the right size",
        )?;
        if let Some(sound) = &sound {
            must(
                is_pipe_writer(sound),
                "the sound file is not the write end of a pipe",
            )?;
        }
        if let Some(key) = &key {
            must(
                is_readable_file(key),
                "the key is not a regular file open for reading",
            )?;
        }
        Ok(Handed {
            socket,
            frame,
            sound,
            key,
        })
    }
}

fn is_pipe_writer(file: &OwnedFd) -> io::Result<bool> {
    let kind = File::from(file.try_clone()?).metadata()?.file_type();
    Ok(kind.is_fifo() && sys::access(file.as_fd())? == Some(libc::O_WRONLY))
}

fn is_readable_file(file: &File) -> io::Result<bool> {
    let access = sys::access(file.as_fd())?;
    Ok(file.metadata()?.is_file() && matches!(access, Some(libc::O_RDONLY | libc::O_RDWR)))
}

/// Takes the one request of a connection, which must be waiting. `None` if the
/// peer has closed. No file that came with a refused one stays open.
pub fn receive(socket: BorrowedFd<'_>) -> Result<Option<(Start, Handed)>, Refused> {
    let mut bytes = [0; MAX_BYTES];
    let packet = sys::receive_with_files(socket, &mut bytes)
        .map_err(|error| Refused::new(Reason::Failed, error))?;
    let Some(packet) = packet else {
        return Ok(None);
    };
    let message = bytes
        .get(..packet.length)
        .ok_or_else(|| Refused::new(Reason::BadRequest, "the message was cut off"))?;
    if packet.files_cut {
        let why = format!("more than {} files came", sys::MAX_FILES);
        return Err(Refused::new(Reason::BadFiles, why));
    }
    let Ask::Start(start) = Request::decode(message)?;
    let handed = Handed::check(&start, packet.files)?;
    Ok(Some((start, handed)))
}
