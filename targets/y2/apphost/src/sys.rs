//! Calls into the system for processes, sockets and memory.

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

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Replaces `out` with the `count` bytes that start at `offset`.
    pub fn copy_out(&self, offset: usize, count: usize, out: &mut Vec<u8>) -> io::Result<()> {
        if offset.checked_add(count).is_none_or(|end| end > self.len) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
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
