//! Ending every process of the app user, also those that left the app's group.
//!
//! No signal is ever sent to a number, which can pass to another process at any
//! time, nor to many processes at once: only to one that was opened first and
//! then found to be the app user's.

use std::io::{self, ErrorKind};
use std::time::Duration;

/// Whether every process of the user `uid` may be ended: not root's, not those
/// of whoever asks, and only when root asks.
pub fn check_user(_uid: u32) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// Ends every process of the user `uid`, and returns once none is left. One
/// that is left after `limit` is an error.
pub fn end_all(uid: u32, _limit: Duration) -> io::Result<()> {
    check_user(uid)
}

/// All processes, as the ending of one user's needs them.
#[cfg(test)]
trait Processes {
    type Handle;
    /// The numbers of all there are now, whoever's they are.
    fn list(&self) -> io::Result<Vec<libc::pid_t>>;
    /// Holds on to a process, whoever's it is by now. `None` if it has gone.
    fn open(&self, pid: libc::pid_t) -> io::Result<Option<Self::Handle>>;
    /// Whether the process with this number is the user's.
    fn is_theirs(&self, pid: libc::pid_t) -> io::Result<bool>;
    fn kill(&self, process: &Self::Handle) -> io::Result<()>;
    /// Whether it has ended, waiting for that at most this long.
    fn ended(&self, process: &Self::Handle, wait: Duration) -> io::Result<bool>;
}

#[cfg(test)]
fn until_none(_processes: &impl Processes, _limit: Duration) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// The real, effective, saved and file system user in a `status` file.
#[cfg(test)]
fn users(_status: &[u8]) -> impl Iterator<Item = u32> + '_ {
    std::iter::empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys;
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::time::Instant;

    const LIMIT: Duration = Duration::from_millis(200);

    /// Processes that exist only here.
    #[derive(Default)]
    struct Fake {
        alive: RefCell<Vec<libc::pid_t>>,
        killed: RefCell<Vec<libc::pid_t>>,
        lists: Cell<usize>,
        /// How often one that is killed has just forked.
        forks: Cell<usize>,
        /// Passes to somebody else's process before it is opened.
        reused: Option<libc::pid_t>,
        opened: RefCell<Vec<libc::pid_t>>,
        /// Ends by itself before it is opened, and leaves this child.
        hops: Cell<Option<(libc::pid_t, libc::pid_t)>>,
        /// Has ended but is not reaped.
        zombie: Option<libc::pid_t>,
        /// Does not end when killed.
        stuck: Option<libc::pid_t>,
        /// Not in the list of this number, counted from 1.
        unseen: Option<(libc::pid_t, usize)>,
    }

    impl Fake {
        fn of(alive: &[libc::pid_t]) -> Fake {
            Fake {
                alive: RefCell::new(alive.to_vec()),
                ..Fake::default()
            }
        }
    }

    impl Processes for Fake {
        type Handle = libc::pid_t;

        fn list(&self) -> io::Result<Vec<libc::pid_t>> {
            self.lists.set(self.lists.get() + 1);
            let mut list = self.alive.borrow().clone();
            list.retain(|&pid| self.unseen != Some((pid, self.lists.get())));
            Ok(list)
        }

        fn open(&self, pid: libc::pid_t) -> io::Result<Option<libc::pid_t>> {
            if let Some((from, to)) = self.hops.get().filter(|hop| hop.0 == pid) {
                self.hops.set(None);
                self.alive.borrow_mut().retain(|&other| other != from);
                self.alive.borrow_mut().push(to);
            }
            self.opened.borrow_mut().push(pid);
            Ok(self.alive.borrow().contains(&pid).then_some(pid))
        }

        fn is_theirs(&self, pid: libc::pid_t) -> io::Result<bool> {
            Ok(self.reused != Some(pid) || !self.opened.borrow().contains(&pid))
        }

        fn kill(&self, &pid: &libc::pid_t) -> io::Result<()> {
            self.killed.borrow_mut().push(pid);
            if self.stuck != Some(pid) {
                self.alive.borrow_mut().retain(|&other| other != pid);
            }
            if self.forks.get() > 0 {
                self.forks.set(self.forks.get() - 1);
                self.alive.borrow_mut().push(pid + 1);
            }
            Ok(())
        }

        fn ended(&self, &pid: &libc::pid_t, wait: Duration) -> io::Result<bool> {
            let ended = self.zombie == Some(pid) || !self.alive.borrow().contains(&pid);
            if !ended {
                std::thread::sleep(wait);
            }
            Ok(ended)
        }
    }

    #[test]
    fn one_that_forks_while_it_is_ended_is_ended_with_its_children() {
        let fake = Fake::of(&[10, 50]);
        fake.forks.set(20);
        until_none(&fake, LIMIT).unwrap();
        assert!(fake.alive.borrow().is_empty());
        assert_eq!(fake.killed.borrow().len(), 22);
    }

    #[test]
    fn one_that_a_list_misses_is_found_by_the_next() {
        let mut fake = Fake::of(&[10]);
        fake.unseen = Some((10, 1));
        until_none(&fake, LIMIT).unwrap();
        assert_eq!(*fake.killed.borrow(), [10]);
    }

    #[test]
    fn one_that_ends_by_itself_is_followed_to_its_child() {
        let mut fake = Fake::of(&[10]);
        fake.hops.set(Some((10, 11)));
        // The next list misses the child, which the one after it has.
        fake.unseen = Some((11, 2));
        until_none(&fake, LIMIT).unwrap();
        assert_eq!(*fake.killed.borrow(), [11]);
    }

    #[test]
    fn a_number_that_passed_to_another_process_is_left_alone() {
        let mut fake = Fake::of(&[10, 11, 12]);
        fake.reused = Some(11);
        until_none(&fake, LIMIT).unwrap();
        assert_eq!(*fake.killed.borrow(), [10, 12]);
    }

    #[test]
    fn one_that_is_not_reaped_does_not_count() {
        let mut fake = Fake::of(&[10]);
        fake.zombie = Some(10);
        until_none(&fake, LIMIT).unwrap();
        assert!(fake.killed.borrow().is_empty());
    }

    #[test]
    fn one_that_does_not_end_is_given_up_after_the_limit() {
        let mut fake = Fake::of(&[10]);
        fake.stuck = Some(10);
        let before = Instant::now();
        let error = until_none(&fake, LIMIT).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(before.elapsed() >= LIMIT);
    }

    #[test]
    fn forking_for_ever_is_given_up_after_the_limit() {
        let fake = Fake::of(&[10]);
        fake.forks.set(usize::MAX);
        let error = until_none(&fake, LIMIT).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn users_are_read_from_a_status_file() {
        let status = b"Name:\t\xff Uid: 5\\nUid:\t6\nUid:\t990\t991\t992\t993\nGid:\t7\n";
        assert_eq!(users(status).collect::<Vec<_>>(), [990, 991, 992, 993]);
        assert_eq!(users(b"").count(), 0);
        let own = fs::read("/proc/self/status").unwrap();
        assert_eq!(
            users(&own).take(3).collect::<Vec<_>>(),
            sys::own_users().unwrap()
        );
    }
}
