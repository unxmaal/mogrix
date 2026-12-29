//! Ending every process of the users that apps run as, also those that left the app's group.
//!
//! No signal is ever sent to a number, which can pass to another process at any
//! time, nor to many processes at once: only to one that was opened first and
//! then found to be the app user's.

use crate::sys;
use crate::users::AppUsers;
use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

/// Whether every process of these users may be ended: not root's, not those
/// of whoever asks, and only when root asks.
pub fn check_users(users: AppUsers) -> io::Result<()> {
    let refuse = |why| Err(io::Error::new(ErrorKind::InvalidInput, why));
    let own = sys::own_users()?;
    if users.has(0) {
        refuse("the app user must not be root")
    } else if own.iter().any(|&uid| users.has(uid)) {
        refuse("the app user must not be the launcher's own")
    } else if own != [0; 3] {
        refuse("only root can end the app user's processes")
    } else {
        Ok(())
    }
}

/// Ends every process of these users, and returns once none is left. One
/// that is left after `limit` is an error.
pub fn end_all(users: AppUsers, limit: Duration) -> io::Result<()> {
    check_users(users)?;
    until_none(&Proc { users }, limit)
}

/// All processes, as the ending of some users' needs them.
trait Processes {
    type Handle;
    /// The numbers of all there are now, whoever's they are.
    fn list(&self) -> io::Result<Vec<libc::pid_t>>;
    /// Holds on to a process, whoever's it is by now. `None` if it has gone.
    fn open(&self, pid: libc::pid_t) -> io::Result<Option<Self::Handle>>;
    /// Whether the process with this number is one of the users'.
    fn is_theirs(&self, pid: libc::pid_t) -> io::Result<bool>;
    fn kill(&self, process: &Self::Handle) -> io::Result<()>;
    /// Whether it has ended, waiting for that at most this long.
    fn ended(&self, process: &Self::Handle, wait: Duration) -> io::Result<bool>;
}

fn until_none(processes: &impl Processes, limit: Duration) -> io::Result<()> {
    let end = Instant::now() + limit;
    let left = || end.saturating_duration_since(Instant::now());
    // Ended before, and not reaped since.
    let mut dead = HashSet::new();
    // A process can fork and end while the list is read, so that neither it nor
    // its child is seen. One quiet round is therefore not believed.
    let mut quiet = 0;
    while quiet < 2 {
        let mut killed = Vec::new();
        let mut moving = false;
        for pid in processes.list()? {
            if !processes.is_theirs(pid)? {
                continue;
            }
            // One that ends right here may have left a child.
            let Some(process) = processes.open(pid)? else {
                moving = true;
                continue;
            };
            if processes.ended(&process, Duration::ZERO)? {
                moving |= dead.insert(pid);
                continue;
            }
            moving = true;
            // Asked again, as the number may have passed to another process
            // before it was opened. If it does so from here on, the signal goes
            // to nobody.
            if processes.is_theirs(pid)? {
                processes.kill(&process)?;
                killed.push(process);
            }
        }
        for process in killed {
            if !processes.ended(&process, left())? {
                return Err(ErrorKind::TimedOut.into());
            }
        }
        quiet = if moving { 0 } else { quiet + 1 };
        if moving && left().is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
    }
    Ok(())
}

struct Proc {
    users: AppUsers,
}

impl Processes for Proc {
    type Handle = OwnedFd;

    fn list(&self) -> io::Result<Vec<libc::pid_t>> {
        let mut found = Vec::new();
        for entry in fs::read_dir("/proc")? {
            let name = entry?.file_name();
            if let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) {
                found.push(pid);
            }
        }
        Ok(found)
    }

    fn open(&self, pid: libc::pid_t) -> io::Result<Option<OwnedFd>> {
        opened(sys::process_fd(pid))
    }

    fn is_theirs(&self, pid: libc::pid_t) -> io::Result<bool> {
        // Not the owner of the folder: that is root for a process that must not
        // be looked into. And not as text: the name in it is the app's to choose.
        match fs::read(format!("/proc/{pid}/status")) {
            Ok(status) => Ok(users(&status).any(|uid| self.users.has(uid))),
            Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn kill(&self, process: &OwnedFd) -> io::Result<()> {
        sys::kill_process(process.as_fd())
    }

    fn ended(&self, process: &OwnedFd, wait: Duration) -> io::Result<bool> {
        // Also true of one that only waits to be reaped, but not while another
        // of its threads runs.
        let ready = sys::wait_readable(&[Some(process.as_fd())], Some(wait))?;
        Ok(ready == [true])
    }
}

/// What came of opening a process, `None` if it has gone.
fn opened<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        // The second is for one that is reaped just as its number is looked up,
        // which later kernels say with the third.
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ESRCH | libc::EINVAL | libc::ENOENT)
            ) =>
        {
            Ok(None)
        }
        result => result.map(Some),
    }
}

/// The real, effective, saved and file system user in a `status` file.
fn users(status: &[u8]) -> impl Iterator<Item = u32> + '_ {
    status
        .split(|&byte| byte == b'\n')
        .find_map(|line| line.strip_prefix(b"Uid:"))
        .unwrap_or_default()
        .split(u8::is_ascii_whitespace)
        .filter_map(|word| std::str::from_utf8(word).ok()?.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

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
    fn one_that_goes_while_it_is_opened_is_gone() {
        for gone in [libc::ESRCH, libc::EINVAL, libc::ENOENT] {
            let result: io::Result<()> = Err(io::Error::from_raw_os_error(gone));
            assert_eq!(opened(result).unwrap(), None, "{gone}");
        }
        let full: io::Result<()> = Err(io::Error::from_raw_os_error(libc::EMFILE));
        assert!(opened(full).is_err());

        // The number of a thread is one that names no process.
        let (tell, task) = std::sync::mpsc::channel();
        let (wait, waiting) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            // SAFETY: gettid takes no arguments.
            tell.send(unsafe { libc::gettid() }).unwrap();
            let _ = waiting.recv();
        });
        let found = Proc {
            users: AppUsers::only(crate::spawn::User { uid: 0, gid: 0 }),
        }
        .open(task.recv().unwrap());
        drop(wait);
        thread.join().unwrap();
        assert!(found.unwrap().is_none());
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
