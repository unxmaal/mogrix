//! Tests that need a range of users really run where there is one, and are
//! skipped elsewhere: at once, and with the reason.

#[path = "common/root.rs"]
mod root;

use root::{as_root, is_program, user_range, INSIST};
use std::fs::{self, Permissions};
use std::os::unix::fs::{chown, symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const NEEDS: &str = "a_file_can_be_given_to_user_990";

#[test]
fn a_file_can_be_given_to_user_990() {
    let Some(folder) = as_root(NEEDS) else {
        return;
    };
    let file = folder.join("file");
    fs::write(&file, "").unwrap();
    chown(&file, Some(990), Some(990)).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().uid(), 990);
}

/// Whether this file gives this user a range, by name or by number.
fn listed(file: &str) -> bool {
    let id = Command::new("id").arg("-un").output().unwrap();
    let name = String::from_utf8(id.stdout).unwrap();
    // SAFETY: getuid has no arguments and cannot fail.
    let number = unsafe { libc::getuid() }.to_string();
    let lines = fs::read_to_string(file).unwrap_or_default();
    lines
        .lines()
        .filter_map(|line| line.split(':').next())
        .any(|user| user == name.trim() || user == number)
}

#[test]
fn nothing_is_skipped_where_a_range_is_set_up() {
    let namespace = Command::new("unshare").args(["--user", "true"]).output();
    let set_up = is_program("newuidmap")
        && is_program("newgidmap")
        && listed("/etc/subuid")
        && listed("/etc/subgid")
        && namespace.is_ok_and(|out| out.status.success());
    if set_up {
        assert_eq!(user_range(), Ok(()));
    }
}

/// A folder of programs, removed when dropped.
struct Programs(PathBuf);

impl Programs {
    fn new(name: &str) -> Programs {
        let name = format!("programs-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        Programs(folder)
    }

    fn script(self, name: &str, does: &str) -> Programs {
        let path = self.0.join(name);
        fs::write(&path, format!("#!/bin/sh\n{does}\n")).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
        self
    }

    fn real(self, name: &str) -> Programs {
        let path = ["/usr/bin", "/bin"].map(|folder| Path::new(folder).join(name));
        let real = path.iter().find(|path| path.exists()).unwrap();
        symlink(real, self.0.join(name)).unwrap();
        self
    }
}

impl Drop for Programs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs the test above with this `PATH`. Whether it passed, and what it said.
fn run(path: &str, insist: &str) -> (bool, String) {
    let before = Instant::now();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", NEEDS])
        .env("PATH", path)
        .env(INSIST, insist)
        .output()
        .unwrap();
    let took = before.elapsed();
    assert!(took < Duration::from_secs(10), "it took {took:?}");
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&text).into_owned();
    (output.status.success(), text)
}

#[test]
fn without_a_range_it_is_skipped_at_once_or_fails_if_asked_to() {
    let none = Programs::new("none");
    let none = ["timeout", "unshare", "true", "sh", "mount"]
        .into_iter()
        .fold(none, Programs::real);
    // As `unshare` does where it is not allowed to: its helper stays.
    let refused = Programs::new("refused")
        .script("newuidmap", "exit 0")
        .script("newgidmap", "exit 0")
        .script("unshare", "sleep 20 &\necho not permitted >&2\nexit 1");
    let unlisted = Programs::new("unlisted")
        .script("newuidmap", "exit 1")
        .script("newgidmap", "exit 1");
    let others = std::env::var("PATH").unwrap();
    let with = |programs: &Programs| format!("{}:{others}", programs.0.display());
    for (path, why) in [
        (none.0.display().to_string(), "there is no newuidmap"),
        (with(&refused), "not permitted"),
        (with(&unlisted), "exit status: 1"),
    ] {
        let (passed, said) = run(&path, "");
        assert!(passed, "{said}");
        let skipped = format!("{NEEDS} SKIPPED, it needs a range of users: ");
        assert!(said.contains(&skipped), "{said}");
        assert!(said.contains(why), "{said}");

        let (passed, said) = run(&path, "1");
        assert!(!passed, "{said}");
        assert!(said.contains(INSIST) && said.contains(why), "{said}");
    }
}
