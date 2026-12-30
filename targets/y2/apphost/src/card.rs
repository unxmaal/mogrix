//! What an app may see of the SD card: its folders and regular files, to read.
//!
//! The card can be slow or not answer at all, and everything here waits for it.
//! Nothing stays open between two calls, so that nothing here keeps the card from
//! being unmounted.

use crate::sys;
use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

/// The most entries in one `Page`.
pub const MAX_ENTRIES: usize = 1000;
/// The most parts of a path.
pub const MAX_PARTS: usize = 8;

/// At the top of the card: what the owner recorded with the player's microphone. No app is
/// given it, nor told of it.
const MEMOS: &CStr = c"Voice Memos";

/// The card that is there now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// What the app knows it by.
    pub id: String,
    /// Where it is mounted.
    pub root: PathBuf,
    /// The number of that mount, if it is known. In its absence whatever is at
    /// `root` counts as the card.
    pub mount: Option<u64>,
}

/// Why the app is not given what it asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    NoCard,
    OtherCard,
    NotFound,
    NotAFile,
    NotAFolder,
    /// More files are open than there may be.
    TooMany,
    BadRequest,
    Io,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
}

/// A folder or a file in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// In bytes. 0 for a folder.
    pub size: u64,
    /// In seconds since 1970.
    pub modified: i64,
}

/// A part of a folder, in the order of the bytes of the names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub entries: Vec<Entry>,
    /// There are others after these.
    pub more: bool,
    /// How many entries of the whole folder are never listed: names that are not
    /// UTF-8, and what is neither a folder nor a regular file.
    pub left_out: usize,
}

impl Card {
    /// The entries of a folder whose names come after `after`, as many as `fits`
    /// takes in turn. Given up as `NoCard` once `wanted` says no.
    ///
    /// The whole folder is read for each page, but only the names of one page are
    /// kept meanwhile.
    pub fn list(
        &self,
        path: &str,
        after: &str,
        fits: &mut dyn FnMut(&Entry) -> bool,
        wanted: &dyn Fn() -> bool,
    ) -> Result<Page, Trouble> {
        let (folder, about) = self.place(path)?;
        if about.kind != libc::S_IFDIR {
            return Err(Trouble::NotAFolder);
        }
        let memos = if path.is_empty() {
            memos(&folder)?
        } else {
            None
        };
        let hidden = memos.as_ref().map(|(_, number)| *number);
        let mut page = Page::default();
        let mut after = after.to_owned();
        loop {
            let (names, left_out) = names(&folder, &after, wanted)?;
            page.left_out = left_out;
            page.more = names.len() > MAX_ENTRIES;
            for name in names.into_iter().take(MAX_ENTRIES) {
                if !wanted() {
                    return Err(Trouble::NoCard);
                }
                if let Some(entry) = entry(&folder, about.mount, hidden, &name)? {
                    if !fits(&entry) {
                        page.more = true;
                        return Ok(page);
                    }
                    page.entries.push(entry);
                }
                after = name;
            }
            // All of these may have gone since, and an app could then not say
            // after which name it wants to go on.
            if !page.more || !page.entries.is_empty() {
                return Ok(page);
            }
        }
    }

    /// A regular file, open for reading alone. Nothing else is ever opened, so
    /// that a pipe or a device neither blocks nor notices.
    pub fn open(&self, path: &str) -> Result<File, Trouble> {
        let (place, about) = self.place(path)?;
        if about.kind != libc::S_IFREG {
            return Err(Trouble::NotAFile);
        }
        // Not by its name, which may be another file's by now.
        File::open(shown(&place)).map_err(trouble)
    }

    fn place(&self, path: &str) -> Result<(OwnedFd, sys::About), Trouble> {
        let (first, rest) = plain(path)?;
        let root = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.root)
            .map_err(|error| match error.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP) => Trouble::NoCard,
                _ => trouble(error),
            })?;
        let mount = sys::about(root.as_fd(), c"").map_err(trouble)?.mount;
        if self.mount.is_some_and(|wanted| wanted != mount) {
            return Err(Trouble::NoCard);
        }
        let top = sys::place_below(root.as_fd(), &first).map_err(trouble)?;
        let about = sys::about(top.as_fd(), c"").map_err(trouble)?;
        if memos(&root)?.is_some_and(|(_, number)| number == about.number) {
            return Err(Trouble::NotFound);
        }
        let Some(rest) = rest else {
            return Ok((top, about));
        };
        let place = sys::place_below(top.as_fd(), &rest).map_err(trouble)?;
        let about = sys::about(place.as_fd(), c"").map_err(trouble)?;
        Ok((place, about))
    }
}

/// The folder of the memos on the card with this top, and its number. FAT finds it in any case
/// and by a short name too, so it is told by its number, which holds while it is held.
fn memos(top: &impl AsFd) -> Result<Option<(OwnedFd, u64)>, Trouble> {
    let place = match sys::place_below(top.as_fd(), MEMOS).map_err(trouble) {
        Err(Trouble::NotFound) => return Ok(None),
        place => place?,
    };
    let number = sys::about(place.as_fd(), c"").map_err(trouble)?.number;
    Ok(Some((place, number)))
}

/// The first part of the path and the others, if it is empty or made of plain parts.
fn plain(path: &str) -> Result<(CString, Option<CString>), Trouble> {
    if path.is_empty() {
        return Ok((c".".to_owned(), None));
    }
    let parts = path.split('/');
    let bad = |part: &str| matches!(part, "" | "." | "..");
    if parts.clone().count() > MAX_PARTS || parts.clone().any(bad) {
        return Err(Trouble::BadRequest);
    }
    let text = |part: &str| CString::new(part).map_err(|_| Trouble::BadRequest);
    let (first, rest) = match path.split_once('/') {
        Some((first, rest)) => (first, Some(rest)),
        None => (path, None),
    };
    Ok((text(first)?, rest.map(text).transpose()?))
}

/// Where the system shows what is at this place, to open that and nothing else.
fn shown(place: &OwnedFd) -> PathBuf {
    format!("/proc/self/fd/{}", place.as_raw_fd()).into()
}

fn trouble(error: io::Error) -> Trouble {
    match error.raw_os_error() {
        // ELOOP is a link on the way and EXDEV another mount. FAT has names that
        // cannot be, which are EINVAL.
        Some(
            libc::ENOENT
            | libc::ENOTDIR
            | libc::ELOOP
            | libc::EXDEV
            | libc::ENAMETOOLONG
            | libc::EINVAL,
        ) => Trouble::NotFound,
        Some(libc::EMFILE | libc::ENFILE) => Trouble::TooMany,
        _ => Trouble::Io,
    }
}

/// The first names after `after`, one more than a page holds, and how many
/// entries of the whole folder are never listed.
fn names(
    folder: &OwnedFd,
    after: &str,
    wanted: &dyn Fn() -> bool,
) -> Result<(BTreeSet<String>, usize), Trouble> {
    let mut names = BTreeSet::new();
    let mut left_out = 0;
    for child in fs::read_dir(shown(folder)).map_err(trouble)? {
        if !wanted() {
            return Err(Trouble::NoCard);
        }
        let child = child.map_err(trouble)?;
        let kind = match child.file_type() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            kind => kind.map_err(trouble)?,
        };
        let name = child.file_name().into_string().ok();
        let Some(name) = name.filter(|_| kind.is_dir() || kind.is_file()) else {
            left_out += 1;
            continue;
        };
        let full = names.len() > MAX_ENTRIES;
        if name.as_str() > after && !(full && names.last().is_some_and(|last| *last < name)) {
            names.insert(name);
            if names.len() > MAX_ENTRIES + 1 {
                names.pop_last();
            }
        }
    }
    Ok((names, left_out))
}

/// `None` if it has gone or changed since, another mount is there, or it has the number that
/// is `hidden`.
fn entry(
    folder: &OwnedFd,
    mount: u64,
    hidden: Option<u64>,
    name: &str,
) -> Result<Option<Entry>, Trouble> {
    let path = CString::new(name).map_err(|_| Trouble::Io)?;
    let about = match sys::about(folder.as_fd(), &path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        about => about.map_err(trouble)?,
    };
    let (kind, size) = match about.kind {
        libc::S_IFDIR => (Kind::Folder, 0),
        libc::S_IFREG => (Kind::File, about.size),
        _ => return Ok(None),
    };
    let shown = about.mount == mount && Some(about.number) != hidden;
    Ok(shown.then(|| Entry {
        name: name.to_owned(),
        kind,
        size,
        modified: about.modified,
    }))
}

/// An id that is always the same for this name and does not show it.
///
/// This is FNV-1a of 128 bits. Apps keep the id, so it must not change with the
/// compiler, as the standard library's hash may.
pub fn opaque_id(name: &str) -> String {
    const START: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let hash = name.bytes().fold(START, |hash, byte| {
        (hash ^ u128::from(byte)).wrapping_mul(PRIME)
    });
    format!("{hash:032x}")
}
