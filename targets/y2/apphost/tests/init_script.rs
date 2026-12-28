//! `S89mogrix-appd` on a copy with other paths, under BusyBox as on the player,
//! with stand-ins for the supervisor and the launcher.
//!
//! `PLATFORM_SUPERVISE` may name the image's own supervisor to use instead.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const SCRIPT: &str = include_str!("../init/S89mogrix-appd");
/// Keeps to what the image's supervisor does, as far as the script can tell.
const SUPERVISOR: &str = r#"#!/bin/sh
case "$1:$2" in apps:mogrix-appd) ;; *) exit 2;; esac
child=
stop() { [ -z "$child" ] || kill -TERM "$child" 2>/dev/null || :; exit 0; }
trap stop TERM INT
attempt=0
while [ "$attempt" -lt 5 ]; do
    /usr/sbin/mogrix-appd >/run/y2/apps-last.log 2>&1 &
    child=$!
    wait "$child"; result=$?
    child=
    [ "$result" -ne 0 ] || exit 0
    attempt=$((attempt+1))
    sleep $((attempt*2))
done
exit 1
"#;

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        sleep(Duration::from_millis(10));
    }
}

struct Player(PathBuf);

impl Player {
    fn new() -> Player {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("init-{}-{n}", std::process::id()));
        for folder in [
            "bin",
            "data",
            "run/y2",
            "usr/bin",
            "usr/sbin",
            "usr/libexec/y2",
        ] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let player = Player(root);
        for name in [
            "sh",
            "start-stop-daemon",
            "sleep",
            "tr",
            "grep",
            "mkdir",
            "chmod",
            "cat",
        ] {
            symlink("/usr/bin/busybox", player.0.join("bin").join(name)).unwrap();
        }
        let root = player.0.display();
        // Only root can give files away.
        player.program(
            "bin/chown",
            &format!("#!/bin/sh\necho \"$@\" >>{root}/chown"),
        );
        player.program("bin/mountpoint", "#!/bin/sh\n[ \"$1 $2\" = '-q /data' ]");
        let supervisor = std::env::var_os("PLATFORM_SUPERVISE").map_or_else(
            || SUPERVISOR.to_owned(),
            |path| fs::read_to_string(path).unwrap(),
        );
        let place = |text: &str| {
            text.replace("/run/", &format!("{root}/run/"))
                .replace("/usr/", &format!("{root}/usr/"))
                .replace("/data/", &format!("{root}/data/"))
                // This shell prefers its own to those in `PATH`.
                .replace("chown 0", &format!("{root}/bin/chown 0"))
                .replace("mountpoint -q", &format!("{root}/bin/mountpoint -q"))
        };
        // The player's shell is BusyBox, this computer's may be another.
        let supervisor = supervisor.replacen("#!/bin/sh\n", "#!/bin/busybox sh\n", 1);
        assert!(supervisor.starts_with("#!/bin/busybox sh\n"));
        player.program("usr/libexec/y2/platform-supervise", &place(&supervisor));
        player.program("S89", &place(SCRIPT));
        player
    }

    fn program(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A launcher that says that it was started, and with what, and does `then`.
    /// Its name is what the player's launcher has: its own path.
    fn launcher(&self, then: &str) {
        let root = self.0.display();
        self.program(
            "usr/sbin/mogrix-appd",
            &format!("#!/bin/sh\necho \"start $*\" >>{root}/starts\n{then}\n"),
        );
    }

    fn stays(&self) {
        let path = self.0.join("usr/sbin/mogrix-appd");
        // `bash`, as `sh` cannot give a program another name.
        self.launcher(&format!(
            "exec /bin/bash -c 'exec -a {} /usr/bin/sleep 60'",
            path.display()
        ));
    }

    fn starts(&self) -> Vec<String> {
        let text = fs::read_to_string(self.0.join("starts")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn script(&self, args: &[&str]) -> (Output, Duration) {
        let before = Instant::now();
        let output = Command::new(self.0.join("bin/sh"))
            .arg(self.0.join("S89"))
            .args(args)
            .env("PATH", self.0.join("bin"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (output, before.elapsed())
    }

    fn code(&self, args: &[&str]) -> Option<i32> {
        let (output, _) = self.script(args);
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
        output.status.code()
    }

    /// Processes that have a path of this player in their command line.
    fn running(&self, name: &str) -> Vec<u32> {
        let path = self.0.join(name).display().to_string();
        let processes = fs::read_dir("/proc").unwrap();
        processes
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let line = fs::read(entry.path().join("cmdline")).ok()?;
                let found = line.split(|&b| b == 0).any(|word| word == path.as_bytes());
                found.then(|| entry.file_name().to_str()?.parse().ok())?
            })
            .collect()
    }

    fn supervisor(&self) -> Vec<u32> {
        self.running("usr/libexec/y2/platform-supervise")
    }

    fn launchers(&self) -> Vec<u32> {
        self.running("usr/sbin/mogrix-appd")
    }

    fn wait_for_launcher(&self) -> u32 {
        until("the launcher", || {
            // Between the script and what it becomes there is another program.
            let found = self.launchers();
            let name = fs::read_to_string(format!("/proc/{}/comm", found.first()?)).ok()?;
            (name == "sleep\n").then(|| found[0])
        })
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        for pid in self.supervisor().into_iter().chain(self.launchers()) {
            // SAFETY: kill takes no pointer, and only a process with a path of
            // this test has the number.
            unsafe { libc::kill(pid.cast_signed(), libc::SIGKILL) };
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Bystander(Child);

impl Drop for Bystander {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn it_starts_one_launcher_and_ends_it() {
    let player = Player::new();
    player.stays();
    let (output, took) = player.script(&["start"]);
    assert!(output.status.success(), "{output:?}");
    assert!(took < Duration::from_secs(2), "it held up the boot");
    player.wait_for_launcher();
    assert_eq!(player.starts(), ["start "]);
    let folder = player.0.join("run/mogrix");
    let mode = fs::metadata(&folder).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o750);
    let owner = fs::read_to_string(player.0.join("chown")).unwrap();
    assert_eq!(owner, format!("0:991 {}\n", folder.display()));

    // Again it does nothing.
    assert_eq!(player.code(&["start"]), Some(0));
    sleep(Duration::from_millis(300));
    assert_eq!(player.supervisor().len(), 1);
    assert_eq!(player.starts().len(), 1);

    assert_eq!(player.code(&["stop"]), Some(0));
    assert!(player.supervisor().is_empty());
    assert!(player.launchers().is_empty());
    assert_eq!(player.code(&["stop"]), Some(0), "nothing to stop");

    assert_eq!(player.code(&["restart"]), Some(0));
    player.wait_for_launcher();
    assert_eq!(player.code(&["restart"]), Some(0));
    until("another", || (player.starts().len() == 3).then_some(()));
    assert_eq!(player.supervisor().len(), 1);
}

/// Before the launcher and the player's program, which would see no apps.
#[test]
fn apps_in_the_old_folder_are_moved_first() {
    let player = Player::new();
    let root = player.0.display();
    let mover = |then: &str| {
        let text =
            format!("#!/bin/sh\necho \"$*\" >>{root}/moves\necho moved >>{root}/starts\n{then}\n");
        player.program("usr/bin/mogrix-app", &text);
    };
    mover("");
    player.stays();
    assert_eq!(player.code(&["start"]), Some(0));
    player.wait_for_launcher();
    assert_eq!(player.starts(), ["start "], "there are none");
    assert_eq!(player.code(&["stop"]), Some(0));

    fs::create_dir(player.0.join("data/apps")).unwrap();
    for then in ["", "exit 1"] {
        let _ = fs::remove_file(player.0.join("starts"));
        mover(then);
        let (output, _) = player.script(&["start"]);
        assert!(output.status.success(), "{output:?}");
        player.wait_for_launcher();
        assert_eq!(player.starts(), ["moved", "start "]);
        assert_eq!(player.code(&["stop"]), Some(0));
    }
    let moves = fs::read_to_string(player.0.join("moves")).unwrap();
    let wanted = format!("adopt {root}/data/apps\n");
    assert_eq!(moves, wanted.repeat(2));
}

#[test]
fn a_launcher_that_cannot_start_does_not_hold_up_the_boot() {
    let player = Player::new();
    player.launcher("exit 1");
    let (output, took) = player.script(&["start"]);
    assert!(output.status.success(), "{output:?}");
    assert!(took < Duration::from_secs(2));
    until("the first start", || {
        (player.starts().len() == 1).then_some(())
    });
    sleep(Duration::from_millis(300));
    // In its pause the supervisor hears nothing, and still it is gone at once.
    let (output, took) = player.script(&["stop"]);
    assert!(output.status.success(), "{output:?}");
    assert!(took < Duration::from_secs(4), "{took:?}");
    assert!(player.supervisor().is_empty());
    sleep(Duration::from_secs(3));
    assert_eq!(player.starts().len(), 1, "it was started again");

    // Not even there.
    fs::remove_file(player.0.join("usr/sbin/mogrix-appd")).unwrap();
    assert_eq!(player.script(&["start"]).0.status.code(), Some(0));
    assert_eq!(player.script(&["stop"]).0.status.code(), Some(0));
}

#[test]
fn a_launcher_that_does_not_end_is_given_up() {
    let player = Player::new();
    let path = player.0.join("usr/sbin/mogrix-appd");
    player.launcher(&format!(
        "trap '' TERM; exec /bin/bash -c 'exec -a {} /usr/bin/sleep 60'",
        path.display()
    ));
    assert_eq!(player.code(&["start"]), Some(0));
    player.wait_for_launcher();
    let (output, took) = player.script(&["stop"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stderr, b"mogrix-appd does not end\n");
    assert!(
        took > Duration::from_secs(5) && took < Duration::from_secs(15),
        "{took:?}"
    );
}

#[test]
fn a_launcher_without_its_supervisor_is_ended_too() {
    let player = Player::new();
    player.stays();
    assert_eq!(player.code(&["start"]), Some(0));
    player.wait_for_launcher();
    for pid in player.supervisor() {
        // SAFETY: kill takes no pointer, and the number is the supervisor's.
        unsafe { libc::kill(pid.cast_signed(), libc::SIGKILL) };
    }
    until("its end", || player.supervisor().is_empty().then_some(()));
    assert_eq!(player.launchers().len(), 1);
    assert_eq!(player.code(&["stop"]), Some(0));
    assert!(player.launchers().is_empty());
}

#[test]
fn an_old_number_in_the_file_is_nobodys() {
    let player = Player::new();
    player.stays();
    let mut bystander = Bystander(Command::new("sleep").arg("60").spawn().unwrap());
    let file = player.0.join("run/y2/apps-supervisor.pid");
    for old in [
        format!("{}\n", bystander.0.id()),
        "\n".into(),
        "-1\n".into(),
        "x".into(),
    ] {
        fs::write(&file, &old).unwrap();
        assert_eq!(player.code(&["stop"]), Some(0), "{old:?}");
        assert_eq!(player.code(&["start"]), Some(0), "{old:?}");
        player.wait_for_launcher();
        assert_eq!(player.code(&["stop"]), Some(0));
        assert_eq!(bystander.0.try_wait().unwrap(), None);
    }
}

#[test]
fn nothing_starts_without_data_or_during_maintenance() {
    let player = Player::new();
    player.stays();
    let pending = player.0.join("data/system/platform");
    fs::create_dir_all(&pending).unwrap();
    fs::write(pending.join("maintenance-pending"), "").unwrap();
    assert_eq!(player.code(&["start"]), Some(1));
    fs::remove_file(pending.join("maintenance-pending")).unwrap();
    player.program("bin/mountpoint", "#!/bin/sh\nexit 1");
    assert_eq!(player.code(&["start"]), Some(1));
    player.program("bin/mountpoint", "#!/bin/sh\nexit 0");
    player.program("bin/chown", "#!/bin/sh\nexit 1");
    assert_eq!(player.code(&["start"]), Some(1));
    for wrong in [&[][..], &["status"], &[""]] {
        assert_eq!(player.code(wrong), Some(2));
    }
    assert!(player.supervisor().is_empty() && player.starts().is_empty());
}

#[test]
fn the_script_can_be_run() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("init/S89mogrix-appd");
    let mode = fs::metadata(path).unwrap().permissions().mode();
    // Group write is the checkout's umask; git keeps only that it can be run.
    assert_eq!(mode & 0o757, 0o755, "{mode:o}");
}
