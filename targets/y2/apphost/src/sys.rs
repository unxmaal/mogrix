//! Calls into the system for processes, sockets and memory: the host's side,
//! and the side an app uses on what it inherited.

use crate::filter::Filter;
use std::ffi::{CStr, CString};
use std::fs;
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{chown, FileTypeExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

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

// SAFETY: the mapping and the descriptor are owned by this value alone, and
// neither is tied to the thread that made it.
unsafe impl Send for SharedMemory {}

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

/// A pipe that holds exactly `bytes`, both ends closed on exec. Reading does
/// not block; writing does.
pub fn sized_pipe(bytes: libc::c_int) -> io::Result<(io::PipeReader, io::PipeWriter)> {
    let (read, write) = io::pipe()?;
    // SAFETY: F_SETPIPE_SZ takes an integer, and the file is open.
    let got = check(unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETPIPE_SZ, bytes) })?;
    if got != bytes {
        return Err(io::Error::other(format!(
            "a pipe of {bytes} bytes was asked for, and one of {got} given"
        )));
    }
    // Each end has flags of its own. A new pipe has no others to keep.
    // SAFETY: F_SETFL takes an integer, and the file is open.
    check(unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) })?;
    Ok((read, write))
}

/// A connected pair of `SOCK_SEQPACKET` sockets, closed on exec.
pub fn socket_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut pair = [0; 2];
    // SAFETY: pair has room for the two descriptors.
    check(unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            pair.as_mut_ptr(),
        )
    })?;
    // SAFETY: socketpair returned two new descriptors that nothing else owns.
    Ok(unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) })
}

/// Everything a new process is given.
pub struct Exec<'a> {
    pub program: &'a CStr,
    /// All arguments, the program's own name first.
    pub args: &'a [CString],
    /// The whole environment, as `NAME=value`.
    pub env: &'a [CString],
    /// The files that become numbers 0 and up, the only ones left open.
    pub files: &'a [BorrowedFd<'a>],
    pub user: Option<(libc::uid_t, libc::gid_t)>,
    pub max_processes: Option<u32>,
    /// It may use the network.
    pub network: bool,
}

/// Copies are numbered from here, so that putting one on its number cannot
/// overwrite another that is still needed. There must be fewer files than this.
const FIRST_COPY: libc::c_int = 10;

fn high_copy(fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    // SAFETY: F_DUPFD_CLOEXEC takes an integer, and fd is open.
    let raw = check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, FIRST_COPY) })?;
    // SAFETY: fcntl returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn pointers(strings: &[CString]) -> Vec<*const libc::c_char> {
    strings
        .iter()
        .map(|string| string.as_ptr())
        .chain([ptr::null()])
        .collect()
}

/// Forks and runs `exec.program` in a process group of its own, and returns its
/// id once it is running. Anything that stops it from running is an error, and
/// leaves no process behind.
///
/// The new process is killed when the *thread* that called this exits, not only
/// when the whole process does.
pub fn fork_exec(exec: &Exec<'_>) -> io::Result<libc::pid_t> {
    // All memory is allocated here: the child may not.
    if exec.files.len() >= FIRST_COPY as usize {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut files = Vec::with_capacity(exec.files.len());
    for &file in exec.files {
        files.push(high_copy(file)?);
    }
    let args = pointers(exec.args);
    let env = pointers(exec.env);
    let filter = Filter::new(exec.network);
    // Both ends close on exec, so end of file means the program is running.
    let (mut failure, report) = io::pipe()?;
    let copy = high_copy(report.as_fd())?;
    drop(report);
    let report = copy;
    // SAFETY: getpid takes no arguments.
    let parent = unsafe { libc::getpid() };

    // SAFETY: the child only runs `run_child`, which calls nothing but
    // async-signal-safe functions and never returns.
    let pid = check(unsafe { libc::fork() })?;
    if pid == 0 {
        let errno = run_child(exec, &files, &args, &env, &filter, parent).to_ne_bytes();
        // SAFETY: the buffer is valid for its length. _exit does not return.
        unsafe {
            libc::write(report.as_raw_fd(), errno.as_ptr().cast(), errno.len());
            libc::_exit(127);
        }
    }

    drop(report);
    let mut errno = [0; 4];
    let error = match failure.read_exact(&mut errno) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(pid),
        Err(error) => error,
        Ok(()) => io::Error::from_raw_os_error(i32::from_ne_bytes(errno)),
    };
    // It has exited or is about to; the kill covers a failed read.
    let _ = kill_child_group(pid);
    reap(pid)?;
    Err(error)
}

/// The error number of the last failed call, without allocating.
fn errno() -> libc::c_int {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

/// Sets up the new process and runs the program. Returns only on failure, with
/// the error number. Runs between fork and exec: no allocating and no locks.
fn run_child(
    exec: &Exec<'_>,
    files: &[OwnedFd],
    args: &[*const libc::c_char],
    env: &[*const libc::c_char],
    filter: &Filter,
    parent: libc::pid_t,
) -> libc::c_int {
    macro_rules! must {
        ($call:expr) => {
            if $call == -1 {
                return errno();
            }
        };
    }
    // SAFETY: every call is async-signal-safe, every pointer is to memory made
    // before the fork, and `args` and `env` end with a null pointer.
    unsafe {
        must!(libc::setpgid(0, 0));
        // Ignored and blocked signals would stay so in the program. The numbers
        // that cannot be changed are refused, which does no harm.
        for signal in 1..=64 {
            libc::signal(signal, libc::SIG_DFL);
        }
        let mut none: libc::sigset_t = std::mem::zeroed();
        must!(libc::sigemptyset(&mut none));
        must!(libc::sigprocmask(libc::SIG_SETMASK, &none, ptr::null_mut()));
        // The first number that the new process does not keep.
        let mut first_closed: libc::c_int = 0;
        for file in files {
            // The source is higher, so this also clears close-on-exec.
            must!(libc::dup2(file.as_raw_fd(), first_closed));
            first_closed += 1;
        }
        // Marked rather than closed, so that `report` lasts until exec.
        if libc::syscall(
            libc::SYS_close_range,
            first_closed as libc::c_uint,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        ) == -1
        {
            // Before Linux 5.11 there is no such call or no such flag.
            must!(close_listed_on_exec(first_closed));
        }
        // When memory runs out the app is ended, not its host. Before the limit
        // on open files, which the host's own may exceed until exec, and before
        // the change of user, which makes this file root's. Not worth failing for.
        let adj = libc::open(c"/proc/self/oom_score_adj".as_ptr(), libc::O_WRONLY);
        if adj != -1 {
            libc::write(adj, c"800".as_ptr().cast(), 3);
            libc::close(adj);
        }
        for (resource, limit) in [
            (libc::RLIMIT_NOFILE, Some(256)),
            (libc::RLIMIT_CORE, Some(0)),
            (libc::RLIMIT_NPROC, exec.max_processes),
        ] {
            if let Some(limit) = limit {
                let limit = libc::rlimit {
                    rlim_cur: limit as libc::rlim_t,
                    rlim_max: limit as libc::rlim_t,
                };
                must!(libc::setrlimit(resource, &limit));
            }
        }
        must!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0));
        if let Some((uid, gid)) = exec.user {
            must!(libc::setgroups(0, ptr::null()));
            must!(libc::setgid(gid));
            must!(libc::setuid(uid));
        }
        // After the user change, which would clear it.
        must!(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL));
        // It does nothing if the parent is already gone.
        if libc::getppid() != parent {
            libc::_exit(127);
        }
        // Last, as it would also hold for what is done above.
        must!(filter.install());
        libc::execve(exec.program.as_ptr(), args.as_ptr(), env.as_ptr());
    }
    errno()
}

/// Sets close-on-exec on every open file from `first` up, as listed in
/// `/proc/self/fd`. Returns -1 on failure, with `errno` set. Async-signal-safe.
fn close_listed_on_exec(first: libc::c_int) -> libc::c_int {
    // SAFETY: the path is NUL-terminated.
    let folder = unsafe {
        libc::open(
            c"/proc/self/fd".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if folder == -1 {
        return -1;
    }
    let mut buffer = [0u8; 1024];
    loop {
        // SAFETY: the buffer is valid for its length.
        let length = unsafe {
            libc::syscall(
                libc::SYS_getdents64,
                folder,
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        let Ok(length) = usize::try_from(length) else {
            return -1;
        };
        if length == 0 {
            // SAFETY: folder was opened above and is used no more.
            return unsafe { libc::close(folder) };
        }
        let mut entries = buffer.get(..length).unwrap_or_default();
        // Each is a u64 inode, an i64 offset, a u16 size, a u8 type and a name
        // that ends with NUL.
        while let Some(&[low, high]) = entries.get(16..18) {
            let size = usize::from(u16::from_ne_bytes([low, high]));
            let name = entries.get(19..size).unwrap_or_default();
            // "." and ".." are not numbers.
            let number = name.iter().take_while(|&&byte| byte != 0).try_fold(
                0,
                |number: libc::c_int, &byte| {
                    let digit = char::from(byte).to_digit(10)?;
                    number.checked_mul(10)?.checked_add_unsigned(digit)
                },
            );
            if let Some(number) = number.filter(|&number| number >= first) {
                // SAFETY: F_SETFD takes an integer.
                if unsafe { libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
                    return -1;
                }
            }
            entries = match entries.get(size..) {
                Some(rest) if size > 0 => rest,
                _ => break,
            };
        }
    }
}

/// Sends `SIGKILL` to a child that has not been reaped, and to every process in
/// the group it was started with.
pub fn kill_child_group(pid: libc::pid_t) -> io::Result<()> {
    // Numbers below 2 would reach far more than one group.
    if pid < 2 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: kill takes no pointer.
    match check(unsafe { libc::kill(-pid, libc::SIGKILL) }) {
        // The child may have moved to another group and left this one empty.
        Err(error) if error.raw_os_error() != Some(libc::ESRCH) => return Err(error),
        _ => {}
    }
    // SAFETY: as above. Until it is reaped, the number is still the child's.
    check(unsafe { libc::kill(pid, libc::SIGKILL) })?;
    Ok(())
}

/// Whether a child has ended, waiting for that if `wait` is true. It is not
/// reaped, so its id and its group's stay its own.
pub fn child_ended(pid: libc::pid_t, wait: bool) -> io::Result<bool> {
    let id = libc::id_t::try_from(pid).map_err(|_| io::ErrorKind::InvalidInput)?;
    let flags = libc::WEXITED | libc::WNOWAIT | if wait { 0 } else { libc::WNOHANG };
    loop {
        // SAFETY: an all-zero siginfo is a valid value for waitid to overwrite.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: info is valid for writing.
        match check(unsafe { libc::waitid(libc::P_PID, id, &mut info, flags) }) {
            // SAFETY: after waitid the id field is set, or still zero.
            Ok(_) => return Ok(unsafe { info.si_pid() } != 0),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Waits for a child to end and collects its status.
pub fn reap(pid: libc::pid_t) -> io::Result<ExitStatus> {
    let mut status = 0;
    loop {
        // SAFETY: status is valid for writing.
        match check(unsafe { libc::waitpid(pid, &mut status, 0) }) {
            Ok(_) => return Ok(ExitStatus::from_raw(status)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Which of two files can be read without blocking, or are at their end. With
/// `wait`, returns only once one of them is.
pub fn readable(files: [BorrowedFd<'_>; 2], wait: bool) -> io::Result<[bool; 2]> {
    let mut polled = files.map(|file| libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    let timeout = if wait { -1 } else { 0 };
    loop {
        // SAFETY: the array holds two valid entries.
        match check(unsafe { libc::poll(polled.as_mut_ptr(), 2, timeout) }) {
            Ok(_) => return Ok(polled.map(|file| file.revents != 0)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Sends one message without waiting. A full socket is `WouldBlock`.
pub fn send_now(socket: BorrowedFd<'_>, message: &[u8]) -> io::Result<()> {
    // SAFETY: the buffer is valid for its length.
    retry(|| unsafe {
        libc::send(
            socket.as_raw_fd(),
            message.as_ptr().cast(),
            message.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    })?;
    Ok(())
}

/// Takes one waiting message and returns its real length, even if that is more
/// than `out` holds. No message waiting is `WouldBlock`. `None` means that the
/// other end has closed.
pub fn receive_now(socket: BorrowedFd<'_>, out: &mut [u8]) -> io::Result<Option<usize>> {
    // SAFETY: the buffer is valid for its length.
    let length = retry(|| unsafe {
        libc::recv(
            socket.as_raw_fd(),
            out.as_mut_ptr().cast(),
            out.len(),
            libc::MSG_DONTWAIT | libc::MSG_TRUNC,
        )
    })?;
    // An empty message and the end both have length 0.
    Ok((length > 0 || !hung_up(socket)?).then_some(length))
}

/// The address of the socket at `path`.
fn socket_address(path: &Path) -> io::Result<libc::sockaddr_un> {
    // SAFETY: an all-zero sockaddr_un is a valid value.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = path.as_os_str().as_bytes();
    // One byte is left for the NUL. A leading NUL would be no path at all.
    if bytes.is_empty() || bytes.contains(&0) || bytes.len() >= address.sun_path.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for (to, from) in address.sun_path.iter_mut().zip(bytes) {
        *to = libc::c_char::from_ne_bytes([*from]);
    }
    Ok(address)
}

/// The length of a whole `sockaddr_un`.
const ADDRESS_BYTES: libc::socklen_t = size_of::<libc::sockaddr_un>() as libc::socklen_t;

fn new_socket(flags: libc::c_int) -> io::Result<OwnedFd> {
    let kind = libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC | flags;
    // SAFETY: socket takes integers.
    let raw = check(unsafe { libc::socket(libc::AF_UNIX, kind, 0) })?;
    // SAFETY: socket returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Listens at `path` with a `SOCK_SEQPACKET` socket of this mode and group. A
/// socket left there is replaced. Nobody can connect before mode and group are
/// set. The folder must be writable for this user alone.
pub fn listen(path: &Path, mode: u32, group: Option<u32>) -> io::Result<OwnedFd> {
    let address = socket_address(path)?;
    match fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_socket() => fs::remove_file(path)?,
        // Anything else makes `bind` fail.
        _ => {}
    }
    let socket = new_socket(libc::SOCK_NONBLOCK)?;
    // SAFETY: address is valid for the length given.
    check(unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const address).cast(),
            ADDRESS_BYTES,
        )
    })?;
    chown(path, None, group)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    // Until this, connecting is refused.
    // SAFETY: listen takes integers.
    check(unsafe { libc::listen(socket.as_raw_fd(), 4) })?;
    Ok(socket)
}

/// Connects to a socket that `listen` made, without waiting: `WouldBlock` if too
/// many others wait to be accepted.
pub fn connect(path: &Path) -> io::Result<OwnedFd> {
    let address = socket_address(path)?;
    let socket = new_socket(libc::SOCK_NONBLOCK)?;
    // SAFETY: address is valid for the length given.
    check(unsafe {
        libc::connect(
            socket.as_raw_fd(),
            (&raw const address).cast(),
            ADDRESS_BYTES,
        )
    })?;
    Ok(socket)
}

/// An option of a socket that is an integer.
fn socket_option(socket: BorrowedFd<'_>, option: libc::c_int) -> io::Result<libc::c_int> {
    let mut value: libc::c_int = 0;
    let mut length = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: value and length are valid for writing.
    check(unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            option,
            (&raw mut value).cast(),
            &mut length,
        )
    })?;
    Ok(value)
}

/// Whether this is one end of a `SOCK_SEQPACKET` socket pair, and not, say, a
/// connection to a socket with a name.
pub fn is_pair_end(socket: BorrowedFd<'_>) -> io::Result<bool> {
    if socket_option(socket, libc::SO_DOMAIN)? != libc::AF_UNIX
        || socket_option(socket, libc::SO_TYPE)? != libc::SOCK_SEQPACKET
    {
        return Ok(false);
    }
    // SAFETY: an all-zero sockaddr_un is a valid value.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let no_name = size_of::<libc::sa_family_t>() as libc::socklen_t;
    for name in [libc::getpeername, libc::getsockname] {
        let mut length = ADDRESS_BYTES;
        // SAFETY: address and length are valid for writing. The first call
        // fails for a socket that is not connected.
        check(unsafe { name(socket.as_raw_fd(), (&raw mut address).cast(), &mut length) })?;
        if length != no_name {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether this is a memfd of `len` bytes that can be written, and is sealed as
/// `SharedMemory::new` does it.
pub fn is_shared_memory(fd: BorrowedFd<'_>, len: usize) -> io::Result<bool> {
    // SAFETY: F_GET_SEALS takes no pointer. It fails for other files.
    let seals = check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) })?;
    let needed = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
    let read_only = libc::F_SEAL_WRITE | libc::F_SEAL_FUTURE_WRITE;
    // SAFETY: an all-zero stat is a valid value for fstat to overwrite.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: stat is valid for writing.
    check(unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) })?;
    Ok(seals & (needed | read_only) == needed
        && usize::try_from(stat.st_size) == Ok(len)
        && access(fd)? == Some(libc::O_RDWR))
}

/// What a file was opened for: `O_RDONLY`, `O_WRONLY` or `O_RDWR`. `None` if
/// only its place was opened.
pub fn access(fd: BorrowedFd<'_>) -> io::Result<Option<libc::c_int>> {
    // SAFETY: F_GETFL takes no pointer.
    let flags = check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) })?;
    Ok((flags & libc::O_PATH == 0).then_some(flags & libc::O_ACCMODE))
}

/// The most files taken with one message.
pub const MAX_FILES: usize = 7;

/// A message that came with files.
#[derive(Debug)]
pub struct Packet {
    /// The real length, even if that is more than there was room for.
    pub length: usize,
    /// Every file that was taken, closed on exec.
    pub files: Vec<OwnedFd>,
    /// More files were sent, or some could not be opened here.
    pub files_cut: bool,
}

/// The bytes that `count` descriptors take in a control message.
fn descriptor_bytes(count: usize) -> io::Result<libc::c_uint> {
    count
        .checked_mul(size_of::<libc::c_int>())
        .and_then(|bytes| libc::c_uint::try_from(bytes).ok())
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Sends one message and copies of `files` without waiting.
pub fn send_with_files(
    socket: BorrowedFd<'_>,
    message: &[u8],
    files: &[BorrowedFd<'_>],
) -> io::Result<()> {
    let bytes = descriptor_bytes(files.len())?;
    // SAFETY: CMSG_SPACE only computes.
    let space = unsafe { libc::CMSG_SPACE(bytes) } as usize;
    // Of u64, so that a header in it is aligned.
    let mut control = vec![0u64; space.div_ceil(8)];
    let mut part = libc::iovec {
        iov_base: message.as_ptr().cast_mut().cast(),
        iov_len: message.len(),
    };
    // SAFETY: an all-zero msghdr is a valid value.
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    header.msg_iov = &mut part;
    header.msg_iovlen = 1;
    if !files.is_empty() {
        header.msg_control = control.as_mut_ptr().cast();
        header.msg_controllen = space as _;
        // SAFETY: the buffer has room for one header and all descriptors.
        unsafe {
            let first = libc::CMSG_FIRSTHDR(&header);
            (*first).cmsg_level = libc::SOL_SOCKET;
            (*first).cmsg_type = libc::SCM_RIGHTS;
            (*first).cmsg_len = libc::CMSG_LEN(bytes) as _;
            let mut data = libc::CMSG_DATA(first).cast::<libc::c_int>();
            for file in files {
                data.write_unaligned(file.as_raw_fd());
                data = data.add(1);
            }
        }
    }
    // SAFETY: the header and all it points to outlive the call, which writes
    // to none of it.
    retry(|| unsafe {
        libc::sendmsg(
            socket.as_raw_fd(),
            &header,
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    })?;
    Ok(())
}

/// As `receive_now`, with at most `MAX_FILES` files.
pub fn receive_with_files(socket: BorrowedFd<'_>, out: &mut [u8]) -> io::Result<Option<Packet>> {
    let mut control = [0u64; 8];
    // SAFETY: CMSG_LEN only computes. Its result is less than the buffer.
    let room = unsafe { libc::CMSG_LEN(descriptor_bytes(MAX_FILES)?) };
    let mut part = libc::iovec {
        iov_base: out.as_mut_ptr().cast(),
        iov_len: out.len(),
    };
    // SAFETY: an all-zero msghdr is a valid value.
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    header.msg_iov = &mut part;
    header.msg_iovlen = 1;
    header.msg_control = control.as_mut_ptr().cast();
    header.msg_controllen = room as _;
    // SAFETY: the header and all it points to are valid for writing.
    let length = retry(|| unsafe {
        libc::recvmsg(
            socket.as_raw_fd(),
            &mut header,
            libc::MSG_DONTWAIT | libc::MSG_TRUNC | libc::MSG_CMSG_CLOEXEC,
        )
    })?;

    // Owned before anything can go wrong, so that none stays open.
    let mut files = Vec::with_capacity(MAX_FILES);
    // SAFETY: the kernel wrote whole headers with their data, up to the length
    // it left in `header`. The descriptors are new and nothing else owns them.
    unsafe {
        let mut next = libc::CMSG_FIRSTHDR(&header);
        while let Some(found) = next.as_ref() {
            if (found.cmsg_level, found.cmsg_type) == (libc::SOL_SOCKET, libc::SCM_RIGHTS) {
                let bytes = found.cmsg_len.saturating_sub(libc::CMSG_LEN(0) as usize);
                let data = libc::CMSG_DATA(next).cast::<libc::c_int>();
                for n in 0..bytes / size_of::<libc::c_int>() {
                    files.push(OwnedFd::from_raw_fd(data.add(n).read_unaligned()));
                }
            }
            next = libc::CMSG_NXTHDR(&header, next);
        }
    }
    // An empty message and the end both have length 0.
    if length == 0 && files.is_empty() && hung_up(socket)? {
        return Ok(None);
    }
    Ok(Some(Packet {
        length,
        files,
        files_cut: header.msg_flags & libc::MSG_CTRUNC != 0,
    }))
}

/// Whether the other end of a socket has stopped sending.
pub fn hung_up(socket: BorrowedFd<'_>) -> io::Result<bool> {
    let mut polled = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLRDHUP,
        revents: 0,
    };
    // SAFETY: one valid entry.
    check(unsafe { libc::poll(&mut polled, 1, 0) })?;
    Ok(polled.revents & (libc::POLLRDHUP | libc::POLLHUP) != 0)
}

/// Tells the other end that nothing more will be sent. Its messages still come.
pub fn stop_sending(socket: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: shutdown takes integers.
    check(unsafe { libc::shutdown(socket.as_raw_fd(), libc::SHUT_WR) })?;
    Ok(())
}

/// Ends both directions of a socket, whoever else has it open.
pub fn shut_down(socket: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: shutdown takes integers.
    check(unsafe { libc::shutdown(socket.as_raw_fd(), libc::SHUT_RDWR) })?;
    Ok(())
}

/// Waits until a socket has room for a message, is closed, or `limit` is over.
pub fn wait_writable(socket: BorrowedFd<'_>, limit: Duration) -> io::Result<()> {
    let mut polled = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    let limit = libc::c_int::try_from(limit.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: one valid entry.
    match check(unsafe { libc::poll(&mut polled, 1, limit) }) {
        Err(error) if error.kind() != io::ErrorKind::Interrupted => Err(error),
        _ => Ok(()),
    }
}

/// A file that can be read once the process has ended.
pub fn process_fd(pid: libc::pid_t) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_open takes two integers.
    let result = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    let raw = libc::c_int::try_from(result).map_err(|_| io::ErrorKind::InvalidData)?;
    check(raw)?;
    // SAFETY: pidfd_open returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Sends `SIGKILL` to the process that `process_fd` opened. One that has ended
/// is no error.
pub fn kill_process(process: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: without a siginfo, pidfd_send_signal takes only integers.
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            process.as_raw_fd(),
            libc::SIGKILL,
            ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if result == 0 {
        return Ok(());
    }
    match io::Error::last_os_error() {
        error if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        error => Err(error),
    }
}

/// Lets everything else run before the calling thread and what it starts.
pub fn lower_thread_priority() {
    // SAFETY: gettid and setpriority take only integers. It is no harm if this
    // fails.
    unsafe {
        let task = libc::gettid();
        libc::setpriority(libc::PRIO_PROCESS, task.unsigned_abs(), 10);
    }
}

/// This process's real, effective and saved user.
pub fn own_users() -> io::Result<[u32; 3]> {
    let [mut real, mut effective, mut saved] = [0; 3];
    // SAFETY: all three are valid for writing.
    check(unsafe { libc::getresuid(&mut real, &mut effective, &mut saved) })?;
    Ok([real, effective, saved])
}

/// A file that can be read once SIGTERM or SIGINT has come, which no longer end
/// this process. For the calling thread and those it starts from here on.
pub fn stop_signals() -> io::Result<OwnedFd> {
    // SAFETY: an all-zero set is valid for sigemptyset to overwrite, and the
    // numbers are those of signals.
    let raw = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        check(libc::sigemptyset(&mut set))?;
        check(libc::sigaddset(&mut set, libc::SIGTERM))?;
        check(libc::sigaddset(&mut set, libc::SIGINT))?;
        check(libc::sigprocmask(libc::SIG_BLOCK, &set, ptr::null_mut()))?;
        check(libc::signalfd(-1, &set, libc::SFD_CLOEXEC))?
    };
    // SAFETY: signalfd returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Which files can be read without blocking, or have been closed at the other
/// end. Returns once one of them is so, or after `limit`; without a limit it
/// waits for ever.
pub fn wait_readable(
    files: &[Option<BorrowedFd<'_>>],
    limit: Option<Duration>,
) -> io::Result<Vec<bool>> {
    let mut polled: Vec<libc::pollfd> = files
        .iter()
        .map(|file| libc::pollfd {
            // A negative number is passed over.
            fd: file.map_or(-1, |file| file.as_raw_fd()),
            events: libc::POLLIN | libc::POLLRDHUP,
            revents: 0,
        })
        .collect();
    let end = limit.map(|limit| Instant::now() + limit);
    loop {
        // Rounded up, so as not to come back just before the end.
        let timeout = end.map_or(-1, |end| {
            let left = end.saturating_duration_since(Instant::now());
            libc::c_int::try_from(left.as_micros().div_ceil(1000)).unwrap_or(libc::c_int::MAX)
        });
        // SAFETY: the pointer and the count are those of the list.
        let result = check(unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as _, timeout) });
        match result {
            Ok(_) => return Ok(polled.iter().map(|file| file.revents != 0).collect()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Takes a connection from a socket that `listen` made. `None` if there is none
/// after all.
pub fn accept(listener: BorrowedFd<'_>) -> io::Result<Option<OwnedFd>> {
    // SAFETY: without an address, accept4 takes only integers.
    let result = check(unsafe {
        libc::accept4(
            listener.as_raw_fd(),
            ptr::null_mut(),
            ptr::null_mut(),
            libc::SOCK_CLOEXEC,
        )
    });
    match result {
        // SAFETY: accept4 returned a new descriptor that nothing else owns.
        Ok(raw) => Ok(Some(unsafe { OwnedFd::from_raw_fd(raw) })),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// The user that connected to a socket, as the kernel knows it.
pub fn peer_user(socket: BorrowedFd<'_>) -> io::Result<u32> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: peer and length are valid for writing.
    check(unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut length,
        )
    })?;
    Ok(peer.uid)
}

/// A set of files that is itself readable while any of them is.
#[derive(Debug)]
pub struct ReadSet {
    fd: OwnedFd,
}

impl ReadSet {
    pub fn new() -> io::Result<ReadSet> {
        // SAFETY: epoll_create1 takes a flag.
        let raw = check(unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) })?;
        // SAFETY: epoll_create1 returned a new descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(ReadSet { fd })
    }

    pub fn add(&self, file: BorrowedFd<'_>) -> io::Result<()> {
        self.control(libc::EPOLL_CTL_ADD, file)
    }

    pub fn remove(&self, file: BorrowedFd<'_>) -> io::Result<()> {
        self.control(libc::EPOLL_CTL_DEL, file)
    }

    fn control(&self, operation: libc::c_int, file: BorrowedFd<'_>) -> io::Result<()> {
        let mut event = libc::epoll_event {
            events: libc::EPOLLIN as u32,
            u64: 0,
        };
        let set = self.fd.as_raw_fd();
        // SAFETY: event is valid, and both files are open.
        check(unsafe { libc::epoll_ctl(set, operation, file.as_raw_fd(), &mut event) })?;
        Ok(())
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// The place of `path`, which must lie below `folder` in the same mount and be
/// reached through no link. If the last part is itself one, the place is that
/// link. A place can be asked about and is not open: a pipe or a device does not
/// notice.
pub fn place_below(folder: BorrowedFd<'_>, path: &CStr) -> io::Result<OwnedFd> {
    // SAFETY: an all-zero open_how is a valid value.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_XDEV;
    // SAFETY: the path ends with NUL, and the size is that of `how`.
    let result = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            folder.as_raw_fd(),
            path.as_ptr(),
            &raw const how,
            size_of::<libc::open_how>(),
        )
    };
    let raw = check(libc::c_int::try_from(result).map_err(|_| io::ErrorKind::InvalidData)?)?;
    // SAFETY: openat2 returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// What `about` tells of a file or folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct About {
    /// The kind alone, such as `S_IFREG`.
    pub kind: libc::mode_t,
    pub size: u64,
    /// In seconds since 1970.
    pub modified: i64,
    /// The number of its mount, as in `/proc/self/mountinfo`.
    pub mount: u64,
    /// Its own number, which no other in the same mount has while it is open.
    pub number: u64,
}

/// Tells of what has this name in a folder, or with an empty name of the open
/// file or place itself. A link is not followed.
pub fn about(folder: BorrowedFd<'_>, name: &CStr) -> io::Result<About> {
    // SAFETY: an all-zero statx is a valid value for the call to overwrite.
    let mut found: libc::statx = unsafe { std::mem::zeroed() };
    let flags = libc::AT_EMPTY_PATH | libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT;
    let wanted = libc::STATX_BASIC_STATS | libc::STATX_MNT_ID;
    // SAFETY: the name ends with NUL, and `found` is valid for writing.
    check(unsafe { libc::statx(folder.as_raw_fd(), name.as_ptr(), flags, wanted, &mut found) })?;
    if found.stx_mask & libc::STATX_MNT_ID == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(About {
        kind: libc::mode_t::from(found.stx_mode) & libc::S_IFMT,
        size: found.stx_size,
        modified: found.stx_mtime.tv_sec,
        mount: found.stx_mnt_id,
        number: found.stx_ino,
    })
}
