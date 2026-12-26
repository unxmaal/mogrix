//! The shared frame memory: two 480x360 RGBA buffers in a sealed memfd.

use crate::sys::SharedMemory;
use std::io;
use std::os::fd::BorrowedFd;

const BUFFER_BYTES: usize = 480 * 360 * 4;
const BUFFERS: u16 = 2;
/// The size of the whole memfd.
pub const BYTES: usize = BUFFER_BYTES * BUFFERS as usize;

/// The host's end of the shared frame memory.
#[derive(Debug)]
pub struct Surface {
    memory: SharedMemory,
}

impl Surface {
    pub fn new() -> io::Result<Surface> {
        let memory = SharedMemory::new(BYTES)?;
        Ok(Surface { memory })
    }

    /// The memfd the app inherits.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.memory.fd()
    }

    /// Replaces `out` with a copy of `buffer`, every alpha byte set to 255.
    pub fn copy_into(&self, buffer: u16, out: &mut Vec<u8>) -> io::Result<()> {
        if buffer >= BUFFERS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let offset = usize::from(buffer) * BUFFER_BYTES;
        self.memory.copy_out(offset, BUFFER_BYTES, out)?;
        for pixel in out.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Ok(())
    }
}
