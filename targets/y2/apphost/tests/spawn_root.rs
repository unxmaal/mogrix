//! What `spawn` does when the host is root, as on the player.
//!
//! No real root is needed: the tests run this binary again inside a new user
//! namespace, where it is root and user 990 exists, with a folder of its own in
//! memory. `common/root.rs` says what that needs, and what happens without it.

#[path = "common/root.rs"]
mod root;

use mogrix_apphost::spawn::{spawn, App, SpawnSpec, User};
use root::as_root;
use std::fs;
use std::os::unix::fs::{chown, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::thread::sleep;
use std::time::{Duration, Instant};

const APP_USER: User = User { uid: 990, gid: 990 };
const LIMIT: Duration = Duration::from_secs(10);

/// `program` as user 990, with a state folder that user owns.
fn spec(folder: &Path, program: &Path, args: &[&str]) -> SpawnSpec {
    let state = folder.join("state");
    fs::create_dir(&state).unwrap();
    chown(&state, Some(APP_USER.uid), Some(APP_USER.gid)).unwrap();
    SpawnSpec {
        program: program.to_owned(),
        args: args.iter().map(Into::into).collect(),
        app_dir: folder.join("app"),
        state_dir: state,
        log: folder.join("app.log"),
        user: Some(APP_USER),
        max_processes: Some(32),
        sound: false,
        reads: false,
        near: false,
        network: false,
        document: None,
    }
}

fn finish(app: &mut App) -> ExitStatus {
    let end = Instant::now() + LIMIT;
    loop {
        if let Some(status) = app.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < end, "the app did not end");
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn app_runs_as_user_990_and_nothing_more() {
    let Some(folder) = as_root("app_runs_as_user_990_and_nothing_more") else {
        return;
    };
    // As the microphone on the player: root's, for the sound group, which the host is in here.
    const SOUND: u32 = 29;
    let microphone = folder.join("pcmC0D3c");
    fs::write(&microphone, "voice").unwrap();
    chown(&microphone, Some(0), Some(SOUND)).unwrap();
    fs::set_permissions(&microphone, fs::Permissions::from_mode(0o660)).unwrap();
    // SAFETY: setgroups reads one group from the array.
    assert_eq!(unsafe { libc::setgroups(1, [SOUND].as_ptr()) }, 0);
    let script = "cat /proc/self/status >\"$HOME/status\"; \
                  touch \"$HOME/../escaped\" 2>/dev/null; \
                  test -e \"$1\" && echo there >\"$HOME/heard\"; \
                  cat \"$1\" >>\"$HOME/heard\" 2>/dev/null; exit 0";
    let args = ["-c", script, "app", microphone.to_str().unwrap()];
    let mut app = spawn(spec(&folder, Path::new("/bin/sh"), &args)).unwrap();
    assert_eq!(finish(&mut app).code(), Some(0));

    let status = fs::read_to_string(folder.join("state/status")).unwrap();
    let field = |name: &str| -> Vec<&str> {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap_or_else(|| panic!("no {name} in {status}"))
            .split_whitespace()
            .collect()
    };
    // Real, effective, saved and file system ids.
    assert_eq!(field("Uid:"), ["990"; 4]);
    assert_eq!(field("Gid:"), ["990"; 4]);
    assert_eq!(field("Groups:"), Vec::<&str>::new());
    for set in ["CapPrm:", "CapEff:", "CapAmb:"] {
        assert_eq!(field(set), ["0000000000000000"], "{set}");
    }
    assert_eq!(field("NoNewPrivs:"), ["1"]);
    let heard = fs::read_to_string(folder.join("state/heard")).unwrap();
    assert_eq!(heard, "there\n", "it opened the microphone");
    assert!(
        !folder.join("escaped").exists(),
        "it wrote outside its folder"
    );
}

#[test]
fn limits_apply_as_user_990() {
    let Some(folder) = as_root("limits_apply_as_user_990") else {
        return;
    };
    let program = folder.join("testapp");
    fs::copy(env!("CARGO_BIN_EXE_mogrix-testapp"), &program).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let mut app = spawn(spec(&folder, &program, &["report"])).unwrap();
    assert_eq!(finish(&mut app).code(), Some(0));
    let report = fs::read_to_string(folder.join("state/report")).unwrap();
    assert!(
        report.lines().any(|line| line == "limit nproc 32 32"),
        "{report}"
    );
    assert!(
        report.lines().any(|line| line == "limit core 0 0"),
        "{report}"
    );
}

#[test]
fn app_as_user_990_dies_with_the_thread_that_started_it() {
    let Some(folder) = as_root("app_as_user_990_dies_with_the_thread_that_started_it") else {
        return;
    };
    // The signal is cleared by a change of user, so it must be set after it.
    let spec = spec(&folder, Path::new("/bin/sleep"), &["60"]);
    let pid = std::thread::spawn(move || {
        let app = spawn(spec).unwrap();
        let pid = libc::pid_t::try_from(app.pid()).unwrap();
        // Without this, dropping the app would kill it.
        std::mem::forget(app);
        pid
    })
    .join()
    .unwrap();
    let end = Instant::now() + LIMIT;
    let mut status = 0;
    // SAFETY: status is valid for writing.
    while unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } == 0 {
        assert!(Instant::now() < end, "the app outlived its thread");
        sleep(Duration::from_millis(5));
    }
    assert_eq!(ExitStatus::from_raw(status).signal(), Some(libc::SIGKILL));
}

#[test]
fn a_full_disk_does_not_stop_the_app() {
    let Some(folder) = as_root("a_full_disk_does_not_stop_the_app") else {
        return;
    };
    let small = folder.join("small");
    fs::create_dir(&small).unwrap();
    let mounted = Command::new("mount")
        .args(["-t", "tmpfs", "-o", "size=16k", "y2-small"])
        .arg(&small)
        .status()
        .unwrap();
    assert!(mounted.success());
    // More than the disk and a pipe hold together.
    let script = "head -c 1000000 /dev/zero && echo done >\"$HOME/done\"";
    let mut spec = spec(&folder, Path::new("/bin/sh"), &["-c", script]);
    spec.log = small.join("app.log");
    let mut app = spawn(spec).unwrap();
    assert_eq!(finish(&mut app).code(), Some(0));
    assert_eq!(
        fs::read_to_string(folder.join("state/done")).unwrap(),
        "done\n"
    );
    assert!(fs::metadata(small.join("app.log")).unwrap().len() <= 16 * 1024);
}
