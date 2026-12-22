//! Calls into the system for processes, sockets and memory: the host's side,
//! and the side an app uses on what it inherited.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::ptr::{self, NonNull};

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// A memfd of fixed size, mapped shared.
///
/// Another process may write the memory at any time, so no reference to it is
/// ever made; it is only copied out through raw pointers.
#[derive(Debug)]
pub struct SharedMemory {
    fd: OwnedFd,
    map: NonNull<u8>,
    len: usize,
}

impl SharedMemory {
    /// Makes `len` zero bytes and seals the memfd so its size cannot change.
    pub fn new(len: usize) -> io::Result<SharedMemory> {
        let size = libc::off_t::try_from(len).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: the name is a NUL-terminated string that outlives the call.
        let raw = check(unsafe {
            libc::memfd_create(
                c"mogrix-fb".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        })?;
        // SAFETY: memfd_create returned a new descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: ftruncate takes no pointer, and fd is open.
        check(unsafe { libc::ftruncate(fd.as_raw_fd(), size) })?;
        let seals = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
        // SAFETY: F_ADD_SEALS takes an integer, and fd is open.
        check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, seals) })?;
        SharedMemory::map(fd, len)
    }

    /// Maps a memfd the host made, which must be `len` bytes long and sealed
    /// against shrinking.
    pub fn open(fd: OwnedFd, len: usize) -> io::Result<SharedMemory> {
        // SAFETY: F_GET_SEALS takes no pointer, and fd is open.
        let seals = check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) })?;
        // SAFETY: an all-zero stat is a valid value for fstat to overwrite.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: stat is valid for writing, and fd is open.
        check(unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) })?;
        if seals & libc::F_SEAL_SHRINK == 0 || usize::try_from(stat.st_size) != Ok(len) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        SharedMemory::map(fd, len)
    }

    fn map(fd: OwnedFd, len: usize) -> io::Result<SharedMemory> {
        // SAFETY: a new mapping at an address the kernel chooses; fd is open.
        let map = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let map = NonNull::new(map.cast::<u8>()).ok_or(io::ErrorKind::Other)?;
        Ok(SharedMemory { fd, map, len })
    }

    /// Replaces the bytes that start at `offset` with `bytes`.
    pub fn copy_in(&mut self, offset: usize, bytes: &[u8]) -> io::Result<()> {
        self.check_range(offset, bytes.len())?;
        // SAFETY: the target range was checked against the mapping, whose size
        // is sealed, and `bytes` cannot overlap the mapping.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), self.map.as_ptr().add(offset), bytes.len());
        }
        Ok(())
    }

    fn check_range(&self, offset: usize, count: usize) -> io::Result<()> {
        if offset.checked_add(count).is_none_or(|end| end > self.len) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Replaces `out` with the `count` bytes that start at `offset`.
    pub fn copy_out(&self, offset: usize, count: usize, out: &mut Vec<u8>) -> io::Result<()> {
        self.check_range(offset, count)?;
        out.clear();
        out.reserve(count);
        // SAFETY: the source range was checked against the mapping, whose size
        // is sealed. `out` has room for `count` bytes, cannot overlap the
        // mapping, and holds `count` initialised bytes after the copy.
        unsafe {
            ptr::copy_nonoverlapping(self.map.as_ptr().add(offset), out.as_mut_ptr(), count);
            out.set_len(count);
        }
        Ok(())
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // SAFETY: this is the mapping made in `new`, unmapped only here.
        unsafe { libc::munmap(self.map.as_ptr().cast(), self.len) };
    }
}

/// A copy of the descriptor whose number is in the environment variable `name`.
pub fn inherited_fd(name: &str) -> io::Result<OwnedFd> {
    let number: libc::c_int = std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|&number| number > 2)
        .ok_or_else(|| io::Error::other(format!("{name} is not a file number")))?;
    // SAFETY: F_DUPFD_CLOEXEC takes an integer. It fails if `number` is not open.
    let raw = check(unsafe { libc::fcntl(number, libc::F_DUPFD_CLOEXEC, 3) })?;
    // SAFETY: fcntl returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// The app's end of the host socket.
#[derive(Debug)]
pub struct AppSocket {
    fd: OwnedFd,
}

impl AppSocket {
    pub fn new(fd: OwnedFd) -> AppSocket {
        AppSocket { fd }
    }

    /// Sends one message, waiting for room.
    pub fn send(&self, message: &[u8]) -> io::Result<()> {
        // SAFETY: the buffer is valid for its length, and fd is open.
        retry(|| unsafe {
            libc::send(
                self.fd.as_raw_fd(),
                message.as_ptr().cast(),
                message.len(),
                libc::MSG_NOSIGNAL,
            )
        })?;
        Ok(())
    }

    /// Waits for one message and returns its real length, even if that is more
    /// than `out` holds. 0 means the host closed the socket.
    pub fn receive(&self, out: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the buffer is valid for its length, and fd is open.
        retry(|| unsafe {
            libc::recv(
                self.fd.as_raw_fd(),
                out.as_mut_ptr().cast(),
                out.len(),
                libc::MSG_TRUNC,
            )
        })
    }
}

/// Runs a call that returns a length or -1, again if a signal interrupted it.
fn retry(mut call: impl FnMut() -> libc::ssize_t) -> io::Result<usize> {
    loop {
        match usize::try_from(call()) {
            Ok(n) => return Ok(n),
            Err(_) => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
}

/// Forks a child that only sleeps until it is killed, and returns its id.
pub fn fork_sleeper() -> io::Result<libc::pid_t> {
    // SAFETY: the child calls nothing but pause, which is async-signal-safe.
    let pid = check(unsafe { libc::fork() })?;
    if pid == 0 {
        loop {
            // SAFETY: pause takes no arguments.
            unsafe { libc::pause() };
        }
    }
    Ok(pid)
}
