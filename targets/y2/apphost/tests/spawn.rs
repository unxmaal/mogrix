//! Starts real processes with `spawn` and looks at what they were given.
//!
//! Some tests need a process of their own, so they run this test binary again
//! with `SPAWN_HELPER` naming a folder; the named test then acts as the helper.

use mogrix_apphost::proto::FromApp;
use mogrix_apphost::spawn::{spawn, App, Document, SpawnSpec, User};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, PipeReader, Read, Seek, SeekFrom};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The longest any wait may take.
const LIMIT: Duration = Duration::from_secs(5);
const HELPER: &str = "SPAWN_HELPER";
const LOG_CAP: usize = 256 * 1024;

/// A folder for one test, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("spawn-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + LIMIT;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        sleep(Duration::from_millis(5));
    }
}

fn spec_for(folder: &Path, program: &str, args: &[&str]) -> SpawnSpec {
    SpawnSpec {
        program: program.into(),
        args: args.iter().map(OsString::from).collect(),
        app_dir: folder.join("app"),
        state_dir: folder.to_owned(),
        log: folder.join("app.log"),
        user: None,
        max_processes: None,
        sound: false,
        reads: false,
        near: false,
        network: false,
        document: None,
    }
}

fn testapp(folder: &Path) -> SpawnSpec {
    spec_for(folder, env!("CARGO_BIN_EXE_mogrix-testapp"), &["report"])
}

fn shell(folder: &Path, script: &str) -> SpawnSpec {
    spec_for(folder, "/bin/sh", &["-c", script])
}

fn finish(app: &mut App) -> ExitStatus {
    until("the app to exit", || app.try_wait().unwrap())
}

fn finish_with_0(app: &mut App, folder: &Folder) {
    let status = finish(app);
    let log = fs::read_to_string(folder.0.join("app.log")).unwrap_or_default();
    assert_eq!(status.code(), Some(0), "{status}: {log}");
}

/// Runs the `report` app to its end and returns what it wrote.
fn report_of(spec: SpawnSpec, folder: &Folder) -> Vec<String> {
    let mut app = spawn(spec).unwrap();
    finish_with_0(&mut app, folder);
    folder.read("report").lines().map(str::to_owned).collect()
}

/// The rest of each line that starts with `key` and a space.
fn values<'a>(report: &'a [String], key: &str) -> Vec<&'a str> {
    let prefix = format!("{key} ");
    report
        .iter()
        .filter_map(|line| line.strip_prefix(&prefix))
        .collect()
}

fn value<'a>(report: &'a [String], key: &str) -> &'a str {
    match values(report, key)[..] {
        [value] => value,
        ref other => panic!("{key}: {other:?} in {report:?}"),
    }
}

/// The state of a process, or `None` if there is no such process.
fn state_of(pid: u32) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")?.1.chars().next()
}

fn is_dead(pid: u32) -> bool {
    matches!(state_of(pid), None | Some('Z' | 'X'))
}

/// Kills a process that is not our child, if it is still there.
struct KillOnDrop(u32);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if !is_dead(self.0) {
            let pid = libc::pid_t::try_from(self.0).unwrap();
            // SAFETY: kill takes no pointer.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

fn pid_in(folder: &Folder, name: &str) -> KillOnDrop {
    KillOnDrop(folder.read(name).trim().parse().unwrap())
}

/// A helper process, killed and reaped when dropped.
struct Helper(Child);

impl Helper {
    fn start(test: &str, folder: &Folder) -> Helper {
        let output = File::create(folder.0.join("helper.log")).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .env(HELPER, &folder.0)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        Helper(child)
    }

    fn expect_success(mut self, folder: &Folder) {
        let status = until("the helper", || self.0.try_wait().unwrap());
        assert!(status.success(), "{status}: {}", folder.read("helper.log"));
        // A test name that matches nothing would also succeed.
        assert!(folder.0.join("helped").exists(), "the helper did not run");
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn helper_folder() -> Option<PathBuf> {
    std::env::var_os(HELPER).map(PathBuf::from)
}

#[test]
fn environment_is_exactly_the_contract() {
    let folder = Folder::new();
    let report = report_of(testapp(&folder.0), &folder);
    let got: BTreeSet<&str> = values(&report, "env").into_iter().collect();
    let app_dir = folder.0.join("app");
    let expected = [
        "MOGRIX_HOST_FD=3".to_owned(),
        "MOGRIX_FB_FD=4".to_owned(),
        format!("MOGRIX_APP_DIR={}", app_dir.display()),
        format!("HOME={}", folder.0.display()),
        "PATH=/usr/bin:/bin".to_owned(),
        format!("LD_LIBRARY_PATH={}/lib", app_dir.display()),
        "SDL_VIDEODRIVER=mogrix".to_owned(),
        "SDL_RENDER_DRIVER=software".to_owned(),
        "SDL_AUDIODRIVER=dummy".to_owned(),
    ];
    assert_eq!(got, expected.iter().map(String::as_str).collect());
    assert_eq!(values(&report, "env").len(), expected.len());
}

/// Puts a copy of a file, without close-on-exec, on a number of at least 700,
/// which is above the app's own limit of 64.
fn leak_a_file() -> OwnedFd {
    let file = File::open("/dev/zero").unwrap();
    // SAFETY: F_DUPFD takes an integer.
    let raw = check(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 700) }).unwrap();
    // SAFETY: fcntl returned a new descriptor that nothing else owns.
    unsafe { OwnedFd::from_raw_fd(raw) }
}

fn assert_only_files_0_to_4(report: &[String], folder: &Path) {
    let files: Vec<(&str, &str)> = values(report, "fd")
        .iter()
        .map(|line| line.split_once(' ').unwrap())
        .collect();
    let mut numbers: Vec<&str> = files.iter().map(|&(number, _)| number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, ["0", "1", "2", "3", "4"], "{files:?}");
    let target = |wanted: &str| files.iter().find(|&&(n, _)| n == wanted).unwrap().1;
    assert_eq!(target("0"), "/dev/null");
    assert!(target("1").starts_with("pipe:"), "{files:?}");
    assert_eq!(target("1"), target("2"));
    assert!(target("3").starts_with("socket:"), "{files:?}");
    assert!(target("4").contains("memfd:"), "{files:?}");
    assert!(folder.join("app.log").exists());
}

#[test]
fn only_expected_files_are_open() {
    let folder = Folder::new();
    // With these held, the host's own numbers 3 and 4 are certainly in use.
    let _low: Vec<File> = (0..3).map(|_| File::open("/dev/null").unwrap()).collect();
    let _leaked = leak_a_file();
    let report = report_of(testapp(&folder.0), &folder);
    assert_only_files_0_to_4(&report, &folder.0);
}

/// Makes `close_range` fail with ENOSYS in this thread and what it forks, as on
/// a kernel older than 5.9.
fn remove_close_range() {
    let statement = |code: u32, jt: u8, k: u32| libc::sock_filter {
        code: u16::try_from(code).unwrap(),
        jt,
        jf: 0,
        k,
    };
    let number = u32::try_from(libc::SYS_close_range).unwrap();
    let errno = u32::try_from(libc::ENOSYS).unwrap();
    let mut filter = [
        // The system call's number is at offset 0.
        statement(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0),
        statement(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, 1, number),
        statement(libc::BPF_RET | libc::BPF_K, 0, libc::SECCOMP_RET_ALLOW),
        statement(
            libc::BPF_RET | libc::BPF_K,
            0,
            libc::SECCOMP_RET_ERRNO | errno,
        ),
    ];
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).unwrap(),
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: PR_SET_NO_NEW_PRIVS takes integers.
    check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }).unwrap();
    // SAFETY: program points to the filter, which outlives the call.
    check(unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) })
        .unwrap();
    // SAFETY: no file numbers this high are open.
    let result = unsafe { libc::syscall(libc::SYS_close_range, u32::MAX, u32::MAX, 0) };
    assert_eq!(result, -1);
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ENOSYS)
    );
}

#[test]
fn files_are_closed_without_close_range() {
    if let Some(folder) = helper_folder() {
        let _leaked = leak_a_file();
        remove_close_range();
        let mut app = spawn(testapp(&folder)).unwrap();
        assert_eq!(finish(&mut app).code(), Some(0));
        let report = fs::read_to_string(folder.join("report")).unwrap();
        let report: Vec<String> = report.lines().map(str::to_owned).collect();
        assert_only_files_0_to_4(&report, &folder);
        fs::write(folder.join("helped"), "").unwrap();
        return;
    }
    let folder = Folder::new();
    Helper::start("files_are_closed_without_close_range", &folder).expect_success(&folder);
}

#[test]
fn own_process_group() {
    let folder = Folder::new();
    let mut app = spawn(testapp(&folder.0)).unwrap();
    let pid = app.pid().to_string();
    finish_with_0(&mut app, &folder);
    let report: Vec<String> = folder.read("report").lines().map(str::to_owned).collect();
    assert_eq!(value(&report, "pid"), pid);
    assert_eq!(value(&report, "group"), pid);
    // SAFETY: getpgrp takes no arguments.
    assert_ne!(pid, unsafe { libc::getpgrp() }.to_string());
}

#[test]
fn an_app_may_open_256_files() {
    let folder = Folder::new();
    let report = report_of(testapp(&folder.0), &folder);
    let limits: BTreeSet<&str> = values(&report, "limit").into_iter().collect();
    // Without a process limit of its own, the app keeps this process's.
    let ours = fs::read_to_string("/proc/self/limits").unwrap();
    let mut ours = ours
        .lines()
        .find_map(|line| line.strip_prefix("Max processes"))
        .unwrap()
        .split_whitespace();
    let nproc = format!("nproc {} {}", ours.next().unwrap(), ours.next().unwrap());
    assert_eq!(
        limits,
        BTreeSet::from(["nofile 256 256", "core 0 0", nproc.as_str()])
    );
}

#[test]
fn process_limit_is_set_when_asked() {
    let folder = Folder::new();
    let mut spec = testapp(&folder.0);
    spec.max_processes = Some(32);
    let report = report_of(spec, &folder);
    assert!(
        values(&report, "limit").contains(&"nproc 32 32"),
        "{report:?}"
    );
}

#[test]
fn the_app_is_ended_before_reborn() {
    const ADJ: &str = "/proc/self/oom_score_adj";
    let folder = Folder::new();
    let ours = fs::read_to_string(ADJ).unwrap();
    assert_ne!(ours.trim(), "800", "this test proves nothing");
    // More open files than an app may have, as Reborn can have.
    let _many: Vec<_> = (0..300).map(|_| fs::File::open(ADJ).unwrap()).collect();
    let mut app = spawn(shell(&folder.0, &format!("exec cat {ADJ}"))).unwrap();
    finish_with_0(&mut app, &folder);
    assert_eq!(folder.read("app.log").trim(), "800");
    assert_eq!(fs::read_to_string(ADJ).unwrap(), ours);
}

#[test]
fn no_new_privs_is_on() {
    let ours = fs::read_to_string("/proc/self/status").unwrap();
    assert!(
        ours.contains("NoNewPrivs:\t0"),
        "this test proves nothing if it is already on"
    );
    let folder = Folder::new();
    let report = report_of(testapp(&folder.0), &folder);
    assert_eq!(value(&report, "NoNewPrivs"), "1");
}

#[test]
fn no_signal_is_ignored_or_blocked() {
    // The test harness, like any Rust program, ignores SIGPIPE.
    let ours = fs::read_to_string("/proc/self/status").unwrap();
    assert!(
        !ours.contains("SigIgn:\t0000000000000000"),
        "this test proves nothing if no signal is ignored"
    );
    let folder = Folder::new();
    let mut app = spawn(shell(&folder.0, "exec cat /proc/self/status")).unwrap();
    finish_with_0(&mut app, &folder);
    let status = folder.read("app.log");
    for line in ["SigIgn:\t0000000000000000", "SigBlk:\t0000000000000000"] {
        assert!(status.contains(line), "{status}");
    }
}

#[test]
fn socket_and_surface_are_the_apps() {
    let folder = Folder::new();
    let mut app = spawn(testapp(&folder.0)).unwrap();
    finish_with_0(&mut app, &folder);
    let mut bytes = [0u8; 16];
    // SAFETY: the buffer is valid for its length.
    let n = unsafe {
        libc::recv(
            app.socket().as_raw_fd(),
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            libc::MSG_DONTWAIT,
        )
    };
    let n = usize::try_from(n).expect("no HELLO");
    assert_eq!(bytes[..n], FromApp::Hello { version: 1 }.encode());
    let mut pixels = Vec::new();
    app.surface().copy_into(0, &mut pixels).unwrap();
    assert_eq!(pixels[..4], [1, 2, 3, 255]);
}

#[test]
fn exit_status_is_collected_once_and_kept() {
    let folder = Folder::new();
    let mut app = spawn(shell(&folder.0, "exit 7")).unwrap();
    assert_eq!(finish(&mut app).code(), Some(7));
    assert_eq!(app.try_wait().unwrap().unwrap().code(), Some(7));
    assert_eq!(app.wait().unwrap().code(), Some(7));
    app.kill().unwrap();
    assert_eq!(state_of(app.pid()), None);
}

#[test]
fn kill_ends_a_running_app_and_drop_reaps_it() {
    let folder = Folder::new();
    let mut app = spawn(shell(&folder.0, "exec sleep 30")).unwrap();
    assert!(app.try_wait().unwrap().is_none());
    app.kill().unwrap();
    assert_eq!(finish(&mut app).signal(), Some(libc::SIGKILL));

    let app = spawn(shell(&folder.0, "exec sleep 30")).unwrap();
    let pid = app.pid();
    drop(app);
    assert_eq!(state_of(pid), None);
}

#[test]
fn the_group_is_killed_when_the_app_ends() {
    let folder = Folder::new();
    let mut app = spawn(shell(&folder.0, "sleep 30 & echo $! > \"$HOME/child\"")).unwrap();
    assert_eq!(finish(&mut app).code(), Some(0));
    let child = pid_in(&folder, "child");
    until("the child to die", || is_dead(child.0).then_some(()));
}

#[test]
fn an_app_that_leaves_its_group_can_still_be_ended() {
    let folder = Folder::new();
    // It joins this process's group, so there is no group with its number.
    let script = "import os, time\n\
                  os.setpgid(0, os.getpgid(os.getppid()))\n\
                  open(os.environ['HOME'] + '/moved', 'w').close()\n\
                  time.sleep(30)";
    let mut app = spawn(spec_for(&folder.0, "/usr/bin/python3", &["-c", script])).unwrap();
    until("the app to move", || {
        folder.0.join("moved").exists().then_some(())
    });
    app.kill().unwrap();
    assert_eq!(finish(&mut app).signal(), Some(libc::SIGKILL));
}

#[test]
fn output_goes_to_a_new_log_not_through_a_link() {
    let folder = Folder::new();
    fs::write(folder.0.join("victim"), "precious").unwrap();
    symlink(folder.0.join("victim"), folder.0.join("app.log")).unwrap();
    let mut app = spawn(shell(&folder.0, "echo out; echo err >&2")).unwrap();
    assert_eq!(finish(&mut app).code(), Some(0));
    assert_eq!(folder.read("app.log"), "out\nerr\n");
    assert_eq!(folder.read("victim"), "precious");
}

#[test]
fn log_stops_at_256_kib() {
    let folder = Folder::new();
    let script = "echo start; head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2; \
                  echo > \"$HOME/done\"";
    let mut app = spawn(shell(&folder.0, script)).unwrap();
    // It gets to the end only if the output past the cap is still read.
    assert_eq!(finish(&mut app).code(), Some(0));
    assert!(folder.0.join("done").exists());
    let log = fs::read(folder.0.join("app.log")).unwrap();
    assert_eq!(log.len(), LOG_CAP);
    assert!(log.starts_with(b"start\n\0"));
}

#[test]
fn an_orphan_holding_the_output_does_not_delay_the_end() {
    let folder = Folder::new();
    // The orphan leaves the group, so killing the group does not reach it.
    let script = "setsid sh -c 'echo $$ > \"$HOME/new\"; mv \"$HOME/new\" \"$HOME/child\"; \
                  exec sleep 30' & while [ ! -e \"$HOME/child\" ]; do sleep 0.01; done; echo bye";
    let mut app = spawn(shell(&folder.0, script)).unwrap();
    let started = Instant::now();
    assert_eq!(app.wait().unwrap().code(), Some(0));
    let orphan = pid_in(&folder, "child");
    assert!(started.elapsed() < LIMIT);
    assert!(!is_dead(orphan.0), "nothing held the output open");
    assert_eq!(folder.read("app.log"), "bye\n");
}

#[test]
fn missing_program_is_an_error_not_a_panic() {
    if let Some(folder) = helper_folder() {
        let error = spawn(spec_for(&folder, "/no/such/program", &[])).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        let plain = folder.join("plain");
        fs::write(&plain, "not a program").unwrap();
        let error = spawn(spec_for(&folder, plain.to_str().unwrap(), &[])).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        // SAFETY: a null status pointer is allowed.
        let waited = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        assert_eq!(waited, -1, "a child was left behind");
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        fs::write(folder.join("helped"), "").unwrap();
        return;
    }
    let folder = Folder::new();
    Helper::start("missing_program_is_an_error_not_a_panic", &folder).expect_success(&folder);
}

#[test]
fn changing_user_without_root_is_an_error() {
    // SAFETY: these take no arguments.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    assert_ne!(uid, 0, "this test needs an ordinary user");
    let folder = Folder::new();
    let mut spec = shell(&folder.0, "echo ran > \"$HOME/ran\"");
    // Even to the same ids: dropping the supplementary groups needs root.
    spec.user = Some(User { uid, gid });
    let error = spawn(spec).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
    assert!(!folder.0.join("ran").exists());
}

#[test]
fn app_dies_with_its_parent() {
    if let Some(folder) = helper_folder() {
        let app = spawn(shell(&folder, "exec sleep 30")).unwrap();
        fs::write(folder.join("new"), app.pid().to_string()).unwrap();
        fs::rename(folder.join("new"), folder.join("app")).unwrap();
        // Killed long before this ends.
        sleep(LIMIT * 4);
        return;
    }
    let folder = Folder::new();
    let mut helper = Helper::start("app_dies_with_its_parent", &folder);
    until("the helper to start the app", || {
        if let Some(status) = helper.0.try_wait().unwrap() {
            panic!("{status}: {}", folder.read("helper.log"));
        }
        folder.0.join("app").exists().then_some(())
    });
    let app = pid_in(&folder, "app");
    assert!(!is_dead(app.0));
    drop(helper);
    until("the app to die", || is_dead(app.0).then_some(()));
}

/// `spec`, for an app with sound.
fn with_sound(mut spec: SpawnSpec) -> SpawnSpec {
    spec.sound = true;
    spec
}

/// What the files of a report lead to, by number.
fn files_of(report: &[String]) -> BTreeMap<&str, &str> {
    values(report, "fd")
        .iter()
        .map(|line| line.split_once(' ').unwrap())
        .collect()
}

/// The value of an environment variable in a report.
fn value_of_env<'a>(report: &'a [String], name: &str) -> &'a str {
    let prefix = format!("env {name}=");
    report
        .iter()
        .find_map(|line| line.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("no {name} in {report:?}"))
}

fn fcntl_get(file: &impl AsRawFd, what: libc::c_int) -> libc::c_int {
    // SAFETY: the commands asked for here take no argument.
    check(unsafe { libc::fcntl(file.as_raw_fd(), what) }).unwrap()
}

/// Everything up to the end of the pipe, which must come in time.
fn read_to_end(pipe: &mut PipeReader) -> Vec<u8> {
    let mut got = Vec::new();
    let mut buffer = [0; 4096];
    until("the end of the sound", || match pipe.read(&mut buffer) {
        Ok(0) => Some(()),
        Ok(length) => {
            got.extend_from_slice(&buffer[..length]);
            None
        }
        Err(error) if error.kind() == ErrorKind::WouldBlock => None,
        Err(error) => panic!("{error}"),
    });
    got
}

/// The number of bytes waiting in a pipe.
fn waiting_in(pipe: &PipeReader) -> usize {
    let mut waiting: libc::c_int = 0;
    // SAFETY: FIONREAD writes one int.
    check(unsafe { libc::ioctl(pipe.as_raw_fd(), libc::FIONREAD, &mut waiting) }).unwrap();
    usize::try_from(waiting).unwrap()
}

#[test]
fn a_sound_app_gets_descriptor_5() {
    let folder = Folder::new();
    // With these held, the host's own number 5 is certainly in use.
    let _low: Vec<File> = (0..6).map(|_| File::open("/dev/null").unwrap()).collect();
    let _leaked = leak_a_file();
    let report = report_of(with_sound(testapp(&folder.0)), &folder);
    let files = files_of(&report);
    assert!(
        files.get("5").is_some_and(|file| file.starts_with("pipe:")),
        "descriptor 5 is closed: {files:?}"
    );
    assert!(
        files.keys().eq(&["0", "1", "2", "3", "4", "5"]),
        "{files:?}"
    );
    assert_ne!(files["5"], files["1"]);
    assert_eq!(value_of_env(&report, "MOGRIX_SOUND_FD"), "5");

    // More than the pipe holds: the app must wait until it is read.
    let folder = Folder::new();
    let script = "cat /proc/$$/fdinfo/5 >\"$HOME/info\"; head -c 100000 /dev/zero >&5; \
                  echo >\"$HOME/done\"";
    let mut app = spawn(with_sound(shell(&folder.0, script))).unwrap();
    let mut sound = app.take_sound().expect("no read end");
    assert!(app.take_sound().is_none(), "the read end was given twice");
    assert_eq!(fcntl_get(&sound, libc::F_GETPIPE_SZ), 16 * 1024);
    assert_ne!(fcntl_get(&sound, libc::F_GETFL) & libc::O_NONBLOCK, 0);
    until("the pipe to fill", || {
        (waiting_in(&sound) == 16 * 1024).then_some(())
    });
    sleep(Duration::from_millis(100));
    assert!(!folder.0.join("done").exists(), "the app did not wait");
    assert_eq!(read_to_end(&mut sound).len(), 100_000);
    finish_with_0(&mut app, &folder);
    assert!(folder.0.join("done").exists());
    let info = folder.read("info");
    let flags = info
        .lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .unwrap();
    let flags = libc::c_int::from_str_radix(flags.trim(), 8).unwrap();
    assert_eq!(flags & libc::O_NONBLOCK, 0, "the app's end does not block");
}

#[test]
fn other_apps_do_not() {
    let folder = Folder::new();
    let _low: Vec<File> = (0..6).map(|_| File::open("/dev/null").unwrap()).collect();
    let mut app = spawn(testapp(&folder.0)).unwrap();
    assert!(app.take_sound().is_none());
    finish_with_0(&mut app, &folder);
    let report: Vec<String> = folder.read("report").lines().map(str::to_owned).collect();
    assert_only_files_0_to_4(&report, &folder.0);
    assert!(
        !report.iter().any(|line| line.contains("MOGRIX_SOUND_FD")),
        "{report:?}"
    );
}

#[test]
fn the_pipe_ends_with_the_group() {
    let folder = Folder::new();
    // The app ends at once and leaves a child that holds the pipe.
    let script = "test -e /proc/$$/fd/5 || { echo descriptor 5 is closed; exit 1; }; \
                  sleep 30 & echo $! >\"$HOME/child\"; printf hi >&5";
    let mut app = spawn(with_sound(shell(&folder.0, script))).unwrap();
    let pid = app.pid();
    until("the app to exit", || is_dead(pid).then_some(()));
    let log = folder.read("app.log");
    assert!(!log.contains("descriptor 5 is closed"), "{log}");
    let child = pid_in(&folder, "child");
    let mut sound = app.take_sound().expect("no read end");

    let mut buffer = [0; 16];
    assert_eq!(sound.read(&mut buffer).unwrap(), 2);
    // Not the end: the child is still there.
    let error = sound.read(&mut buffer).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock, "{error}");
    assert!(!is_dead(child.0));

    // Kills the group.
    finish_with_0(&mut app, &folder);
    assert_eq!(read_to_end(&mut sound), b"");
}

#[test]
fn a_child_of_the_app_can_write_to_it() {
    let folder = Folder::new();
    // `env` keeps the shell from running the second one in its own place.
    let script = "/bin/sh -c 'printf child >&5' && env printf ' and env' >&5";
    let mut app = spawn(with_sound(shell(&folder.0, script))).unwrap();
    finish_with_0(&mut app, &folder);
    let mut sound = app.take_sound().expect("no read end");
    assert_eq!(read_to_end(&mut sound), b"child and env");
}

#[test]
fn the_read_end_does_not_leak_to_any_app() {
    let folder = Folder::new();
    // It lists its files while its pipe is open, then stays.
    let script = "ls -l /proc/$$/fd >\"$HOME/new\"; mv \"$HOME/new\" \"$HOME/files\"; \
                  exec sleep 30";
    let mut first = spawn(with_sound(shell(&folder.0, script))).unwrap();
    until("the first app's files", || {
        folder.0.join("files").exists().then_some(())
    });
    let files = folder.read("files");
    let pipe = files
        .lines()
        .find_map(|line| line.split_once(" 5 -> "))
        .unwrap_or_else(|| panic!("descriptor 5 is closed: {files}"))
        .1;
    let sound = first.take_sound().expect("no read end");
    let ours = fs::read_link(format!("/proc/self/fd/{}", sound.as_raw_fd())).unwrap();
    assert_eq!(ours.to_str(), Some(pipe));
    // Its own write end, and not our read end.
    assert_eq!(files.matches(pipe).count(), 1, "{files}");
    assert_ne!(fcntl_get(&sound, libc::F_GETFD) & libc::FD_CLOEXEC, 0);

    for with in [false, true] {
        let other = Folder::new();
        let mut spec = testapp(&other.0);
        spec.sound = with;
        let report = report_of(spec, &other);
        assert!(!report.iter().any(|line| line.contains(pipe)), "{report:?}");
    }
    // A program started some other way gets neither end.
    let listing = Command::new("ls")
        .args(["-l", "/proc/self/fd"])
        .output()
        .unwrap();
    assert!(listing.status.success());
    let listing = String::from_utf8(listing.stdout).unwrap();
    assert!(!listing.contains(pipe), "{listing}");
}

fn document(name: &str, file: File) -> Option<Document> {
    Some(Document {
        name: name.to_owned(),
        file: Arc::new(file),
    })
}

#[test]
fn a_document_is_the_next_file() {
    for (sound, number) in [(false, "5"), (true, "6")] {
        let folder = Folder::new();
        // With these held, the host's own numbers 5 and 6 are certainly in use.
        let _low: Vec<File> = (0..7).map(|_| File::open("/dev/null").unwrap()).collect();
        let _leaked = leak_a_file();
        let path = folder.0.join("book");
        fs::write(&path, "Chapter 1").unwrap();
        let mut file = File::open(&path).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        let mut spec = testapp(&folder.0);
        spec.sound = sound;
        spec.document = document("A Book = $1.epub", file);

        // Again, as the first app leaves it read to its end.
        for spec in [spec.clone(), spec] {
            let report = report_of(spec, &folder);
            let files = files_of(&report);
            let last: usize = number.parse().unwrap();
            let expected: Vec<String> = (0..=last).map(|n| n.to_string()).collect();
            assert!(files.keys().eq(&expected), "{files:?}");
            assert_eq!(Path::new(files[number]), path);
            assert_eq!(value_of_env(&report, "MOGRIX_DOCUMENT_FD"), number);
            assert_eq!(
                value_of_env(&report, "MOGRIX_DOCUMENT_NAME"),
                "A Book = $1.epub"
            );
            assert_eq!(folder.read("document"), "Chapter 1");
            fs::remove_file(folder.0.join("document")).unwrap();
        }
        // The next app has neither the file nor its name.
        let report = report_of(testapp(&folder.0), &folder);
        assert_only_files_0_to_4(&report, &folder.0);
        assert!(!report.iter().any(|line| line.contains("DOCUMENT")));
    }
}

#[test]
fn a_socket_for_the_card_is_the_last_file() {
    for (sound, with_document, number) in [
        (false, false, "5"),
        (true, false, "6"),
        (false, true, "6"),
        (true, true, "7"),
    ] {
        let folder = Folder::new();
        // With these held, the host's own numbers up to 9 are certainly in use.
        let _low: Vec<File> = (0..7).map(|_| File::open("/dev/null").unwrap()).collect();
        let _leaked = leak_a_file();
        let path = folder.0.join("book");
        fs::write(&path, "Chapter 1").unwrap();
        let mut spec = testapp(&folder.0);
        spec.sound = sound;
        spec.reads = true;
        if with_document {
            spec.document = document("a.txt", File::open(&path).unwrap());
        }
        let mut app = spawn(spec).unwrap();
        let files = app.take_files().expect("no socket for the card");
        assert!(app.take_files().is_none());
        finish_with_0(&mut app, &folder);
        // Another test that is just starting a program may have a copy for a moment.
        until("the socket's end", || {
            let over = mogrix_apphost::sys::hung_up(files.as_fd()).unwrap();
            over.then_some(())
        });
        let report = folder.read("report");
        let report: Vec<String> = report.lines().map(str::to_owned).collect();
        let open = files_of(&report);
        let last: usize = number.parse().unwrap();
        let expected: Vec<String> = (0..=last).map(|n| n.to_string()).collect();
        assert!(open.keys().eq(&expected), "{open:?}");
        assert!(open[number].starts_with("socket:") && open[number] != open["3"]);
        assert_eq!(value_of_env(&report, "MOGRIX_FILES_FD"), number);

        // An app without the line has none of it.
        let mut app = spawn(testapp(&folder.0)).unwrap();
        assert!(app.take_files().is_none());
        finish_with_0(&mut app, &folder);
        let report = folder.read("report");
        let report: Vec<String> = report.lines().map(str::to_owned).collect();
        assert_only_files_0_to_4(&report, &folder.0);
        assert!(!report.iter().any(|line| line.contains("MOGRIX_FILES")));
    }
}

#[test]
fn a_socket_for_what_is_near_comes_after_that_for_the_card() {
    for (reads, number) in [(false, "5"), (true, "6")] {
        let folder = Folder::new();
        let mut spec = testapp(&folder.0);
        spec.reads = reads;
        spec.near = true;
        let mut app = spawn(spec).unwrap();
        let near = app.take_near().expect("no socket for what is near");
        assert!(app.take_near().is_none());
        assert_eq!(app.take_files().is_some(), reads);
        finish_with_0(&mut app, &folder);
        // Another test that is just starting a program may have a copy for a moment.
        until("the socket's end", || {
            let over = mogrix_apphost::sys::hung_up(near.as_fd()).unwrap();
            over.then_some(())
        });
        let report = folder.read("report");
        let report: Vec<String> = report.lines().map(str::to_owned).collect();
        let open = files_of(&report);
        let last: usize = number.parse().unwrap();
        assert_eq!(open.len(), last + 1, "{open:?}");
        assert!(open[number].starts_with("socket:") && open[number] != open["3"]);
        assert_eq!(value_of_env(&report, "MOGRIX_NEAR_FD"), number);
    }
}

#[test]
fn nothing_starts_with_a_bad_document() {
    let folder = Folder::new();
    let path = folder.0.join("book");
    fs::write(&path, "Chapter 1").unwrap();
    let good = || File::open(&path).unwrap();
    let both = File::options().read(true).write(true).open(&path).unwrap();
    let long = "a".repeat(256);
    for document in [
        document("a.txt", both),
        document("a.txt", File::open(&folder.0).unwrap()),
        document("a.txt", File::open("/dev/null").unwrap()),
        document("", good()),
        document("..", good()),
        document("a/b.txt", good()),
        document("a\n.txt", good()),
        document(&long, good()),
    ] {
        let mut spec = testapp(&folder.0);
        spec.document = document;
        let what = format!("{:?}", spec.document);
        let error = spawn(spec).expect_err(&what);
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{what}");
    }
    assert!(!folder.0.join("app.log").exists());
}

/// What the kernel answers the app, by name: 0, or the error's number.
fn calls_of(folder: &Folder, network: bool) -> Vec<(String, i32)> {
    let program = env!("CARGO_BIN_EXE_mogrix-testapp");
    let mut app = spawn(SpawnSpec {
        network,
        ..spec_for(&folder.0, program, &["calls"])
    })
    .unwrap();
    finish_with_0(&mut app, folder);
    let line = |line: &str| {
        let (name, error) = line.split_once(' ').unwrap();
        (name.to_owned(), error.parse().unwrap())
    };
    folder.read("calls").lines().map(line).collect()
}

#[test]
fn an_app_gets_on_the_network_only_if_it_asked() {
    for network in [false, true] {
        let folder = Folder::new();
        let calls = calls_of(&folder, network);
        let asked = if network { 0 } else { libc::EACCES };
        for (name, expected) in [
            // The system's own services. An app is handed all that it talks to.
            ("socket-unix", libc::EACCES),
            ("socket-inet", asked),
            ("socket-inet6", asked),
            // Which addresses there are, for names to be looked up.
            ("socket-netlink", asked),
            // Everything on the wire, and other radios.
            ("socket-packet", libc::EACCES),
            ("socket-bluetooth", libc::EACCES),
            // Between an app's own processes: allowed, but there is no room for the answer.
            ("socket-pair-stream", libc::EFAULT),
            ("socket-pair-seqpacket", libc::EFAULT),
            // These could send to a service all the same.
            ("socket-pair-dgram", libc::EACCES),
            ("socket-pair-raw", libc::EACCES),
        ] {
            let found = calls.iter().find(|(found, _)| found == name).unwrap();
            assert_eq!(found.1, expected, "{name}, network {network}");
        }
    }
}

/// Asked for in a way that is answered with something else where it is allowed.
#[test]
fn what_no_app_needs_is_refused_by_the_kernel() {
    let folder = Folder::new();
    let calls = calls_of(&folder, true);
    let other: Vec<_> = calls
        .iter()
        .filter(|(name, error)| !name.starts_with("socket-") && *error != libc::EPERM)
        .collect();
    assert_eq!(other, [] as [&(String, i32); 0]);
    assert!(calls.len() > 12, "{calls:?}");
}
