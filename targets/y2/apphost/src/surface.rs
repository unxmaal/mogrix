//! The shared frame memory: two 480x360 RGBA buffers in a sealed memfd.

use std::io;
use std::os::fd::BorrowedFd;

/// The host's end of the shared frame memory.
#[derive(Debug)]
pub struct Surface {}

impl Surface {
    pub fn new() -> io::Result<Surface> {
        todo!()
    }

    /// The memfd the app inherits.
    pub fn fd(&self) -> BorrowedFd<'_> {
        todo!()
    }

    /// Replaces `out` with a copy of `buffer`, every alpha byte set to 255.
    pub fn copy_into(&self, _buffer: u16, _out: &mut Vec<u8>) -> io::Result<()> {
        todo!()
    }
}
