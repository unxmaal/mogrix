//! Which user an app runs as. Each app has one of its own, so that none can read what another
//! has saved.
//!
//! The owner of its folder in `state` is an app's user, and there is no other record. An app
//! that has none yet, or comes from an image where all shared one, gets the first that is free,
//! and what it saved with it. The image before takes all back in the same way.

use crate::fsys::{self, Lock};
use crate::spawn::User;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Held while a user is chosen, beside the folder `state`.
const LOCK: &str = ".users";

/// The users that apps run as. Each has a group of the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppUsers {
    /// The one that all apps had before each had its own.
    pub shared: User,
    /// The first of those for one app each.
    pub first: u32,
    /// How many of those there are. With none, all apps share one.
    pub count: u32,
}

impl AppUsers {
    /// Those on the player. No other user of the system is in the range: the system's own app
    /// platform, which is off, has 20000 to 20999.
    pub const DEVICE: AppUsers = AppUsers {
        shared: User { uid: 990, gid: 990 },
        first: 21_000,
        count: 1000,
    };

    /// All apps run as this one.
    pub const fn only(user: User) -> AppUsers {
        AppUsers {
            shared: user,
            first: 0,
            count: 0,
        }
    }

    /// Whether this is a user that apps run as, or did.
    pub fn has(&self, uid: u32) -> bool {
        uid == self.shared.uid || self.is_for_one(uid)
    }

    fn is_for_one(&self, uid: u32) -> bool {
        uid.checked_sub(self.first).is_some_and(|n| n < self.count)
    }

    /// Gives the folder `id` in `states`, which must be there, to its app's user, and says who
    /// that is. `goes_on` is as for `fsys::own_folder`.
    pub(crate) fn settle(
        &self,
        states: &Path,
        id: &str,
        goes_on: fsys::GoesOn<'_>,
    ) -> io::Result<User> {
        let own = states.join(id);
        // An install and a start may choose at the same time.
        let _lock = match states.parent() {
            Some(root) if self.count > 0 => match Lock::wait(&root.join(LOCK)) {
                // Nobody can choose one there.
                Err(error) if error.kind() == io::ErrorKind::ReadOnlyFilesystem => None,
                lock => Some(lock?),
            },
            _ => None,
        };
        let user = match self.count {
            0 => self.shared,
            _ => self.choose(states, id)?,
        };
        fsys::own_folder(&own, user, 0o700, &|uid| self.has(uid), goes_on)?;
        Ok(user)
    }

    fn choose(&self, states: &Path, id: &str) -> io::Result<User> {
        let mut taken = HashSet::new();
        for entry in fs::read_dir(states)? {
            let entry = entry?;
            if entry.file_name() != id {
                // Of a link itself, not of what it leads to.
                taken.insert(entry.metadata()?.uid());
            }
        }
        let now = fs::symlink_metadata(states.join(id))?.uid();
        let free = |uid: &u32| !taken.contains(uid);
        let uid = Some(now)
            .filter(|&uid| self.is_for_one(uid))
            .filter(free)
            .or_else(|| (0..self.count).map(|n| self.first + n).find(free))
            .ok_or_else(|| io::Error::other("there is no user left for another app"))?;
        Ok(User { uid, gid: uid })
    }
}
