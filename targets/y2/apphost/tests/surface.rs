use mogrix_apphost::surface::Surface;
use std::fs::File;
use std::io::{Error, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;

const BUFFER: usize = 480 * 360 * 4;
const TOTAL: u64 = 1_382_400;

/// A second handle on the memfd, as the app would hold one.
fn app_file(surface: &Surface) -> File {
    File::from(surface.fd().try_clone_to_owned().unwrap())
}

/// Bytes that differ with position and `seed`; every alpha byte is `alpha`.
fn pattern(seed: usize, alpha: u8) -> Vec<u8> {
    (0..BUFFER)
        .map(|i| {
            if i % 4 == 3 {
                alpha
            } else {
                ((i + i / 251 + seed) % 256) as u8
            }
        })
        .collect()
}

#[test]
fn has_the_exact_size() {
    let surface = Surface::new().unwrap();
    assert_eq!(app_file(&surface).metadata().unwrap().len(), TOTAL);
}

#[test]
fn cannot_be_shrunk_or_grown() {
    let surface = Surface::new().unwrap();
    let file = app_file(&surface);
    for len in [0, TOTAL - 1, TOTAL + 1, TOTAL * 2] {
        let err = file.set_len(len).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::EPERM), "length {len}");
        assert_eq!(file.metadata().unwrap().len(), TOTAL);
    }
    // A write past the end would also grow it.
    assert!(file.write_all_at(&[1], TOTAL).is_err());
    assert_eq!(file.metadata().unwrap().len(), TOTAL);

    let fd = surface.fd().as_raw_fd();
    // SAFETY: fcntl with F_GET_SEALS takes no pointer, and fd is open.
    let seals = unsafe { libc::fcntl(fd, libc::F_GET_SEALS) };
    assert_eq!(
        seals,
        libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL
    );
    // SAFETY: fcntl with F_ADD_SEALS takes an integer, and fd is open.
    let added = unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, libc::F_SEAL_WRITE) };
    let err = Error::last_os_error();
    assert_eq!(added, -1);
    assert_eq!(err.raw_os_error(), Some(libc::EPERM));
}

#[test]
fn copy_reads_the_chosen_buffer() {
    let surface = Surface::new().unwrap();
    let file = app_file(&surface);
    let first = pattern(0, 255);
    let second = pattern(101, 255);
    assert_ne!(first, second);
    file.write_all_at(&first, 0).unwrap();
    file.write_all_at(&second, BUFFER as u64).unwrap();

    // Old contents and length of the Vec must not survive.
    let mut out = vec![7u8; 13];
    surface.copy_into(0, &mut out).unwrap();
    assert!(out == first, "buffer 0 differs");
    surface.copy_into(1, &mut out).unwrap();
    assert!(out == second, "buffer 1 differs");
    surface.copy_into(0, &mut out).unwrap();
    assert!(out == first, "buffer 0 differs on the second read");
}

#[test]
fn copy_sets_alpha_to_255() {
    let surface = Surface::new().unwrap();
    let file = app_file(&surface);
    for (buffer, alpha) in [(0u16, 0u8), (1, 128)] {
        let written = pattern(usize::from(buffer), alpha);
        let offset = u64::from(buffer) * BUFFER as u64;
        file.write_all_at(&written, offset).unwrap();

        let mut out = Vec::new();
        surface.copy_into(buffer, &mut out).unwrap();
        assert!(out == pattern(usize::from(buffer), 255), "buffer {buffer}");

        // Only the copy changes; the app's memory is left alone.
        let mut kept = vec![0u8; BUFFER];
        file.read_exact_at(&mut kept, offset).unwrap();
        assert!(kept == written, "shared buffer {buffer} was changed");
    }
}

#[test]
fn buffer_2_is_refused() {
    let surface = Surface::new().unwrap();
    for buffer in [2, 3, u16::MAX] {
        let mut out = vec![9u8; 5];
        let err = surface.copy_into(buffer, &mut out).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert_eq!(out, [9u8; 5]);
    }
}
