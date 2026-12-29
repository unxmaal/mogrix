//! Moving what is installed from the folder that apps were in before.
//!
//! The player's own system has apps in that folder too. Only what our installer
//! made is taken: an app with its `current` link, and what an app's user saved.

use crate::fsys::Lock;
use crate::install::{
    delete, exists, make_folder, make_root, sync, InstallError, LOCK, STATES, TMP,
};
use crate::manifest::{reserved_id, valid_id};
use crate::users::AppUsers;
use crate::{catalog, package};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Called after each move. An error stops the work there, as a crash would.
pub type Hook<'a> = dyn FnMut() -> io::Result<()> + 'a;

/// Moves the apps below `old`, and what they saved, to `new` on the same file
/// system. What `new` has already stays as it is, and the other one where it was.
///
/// What an app saved goes first, so that no app is ever in `new` without it. One
/// that cannot be moved does not keep the others: the first error is given at the
/// end. After a stop anywhere, the next call goes on.
pub fn adopt(old: &Path, new: &Path, users: AppUsers, hook: &mut Hook) -> io::Result<()> {
    let (old_states, new_states) = (old.join(STATES), new.join(STATES));
    let saved = ids(&old_states, |state| {
        fs::symlink_metadata(state).is_ok_and(|m| m.is_dir() && users.has(m.uid()))
    })?;
    let saved = missing(saved, &new_states)?;
    let apps = ids(old, |app| is_folder(app) && catalog::release(app).is_some())?;
    let apps = missing(apps, new)?;
    if saved.is_empty() && apps.is_empty() {
        return Ok(());
    }
    make_root(new).map_err(plain)?;
    let _old = lock(old)?;
    let _new = lock(new)?;

    if !saved.is_empty() {
        make_folder(&new_states).map_err(plain)?;
        sync(new)?;
    }
    let mut failed = None;
    for id in &saved {
        match rename(id, &old_states, &new_states) {
            Ok(()) => hook()?,
            Err(error) => failed = failed.or(Some(error)),
        }
    }
    for id in &apps {
        if exists(&old_states.join(id))? && !exists(&new_states.join(id))? {
            // It would start without what it saved.
            continue;
        }
        match rename(id, old, new) {
            Ok(()) => hook()?,
            Err(error) => failed = failed.or(Some(error)),
        }
    }
    clear(old);
    failed.map_or(Ok(()), Err)
}

/// Removes what a stopped install and our programs left, and the folders if they
/// are then empty.
fn clear(old: &Path) {
    let ours = |name: &str| {
        let left = name.strip_prefix(TMP).is_some_and(valid_id);
        left || name == LOCK || package::LEFT.contains(&name)
    };
    for entry in fs::read_dir(old).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(ours) {
            // It only takes space.
            let _ = delete(&entry.path());
        }
    }
    // Both fail if anything is in there, which then stays.
    let _ = fs::remove_dir(old.join(STATES));
    let _ = fs::remove_dir(old);
}

/// The names in `folder` that an app can have and that are `ours`, in order.
fn ids(folder: &Path, ours: impl Fn(&Path) -> bool) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    if !is_folder(folder) {
        return Ok(found);
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Ok(id) = entry.file_name().into_string() {
            if valid_id(&id) && !reserved_id(&id) && ours(&entry.path()) {
                found.push(id);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Those that `folder` does not have.
fn missing(ids: Vec<String>, folder: &Path) -> io::Result<Vec<String>> {
    let mut left = Vec::new();
    for id in ids {
        if !is_folder(folder) || !exists(&folder.join(&id))? {
            left.push(id);
        }
    }
    Ok(left)
}

fn rename(id: &str, from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from.join(id), to.join(id))?;
    sync(to)?;
    sync(from)
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn lock(root: &Path) -> io::Result<Lock> {
    Lock::take(&root.join(LOCK))?.ok_or_else(|| plain(InstallError::Busy))
}

fn plain(error: InstallError) -> io::Error {
    match error {
        InstallError::Io(error) => error,
        error => io::Error::other(error.to_string()),
    }
}
