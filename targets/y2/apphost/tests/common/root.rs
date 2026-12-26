//! Runs a test again as root of a new user namespace that has a range of
//! users, 990 among them. That needs `newuidmap`, a line for this user in
//! `/etc/subuid` and `/etc/subgid`, and leave to make namespaces.
//!
//! Without them the test is skipped, and standard error says why. With
//! `MOGRIX_NEED_USER_RANGE` set it fails instead.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};

const INSIDE: &str = "MOGRIX_ROOT_FOLDER";
pub const INSIST: &str = "MOGRIX_NEED_USER_RANGE";
const NAMESPACES: [&str; 8] = [
    "unshare",
    "--map-auto",
    "--map-root-user",
    "--mount",
    "--pid",
    "--fork",
    "--mount-proc",
    "--kill-child",
];

/// The folder, in memory, if this already is that run. `None` once that run
/// has passed, or if there can be none.
pub fn as_root(test: &str) -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os(INSIDE) {
        return Some(folder.into());
    }
    if let Err(why) = user_range() {
        let insist = std::env::var_os(INSIST).is_some_and(|value| !value.is_empty());
        assert!(!insist, "{INSIST} is set, but there is no range: {why}");
        // Not `eprintln!`, which is not seen when a test passes.
        let line = format!("{test} SKIPPED, it needs a range of users: {why}\n");
        io::stderr().write_all(line.as_bytes()).unwrap();
        return None;
    }
    let folder = std::env::temp_dir().join(format!("root-{}-{test}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let mut command = limited(30);
    command
        .args(NAMESPACES)
        .args([
            "sh",
            "-c",
            "mount -t tmpfs -o mode=755 y2 \"$1\" && shift && exec \"$@\"",
        ])
        .arg("sh")
        .arg(&folder)
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(INSIDE, &folder);
    let (status, text) = said(command, test);
    fs::remove_dir(&folder).unwrap();
    // A name that matches no test would also succeed.
    assert!(
        status.success() && text.contains("1 passed"),
        "{status}: {text}"
    );
    None
}

/// Whether there can be such a run, or why not. Finds out once.
pub fn user_range() -> Result<(), String> {
    // Not found out yet.
    Ok(())
}

pub fn is_program(name: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|folder| {
        let found = fs::metadata(folder.join(name));
        found.is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    })
}

fn limited(seconds: u32) -> Command {
    let mut command = Command::new("timeout");
    command.args(["-k", "1", &seconds.to_string()]);
    command
}

fn said(mut command: Command, _name: &str) -> (ExitStatus, String) {
    let output = command.stdin(Stdio::null()).output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status, String::from_utf8_lossy(&text).into_owned())
}
