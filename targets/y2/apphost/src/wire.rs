//! What the player and `mogrix-appd` say to each other, version 1.
//!
//! Over a `SOCK_SEQPACKET` socket, one JSON message to a packet, of at most
//! 4 KiB. The player sends one request, with the files it is about, and closes
//! the connection to end what it asked for. Whatever it sends is not trusted.
//!
//! ```text
//! {"version":1,"ask":{"start":{"id":"clock","sound":true,"key":false}}}
//! {"version":1,"ask":{"start":{"id":"reader","sound":false,"key":false,"document":"A.epub"}}}
//! {"version":1,"ask":{"start":{"id":"tape","sound":false,"key":false,"reads":true}}}
//! {"version":1,"ask":"install"}
//! {"version":1,"ask":{"remove":{"id":"clock","state":false}}}
//! {"version":1,"ask":"last_outcome"}
//! "preparing"
//! {"started":{"key_error":null}}
//! {"ended":{"exit":0}}      {"ended":{"signal":9}}
//! {"installed":{"name":"Clock","left_over":null}}
//! "removed"
//! {"last_outcome":{"removed":"clock","answer":"removed"}}
//! {"refused":{"reason":"busy","why":"an app is running"}}
//! {"refused":{"reason":{"no_space":{"needed":9,"free":1}},"why":"..."}}
//! ```

use crate::documents;
use crate::surface;
use crate::sys;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;

/// Where the launcher listens on the player.
pub const SOCKET: &str = "/run/mogrix/appd.sock";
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
    /// Installs the package that comes with it, a file open for reading, or
    /// updates its app.
    Install,
    Remove(Remove),
    /// How the last install or removal ended whose player had gone. Each is
    /// told once.
    LastOutcome,
}

/// Removes an app. No file comes with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    pub id: String,
    /// What the app saved goes too.
    pub state: bool,
}

/// Starts an app. With it come, in this order: the app's end of a
/// `SOCK_SEQPACKET` socket pair, the frame memory, the write end of the sound
/// pipe if `sound`, the key file open for reading if `key`, the document open for
/// reading alone if `document`, and the app's end of another such socket pair if
/// `reads`, and of one more if `near`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub id: String,
    pub sound: bool,
    pub key: bool,
    /// The name of the document that comes with it, never a path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    /// The app is to read the SD card.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reads: bool,
    /// The app is to see what is near.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub near: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// What the app has saved is being given to its user, which can take long. Said again for as
    /// long as that goes on; `Started` or `Refused` follows.
    Preparing,
    /// The app runs. `key_error` says why it was not handed the key.
    Started { key_error: Option<String> },
    /// The app and every process of its user are gone. The last message.
    Ended(End),
    /// The last message.
    Installed {
        /// The app's name.
        name: String,
        /// Why old files are still there.
        left_over: Option<String>,
    },
    /// The last message.
    Removed,
    /// `None` if there is none that was not told. The last message.
    LastOutcome(Option<Outcome>),
    /// Nothing is done for this connection, or no longer. The last message.
    Refused(Refused),
}

/// How an install or a removal ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    /// The id of the app that was to be removed. `None`: it was an install.
    pub removed: Option<String>,
    /// What the player would have been told.
    pub answer: Box<Answer>,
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
    /// No such app is installed whole, or there is nothing to remove.
    NoSuchApp,
    /// Sound, a key, a document, the SD card or what is near, which the app's manifest does not
    /// have, or none of sound, card and what is near for one that has it.
    NotInManifest,
    /// Processes of an earlier app cannot be ended.
    Leftovers,
    /// The app to start is being installed or removed.
    Updating,
    /// The app to install or remove is running.
    AppRunning,
    /// Another install or removal is under way.
    Underway,
    /// This player has no key to check packages with.
    NoKey,
    /// The key did not sign the package.
    NotSigned,
    /// The package is not whole, or was changed.
    Damaged,
    /// The package is signed and whole, but cannot be installed here.
    BadPackage,
    /// So many bytes must be free, and so many are.
    NoSpace { needed: u64, free: u64 },
    /// The disk became full.
    DiskFull,
    /// The player left, or the launcher ends, before anything was changed.
    Stopped,
    /// The system did not let it be done.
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
        Request::new(Ask::Start(start))
    }

    pub fn install() -> Request {
        Request::new(Ask::Install)
    }

    pub fn remove(remove: Remove) -> Request {
        Request::new(Ask::Remove(remove))
    }

    pub fn last_outcome() -> Request {
        Request::new(Ask::LastOutcome)
    }

    fn new(ask: Ask) -> Request {
        let version = VERSION;
        Request { version, ask }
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
    pub document: Option<File>,
    /// The socket for the SD card.
    pub files: Option<OwnedFd>,
    /// The socket for what is near.
    pub near: Option<OwnedFd>,
}

impl Handed {
    fn check(start: &Start, files: Vec<OwnedFd>) -> Result<Handed, Refused> {
        let wanted = 2
            + usize::from(start.sound)
            + usize::from(start.key)
            + usize::from(start.document.is_some())
            + usize::from(start.reads)
            + usize::from(start.near);
        let mut files = counted(files, wanted)?;
        let mut next = || files.next().ok_or_else(|| miscounted(0, wanted));
        let socket = next()?;
        let frame = next()?;
        let sound = start.sound.then(&mut next).transpose()?;
        let key = start.key.then(&mut next).transpose()?.map(File::from);
        let document = start.document.is_some().then(&mut next).transpose()?;
        let document = document.map(File::from);
        let card = start.reads.then(&mut next).transpose()?;
        let near = start.near.then(&mut next).transpose()?;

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
        if let Some(document) = &document {
            must(
                documents::is_read_only_file(document),
                "the document is not a regular file open for reading alone",
            )?;
        }
        if let Some(card) = &card {
            must(
                sys::is_pair_end(card.as_fd()),
                "the socket for the card is not an end of a packet socket pair",
            )?;
        }
        if let Some(near) = &near {
            must(
                sys::is_pair_end(near.as_fd()),
                "the socket for what is near is not an end of a packet socket pair",
            )?;
        }
        Ok(Handed {
            socket,
            frame,
            sound,
            key,
            document,
            files: card,
            near,
        })
    }
}

/// These files, if there are as many as there must be.
fn counted(files: Vec<OwnedFd>, wanted: usize) -> Result<impl Iterator<Item = OwnedFd>, Refused> {
    if files.len() == wanted {
        Ok(files.into_iter())
    } else {
        Err(miscounted(files.len(), wanted))
    }
}

fn miscounted(got: usize, wanted: usize) -> Refused {
    let why = format!("{got} files came, and {wanted} were to come");
    Refused::new(Reason::BadFiles, why)
}

/// An error is that of a question which does not suit the file.
fn must(good: io::Result<bool>, why: &str) -> Result<(), Refused> {
    match good {
        Ok(true) => Ok(()),
        _ => Err(Refused::new(Reason::BadFiles, why)),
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

/// A request with its files, which are what they should be.
#[derive(Debug)]
pub enum Asked {
    Start(Start, Handed),
    /// The package.
    Install(File),
    Remove(Remove),
    LastOutcome,
}

/// Takes the one request of a connection, which must be waiting. `None` if the
/// peer has closed. No file that came with a refused one stays open.
pub fn receive(socket: BorrowedFd<'_>) -> Result<Option<Asked>, Refused> {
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
    let asked = match Request::decode(message)? {
        Ask::Start(start) => {
            let handed = Handed::check(&start, packet.files)?;
            Asked::Start(start, handed)
        }
        Ask::Install => {
            let mut files = counted(packet.files, 1)?;
            let package = files.next().ok_or_else(|| miscounted(0, 1))?.into();
            must(
                is_readable_file(&package),
                "the package is not a regular file open for reading",
            )?;
            Asked::Install(package)
        }
        Ask::Remove(remove) => {
            drop(counted(packet.files, 0)?);
            Asked::Remove(remove)
        }
        Ask::LastOutcome => {
            drop(counted(packet.files, 0)?);
            Asked::LastOutcome
        }
    };
    Ok(Some(asked))
}
