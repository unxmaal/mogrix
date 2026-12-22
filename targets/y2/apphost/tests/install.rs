#![cfg(feature = "testkit")]

use mogrix_apphost::bundle::Bundle;
use mogrix_apphost::fsys::{free_space, Lock};
use mogrix_apphost::install::{install, remove, InstallError, Installed, Step, Target, RESERVE};
use mogrix_apphost::manifest::Manifest;
use mogrix_apphost::spawn::User;
use mogrix_apphost::testkit::{Builder, TestKey};
use mogrix_apphost::unpack::UnpackError;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{chown, lchown, symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const ID: &str = "testapp";
const LIMIT: Duration = Duration::from_secs(10);
const PLENTY: u64 = 1 << 40;
const INSIDE: &str = "INSTALL_ROOT_FOLDER";

/// One release of the test app.
struct Release {
    bundle: Bundle,
    name: String,
    level: Vec<u8>,
}

/// A folder for one test, removed when dropped. The apps go in `apps`, which
/// does not exist yet.
struct Test {
    dir: PathBuf,
    key: TestKey,
    user: User,
}

impl Test {
    fn new() -> Test {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("install-{}-{n}", std::process::id()));
        Test::in_folder(dir)
    }

    fn in_folder(dir: PathBuf) -> Test {
        fs::create_dir_all(&dir).unwrap();
        let owner = fs::metadata(&dir).unwrap();
        Test {
            user: User {
                uid: owner.uid(),
                gid: owner.gid(),
            },
            dir,
            key: TestKey::new().unwrap(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.join("data/apps")
    }

    fn app(&self) -> PathBuf {
        self.root().join(ID)
    }

    fn state(&self) -> PathBuf {
        self.root().join("state").join(ID)
    }

    fn open(&self, builder: &Builder) -> Bundle {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = self.dir.join(format!("{n}.run"));
        builder.write(&self.key, &path).unwrap();
        Bundle::open(&path, self.key.public()).unwrap()
    }

    fn release(&self, version: &str) -> Release {
        let level = format!("level of {version}\n").into_bytes();
        let bundle = self.open(&builder(version, &level));
        let name = format!("{version}-{}", bundle.manifest().build);
        Release {
            bundle,
            name,
            level,
        }
    }

    fn install_with(
        &self,
        bundle: &Bundle,
        free: u64,
        hook: &mut dyn FnMut(Step) -> io::Result<()>,
    ) -> Result<Installed, InstallError> {
        let free = move |_: &Path| Ok(free);
        let target = Target {
            root: &self.root(),
            user: self.user,
            free_space: &free,
        };
        install(bundle, &target, hook)
    }

    fn try_install(&self, release: &Release) -> Result<Installed, InstallError> {
        self.install_with(&release.bundle, PLENTY, &mut |_| Ok(()))
    }

    fn install(&self, release: &Release) {
        let installed = self.try_install(release).expect("should install");
        assert_eq!(installed.id, ID);
        assert_eq!(installed.release, release.name);
        assert!(
            installed.cleanup_failed.is_none(),
            "{:?}",
            installed.cleanup_failed
        );
    }

    fn remove(&self, with_state: bool) -> Result<(), InstallError> {
        remove(&self.root(), ID, with_state, &mut |_| Ok(()))
    }

    /// `current` leads to the whole of `release`.
    fn runs(&self, release: &Release) {
        let current = self.app().join("current");
        assert_eq!(
            fs::read_link(&current).unwrap(),
            Path::new(&release.name),
            "current"
        );
        assert_complete(&current, release);
    }

    /// The releases that are on the disk, in order.
    fn releases(&self) -> Vec<String> {
        names(&self.app())
            .into_iter()
            .filter(|name| name != "current" && !name.starts_with('.'))
            .collect()
    }

    /// There is nothing but these releases and what belongs to them.
    fn has_only(&self, kept: &[&Release]) {
        let mut expected: Vec<String> = kept.iter().map(|r| r.name.clone()).collect();
        expected.sort();
        assert_eq!(self.releases(), expected);
        assert_eq!(names(&self.root()), [".lock", "state", ID]);
        let hidden: Vec<String> = names(&self.app())
            .into_iter()
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(hidden.len() < kept.len().max(1), "left over: {hidden:?}");
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn builder(version: &str, level: &[u8]) -> Builder {
    Builder::new()
        .version(version)
        .file("bin/testapp", b"run")
        .file("share/level", level)
}

fn assert_complete(folder: &Path, release: &Release) {
    assert_eq!(fs::read(folder.join("bin/testapp")).unwrap(), b"run");
    assert_eq!(fs::read(folder.join("share/level")).unwrap(), release.level);
    let json = fs::read(folder.join("app.json")).unwrap();
    assert_eq!(&Manifest::parse(&json).unwrap(), release.bundle.manifest());
}

/// The names in a folder, sorted.
fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap_or_else(|e| panic!("{}: {e}", folder.display()))
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn fresh_install_layout() {
    let test = Test::new();
    let one = test.release("1.0");
    test.install(&one);

    test.runs(&one);
    test.has_only(&[&one]);
    assert_eq!(names(&test.app()), [one.name.as_str(), "current"]);
    let folder = test.app().join(&one.name);
    assert_eq!(names(&folder), ["app.json", "bin", "share"]);
    // The signed bytes, without the newlines that pad them.
    let mut signed = one.bundle.manifest_bytes().to_vec();
    while signed.last() == Some(&b'\n') {
        signed.pop();
    }
    assert_eq!(fs::read(folder.join("app.json")).unwrap(), signed);
    assert_eq!(names(&test.state()), Vec::<String>::new());
}

#[test]
fn folders_are_0755_under_umask_077() {
    // The umask belongs to the whole process, so the test runs itself again.
    if std::env::var_os("INSTALL_UNDER_UMASK").is_none() {
        let out = Command::new("timeout")
            .args(["-k", "1", "60", "/bin/sh", "-c", "umask 077 && exec \"$@\""])
            .arg("sh")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "folders_are_0755_under_umask_077", "--nocapture"])
            .env("INSTALL_UNDER_UMASK", "1")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success() && text.contains("1 passed"),
            "under umask 077: {text}"
        );
        return;
    }
    let test = Test::new();
    let one = test.release("1.0");
    test.install(&one);

    let release = test.app().join(&one.name);
    for (path, expected) in [
        (test.dir.join("data"), 0o755),
        (test.root(), 0o755),
        (test.app(), 0o755),
        (release.clone(), 0o755),
        (release.join("bin"), 0o755),
        (release.join("share"), 0o755),
        (release.join("bin/testapp"), 0o755),
        (release.join("share/level"), 0o644),
        (release.join("app.json"), 0o644),
        (test.root().join("state"), 0o755),
        (test.state(), 0o700),
        (test.root().join(".lock"), 0o600),
    ] {
        assert_eq!(mode(&path), expected, "{}", path.display());
    }
}

#[test]
fn state_folder_belongs_to_the_app_user() {
    let test = Test::new();
    let one = test.release("1.0");
    test.install(&one);
    let found = fs::symlink_metadata(test.state()).unwrap();
    assert!(found.is_dir());
    assert_eq!((found.uid(), found.gid()), (test.user.uid, test.user.gid));
    assert_eq!(mode(&test.state()), 0o700);

    // Only root may give a folder away.
    let mut other = Test::new();
    other.user.uid += 1;
    let one = other.release("1.0");
    let error = other.try_install(&one).unwrap_err();
    assert!(
        matches!(&error, InstallError::State(e) if e.kind() == ErrorKind::PermissionDenied),
        "{error:?}"
    );
    assert!(!exists(&other.app().join("current")));
    assert_eq!(names(&other.root()), [".lock", "state"]);
    assert_eq!(names(&other.root().join("state")), Vec::<String>::new());
}

/// Runs `test` again as root of a new namespace, or returns the folder if this
/// already is that run. As `tests/spawn_root.rs` does.
fn as_root(test: &str) -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os(INSIDE) {
        return Some(folder.into());
    }
    let folder = std::env::temp_dir().join(format!("install-root-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let output = Command::new("timeout")
        .args(["-k", "1", "30", "unshare", "--map-auto", "--map-root-user"])
        .args(["--mount", "--pid", "--fork", "--mount-proc", "--kill-child"])
        .args([
            "sh",
            "-c",
            "mount -t tmpfs -o mode=755 y2 \"$1\" && shift && exec \"$@\"",
        ])
        .arg("sh")
        .arg(&folder)
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(INSIDE, &folder)
        .output()
        .unwrap();
    fs::remove_dir(&folder).unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // A name that matches no test would also succeed.
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{}: {text}",
        output.status
    );
    None
}

#[test]
fn state_folder_belongs_to_user_990_when_root() {
    let Some(folder) = as_root("state_folder_belongs_to_user_990_when_root") else {
        return;
    };
    let mut test = Test::in_folder(folder.join("test"));
    test.user = User { uid: 990, gid: 990 };
    let one = test.release("1.0");
    test.install(&one);
    let owner = |path: &Path| {
        let found = fs::symlink_metadata(path).unwrap();
        (found.uid(), found.gid())
    };
    assert_eq!(owner(&test.state()), (990, 990));
    assert_eq!(mode(&test.state()), 0o700);
    for path in [
        test.root(),
        test.root().join("state"),
        test.app(),
        test.app().join(&one.name),
    ] {
        assert_eq!(owner(&path), (0, 0), "{}", path.display());
    }

    // What the app leaves in its folder is not followed, by an update or by a
    // removal.
    let outside = test.dir.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), b"kept").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o711)).unwrap();
    for (link, to) in [("folder", &outside), ("file", &outside.join("kept"))] {
        let link = test.state().join(link);
        symlink(to, &link).unwrap();
        lchown(&link, Some(990), Some(990)).unwrap();
    }
    let untouched = || {
        assert_eq!(owner(&outside), (0, 0));
        assert_eq!(mode(&outside), 0o711);
        assert_eq!(owner(&outside.join("kept")), (0, 0));
        assert_eq!(fs::read(outside.join("kept")).unwrap(), b"kept");
    };
    test.install(&test.release("2.0"));
    assert_eq!(names(&test.state()), ["file", "folder"]);
    untouched();
    test.remove(true).unwrap();
    assert!(!exists(&test.state()));
    untouched();

    // A link in place of the folder itself.
    symlink(&outside, test.state()).unwrap();
    chown(&outside, Some(0), Some(0)).unwrap();
    let error = test.try_install(&one).unwrap_err();
    assert!(matches!(error, InstallError::NotAFolder(_)), "{error:?}");
    untouched();
}

#[test]
fn a_state_folder_that_is_a_link_or_file_is_refused() {
    let test = Test::new();
    let one = test.release("1.0");
    let outside = test.dir.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o711)).unwrap();
    fs::create_dir_all(test.root().join("state")).unwrap();

    for link in [true, false] {
        if link {
            symlink(&outside, test.state()).unwrap();
        } else {
            fs::write(test.state(), b"a file").unwrap();
        }
        let error = test.try_install(&one).unwrap_err();
        assert!(
            matches!(&error, InstallError::NotAFolder(path) if *path == test.state()),
            "{error:?}"
        );
        assert!(!exists(&test.app().join("current")));
        assert_eq!(mode(&outside), 0o711);
        fs::remove_file(test.state()).unwrap();
    }

    // The folder of all states, and the app's own, may not be links either.
    for path in [test.root().join("state"), test.app()] {
        let _ = fs::remove_dir_all(&path);
        symlink(&outside, &path).unwrap();
        let error = test.try_install(&one).unwrap_err();
        assert!(
            matches!(&error, InstallError::NotAFolder(found) if *found == path),
            "{error:?}"
        );
        assert_eq!(names(&outside), Vec::<String>::new());
        assert_eq!(mode(&outside), 0o711);
        fs::remove_file(&path).unwrap();
    }
}

#[test]
fn update_switches_current_and_keeps_one_old() {
    let test = Test::new();
    let [one, two, three] = ["1.0", "2.0", "3.0"].map(|v| test.release(v));
    test.install(&one);
    fs::write(test.state().join("save"), b"mine").unwrap();
    test.install(&two);
    test.runs(&two);
    test.has_only(&[&one, &two]);
    assert_complete(&test.app().join(&one.name), &one);
    test.install(&three);
    test.runs(&three);
    test.has_only(&[&two, &three]);
    assert_complete(&test.app().join(&two.name), &two);
    assert_eq!(fs::read(test.state().join("save")).unwrap(), b"mine");
}

#[test]
fn same_build_again_is_fine() {
    let test = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| test.release(v));
    test.install(&one);
    test.install(&one);
    test.runs(&one);
    test.has_only(&[&one]);
    test.install(&two);
    for _ in 0..2 {
        test.install(&two);
        test.runs(&two);
        test.has_only(&[&one, &two]);
    }
}

#[test]
fn a_damaged_release_is_repaired() {
    let test = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| test.release(v));
    test.install(&one);
    test.install(&two);
    let damaged = test.app().join(&two.name);
    let current = test.app().join("current");
    for damage in ["a file is gone", "the folder is a file"] {
        if damage == "a file is gone" {
            fs::remove_file(damaged.join("bin/testapp")).unwrap();
            fs::write(damaged.join("share/level"), b"spoilt").unwrap();
        } else {
            fs::remove_dir_all(&damaged).unwrap();
            fs::write(&damaged, b"spoilt").unwrap();
        }
        test.install_with(&two.bundle, PLENTY, &mut |step| {
            // At no step does `current` lead nowhere.
            assert!(current.exists(), "{damage}: after {step:?}");
            Ok(())
        })
        .unwrap();
        test.runs(&two);
        test.has_only(&[&one, &two]);
    }
}

#[test]
fn a_downgrade_works() {
    let test = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| test.release(v));
    test.install(&one);
    test.install(&two);
    test.install(&one);
    test.runs(&one);
    test.has_only(&[&one, &two]);
    assert_complete(&test.app().join(&two.name), &two);
    test.install(&two);
    test.runs(&two);
    test.has_only(&[&one, &two]);
}

#[test]
fn failed_update_keeps_the_old_one() {
    let test = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| test.release(v));
    test.install(&one);
    test.install(&two);

    // One is refused before anything is written, one only when unpacked, and
    // one for having the installer's file.
    let not_gzip = Builder::new().version("3.0").payload(b"not gzip");
    let no_exec = Builder::new().version("3.0").file("bin/other", b"x");
    let with_manifest = builder("3.0", b"x").file("app.json", b"{}");
    for (builder, check) in [
        (
            not_gzip,
            (|e| matches!(e, InstallError::Unpack(UnpackError::Archive(_))))
                as fn(&InstallError) -> bool,
        ),
        (no_exec, |e| {
            matches!(e, InstallError::Unpack(UnpackError::MissingExec))
        }),
        (with_manifest, |e| {
            matches!(e, InstallError::PayloadHasManifest)
        }),
    ] {
        let bundle = test.open(&builder);
        let error = test
            .install_with(&bundle, PLENTY, &mut |_| Ok(()))
            .unwrap_err();
        assert!(check(&error), "{error:?}");
        test.runs(&two);
        test.has_only(&[&one, &two]);
    }
}

#[test]
fn leftover_tmp_is_cleaned() {
    let test = Test::new();
    let one = test.release("1.0");
    for leftover in [".tmp-testapp", ".tmp-another"] {
        fs::create_dir_all(test.root().join(leftover).join("bin")).unwrap();
        fs::write(test.root().join(leftover).join("bin/testapp"), b"half").unwrap();
    }
    // A release without `current`, and a link that was never renamed.
    fs::create_dir_all(test.app().join("0.9-00000000/bin")).unwrap();
    symlink("0.9-00000000", test.app().join(".new_link")).unwrap();
    test.install(&one);
    test.runs(&one);
    test.has_only(&[&one]);
}

#[test]
fn second_installer_waits_or_fails_cleanly() {
    let test = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| test.release(v));
    test.install(&one);

    // It fails at once, at every step of the first.
    let mut steps = 0;
    test.install_with(&two.bundle, PLENTY, &mut |step| {
        steps += 1;
        let error = test.try_install(&one).unwrap_err();
        assert!(matches!(error, InstallError::Busy), "{step:?}: {error:?}");
        let error = test.remove(true).unwrap_err();
        assert!(matches!(error, InstallError::Busy), "{step:?}: {error:?}");
        Ok(())
    })
    .unwrap();
    assert!(steps > 5);
    test.runs(&two);
    remove(&test.root(), ID, false, &mut |step| {
        let error = test.try_install(&one).unwrap_err();
        assert!(matches!(error, InstallError::Busy), "{step:?}: {error:?}");
        Ok(())
    })
    .unwrap();
    test.install(&one);
}

#[test]
fn a_dead_installers_lock_is_released() {
    let test = Test::new();
    let one = test.release("1.0");
    test.install(&one);
    let lock = test.root().join(".lock");
    // Another process takes the lock and holds it until it is killed.
    let mut holder = Command::new("flock")
        .args(["--exclusive", "--no-fork"])
        .arg(&lock)
        .args(["sleep", "60"])
        .spawn()
        .unwrap();
    let end = Instant::now() + LIMIT;
    while Lock::take(&lock).unwrap().is_some() {
        assert!(Instant::now() < end, "the lock was never taken");
        sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    let error = test.try_install(&one).unwrap_err();
    assert!(matches!(error, InstallError::Busy), "{error:?}");
    assert!(started.elapsed() < LIMIT);
    holder.kill().unwrap();
    holder.wait().unwrap();
    test.install(&one);
}

#[test]
fn low_space_is_refused() {
    let test = Test::new();
    let one = test.release("1.0");
    // Two folders and two small files: a block each, and a block for the
    // contents of each file.
    let needed = 6 * 4096 + RESERVE;
    assert_eq!(RESERVE, 96 << 20);
    let error = test
        .install_with(&one.bundle, needed - 1, &mut |_| Ok(()))
        .unwrap_err();
    assert!(
        matches!(error, InstallError::NoSpace { needed: n, free } if n == needed && free == needed - 1),
        "{error:?}"
    );
    assert_eq!(names(&test.root()), [".lock"]);
    test.install_with(&one.bundle, needed, &mut |_| Ok(()))
        .unwrap();

    // 4096 bytes are one block and 4097 are two.
    for (version, len, blocks) in [("2.0", 4096, 6), ("3.0", 4097, 7)] {
        let bundle = test.open(&builder(version, &vec![0; len]));
        let needed = blocks * 4096 + RESERVE;
        let error = test
            .install_with(&bundle, needed - 1, &mut |_| Ok(()))
            .unwrap_err();
        assert!(matches!(error, InstallError::NoSpace { .. }), "{error:?}");
        test.install_with(&bundle, needed, &mut |_| Ok(())).unwrap();
    }

    let unknown = |_: &Path| Err(io::Error::other("no answer"));
    let target = Target {
        root: &test.root(),
        user: test.user,
        free_space: &unknown,
    };
    let error = install(&one.bundle, &target, &mut |_| Ok(())).unwrap_err();
    assert!(matches!(error, InstallError::FreeSpace(_)), "{error:?}");
}

#[test]
fn free_space_of_a_real_disk() {
    let test = Test::new();
    let free = free_space(&test.dir).unwrap();
    let out = Command::new("timeout")
        .args(["10", "df", "-B1", "--output=size"])
        .arg(&test.dir)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let size: u64 = text.lines().nth(1).unwrap().trim().parse().unwrap();
    assert!(free > 0 && free <= size, "{free} of {size}");
    assert!(free_space(&test.dir.join("nothing")).is_err());
}

#[test]
fn remove_keeps_state() {
    let test = Test::new();
    let one = test.release("1.0");
    test.install(&one);
    fs::write(test.state().join("save"), b"mine").unwrap();
    test.remove(false).unwrap();
    assert!(!exists(&test.app()));
    assert_eq!(fs::read(test.state().join("save")).unwrap(), b"mine");
    // An install finds it again.
    test.install(&one);
    assert_eq!(fs::read(test.state().join("save")).unwrap(), b"mine");
}

#[test]
fn remove_with_state() {
    let test = Test::new();
    let one = test.release("1.0");
    test.install(&one);
    let outside = test.dir.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), b"kept").unwrap();
    fs::create_dir(test.state().join("folder")).unwrap();
    symlink(&outside, test.state().join("folder/link")).unwrap();
    symlink(&outside, test.state().join("link")).unwrap();
    test.remove(true).unwrap();
    assert!(!exists(&test.app()));
    assert!(!exists(&test.state()));
    assert_eq!(fs::read(outside.join("kept")).unwrap(), b"kept");

    // State alone, kept by an earlier removal, can still be removed.
    test.install(&one);
    test.remove(false).unwrap();
    test.remove(true).unwrap();
    assert!(!exists(&test.state()));
}

#[test]
fn removing_what_is_not_installed_is_an_error() {
    let test = Test::new();
    let gone = |with_state| {
        let error = test.remove(with_state).unwrap_err();
        assert!(matches!(error, InstallError::NotInstalled), "{error:?}");
    };
    gone(true);
    assert!(!exists(&test.root()), "a removal made the root");
    let one = test.release("1.0");
    test.install(&one);
    test.remove(false).unwrap();
    gone(false);
    test.remove(true).unwrap();
    gone(true);
}

#[test]
fn remove_refuses_a_bad_id() {
    let test = Test::new();
    let one = test.release("1.0");
    test.install(&one);
    let long = "a".repeat(33);
    for id in [
        "",
        "state",
        "y2player",
        "..",
        ".",
        ".lock",
        "-a",
        "A",
        "a/b",
        "../apps",
        "testapp/",
        "state/testapp",
        "/tmp",
        "a\0",
        &long,
    ] {
        let error = remove(&test.root(), id, true, &mut |_| Ok(())).unwrap_err();
        assert!(matches!(error, InstallError::BadId), "{id:?}: {error:?}");
    }
    test.runs(&one);
    assert!(exists(&test.state()));
    // The ids that a manifest may have are not refused.
    for id in ["a", "0", "a-", &long[1..]] {
        let bundle = test.open(&Builder::new().id(id).file("bin/testapp", b"run"));
        assert_eq!(bundle.manifest().id, id);
        let error = remove(&test.root(), id, true, &mut |_| Ok(())).unwrap_err();
        assert!(matches!(error, InstallError::NotInstalled), "{error:?}");
    }
}

#[test]
fn a_failed_cleanup_does_not_fail_the_install() {
    let test = Test::new();
    let [one, two, three] = ["1.0", "2.0", "3.0"].map(|v| test.release(v));
    test.install(&one);
    test.install(&two);
    let stuck = test.app().join(&one.name).join("bin");
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
    let installed = test.try_install(&three).expect("should install");
    assert!(installed.cleanup_failed.is_some());
    test.runs(&three);
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o755)).unwrap();
    test.install(&three);
    test.has_only(&[&two, &three]);
}

/// The steps that `work` reports when nothing stops it.
fn steps_of(work: impl FnOnce(&mut dyn FnMut(Step) -> io::Result<()>)) -> Vec<Step> {
    let mut steps = Vec::new();
    work(&mut |step| {
        steps.push(step);
        Ok(())
    });
    steps
}

/// A hook that stops at the step with number `at`.
fn stop_at(at: usize) -> impl FnMut(Step) -> io::Result<()> {
    let mut n = 0;
    move |_| {
        n += 1;
        if n > at {
            Err(io::Error::other("stopped"))
        } else {
            Ok(())
        }
    }
}

#[test]
fn stop_after_each_step_leaves_a_working_app() {
    let source = Test::new();
    let [one, two, three] = ["1.0", "2.0", "3.0"].map(|v| source.release(v));
    // What is installed first, what is then installed, and what is kept.
    for (name, before, next, kept) in [
        ("fresh", vec![], &one, vec![&one]),
        ("update", vec![&one, &two], &three, vec![&two, &three]),
        ("same again", vec![&one, &two], &two, vec![&one, &two]),
        ("downgrade", vec![&one, &two], &one, vec![&one, &two]),
    ] {
        let prepare = || {
            let test = Test::new();
            for release in &before {
                test.install(release);
                fs::write(test.state().join("save"), b"mine").unwrap();
            }
            test
        };
        let test = prepare();
        let steps = steps_of(|hook| {
            test.install_with(&next.bundle, PLENTY, hook).unwrap();
        });
        for step in [Step::Unpacked, Step::ReleaseInPlace, Step::Switched] {
            assert!(steps.contains(&step), "{name}: {steps:?}");
        }

        for (at, step) in steps.iter().enumerate() {
            let what = format!("{name}, stopped after {step:?} ({at})");
            let test = prepare();
            let error = test
                .install_with(&next.bundle, PLENTY, &mut stop_at(at))
                .expect_err(&what);
            assert!(
                matches!(error, InstallError::Stopped(found) if found == *step),
                "{what}: {error:?}"
            );

            // The old or the new release, whole; or, before the first, none.
            match fs::read_link(test.app().join("current")) {
                Err(_) => assert!(before.is_empty(), "{what}: no app"),
                Ok(found) => {
                    let release = before
                        .last()
                        .into_iter()
                        .copied()
                        .chain([next])
                        .find(|r| found == Path::new(&r.name))
                        .unwrap_or_else(|| panic!("{what}: current is {found:?}"));
                    assert_complete(&test.app().join("current"), release);
                }
            }

            test.install(next);
            test.runs(next);
            test.has_only(&kept);
            for release in &kept {
                assert_complete(&test.app().join(&release.name), release);
            }
            if !before.is_empty() {
                assert_eq!(fs::read(test.state().join("save")).unwrap(), b"mine");
            }
        }
    }
}

#[test]
fn stop_after_each_step_of_remove() {
    let source = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| source.release(v));
    for with_state in [false, true] {
        let prepare = || {
            let test = Test::new();
            test.install(&one);
            test.install(&two);
            fs::write(test.state().join("save"), b"mine").unwrap();
            test
        };
        let test = prepare();
        let steps = steps_of(|hook| remove(&test.root(), ID, with_state, hook).unwrap());
        assert!(steps.contains(&Step::Unlisted), "{steps:?}");

        for (at, step) in steps.iter().enumerate() {
            let what = format!("state {with_state}, stopped after {step:?} ({at})");
            let test = prepare();
            let error = remove(&test.root(), ID, with_state, &mut stop_at(at)).expect_err(&what);
            assert!(
                matches!(error, InstallError::Stopped(found) if found == *step),
                "{what}: {error:?}"
            );
            // It is off the list before any of its files go.
            let unlisted = steps.iter().position(|s| *s == Step::Unlisted).unwrap();
            assert_eq!(exists(&test.app().join("current")), at < unlisted, "{what}");
            if at < unlisted {
                test.runs(&two);
            }

            match test.remove(with_state) {
                Ok(()) => {}
                // Stopped after the last thing there was to do.
                Err(InstallError::NotInstalled) => {}
                Err(e) => panic!("{what}: {e:?}"),
            }
            assert!(!exists(&test.app()), "{what}");
            assert_eq!(exists(&test.state()), !with_state, "{what}");
            assert_eq!(names(&test.root()), [".lock", "state"], "{what}");
        }
    }
}

#[test]
fn an_install_after_a_stopped_removal_starts_afresh() {
    let test = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| test.release(v));
    test.install(&one);
    test.install(&two);
    remove(&test.root(), ID, false, &mut |step| match step {
        Step::Unlisted => Err(io::Error::other("stopped")),
        _ => Ok(()),
    })
    .unwrap_err();
    test.install(&two);
    test.runs(&two);
    test.has_only(&[&two]);
}

/// The steps cannot show a moment inside one, so another thread keeps looking
/// while the app is updated and installed again. Each look is a single system
/// call on a single name, so a look between two steps of the kernel's own
/// cannot fail by chance.
#[test]
fn current_and_its_release_are_there_at_every_moment() {
    let test = Test::new();
    let [one, two] = ["1.0", "2.0"].map(|v| test.release(v));
    test.install(&one);
    test.install(&two);
    let link = test.app().join("current");
    let releases = [&one, &two].map(|r| test.app().join(&r.name));
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let mut looks = 0u64;
            while !done.load(Ordering::Relaxed) {
                if fs::read_link(&link).is_err() {
                    return Err("current was gone");
                }
                if !releases.iter().all(|r| exists(r)) {
                    return Err("a release was gone");
                }
                looks += 1;
            }
            Ok(looks)
        });
        for release in [&one, &two].into_iter().cycle().take(40) {
            test.install(release);
            if watcher.is_finished() {
                break;
            }
        }
        done.store(true, Ordering::Relaxed);
        let looks = watcher.join().unwrap().unwrap();
        assert!(looks > 1000, "only {looks} looks");
    });
}

#[test]
fn errors_are_one_line() {
    let io = || io::Error::other("why");
    let errors = [
        InstallError::Busy,
        InstallError::NoSpace { needed: 2, free: 1 },
        InstallError::FreeSpace(io()),
        InstallError::PayloadHasManifest,
        InstallError::NotAFolder("/data/apps/state/x".into()),
        InstallError::State(io()),
        InstallError::BadId,
        InstallError::NotInstalled,
        InstallError::Io(io()),
        InstallError::Stopped(Step::Locked),
    ]
    .into_iter()
    .chain(
        [
            UnpackError::Exists,
            UnpackError::Io(io()),
            UnpackError::Openssl(io()),
            UnpackError::Archive(io()),
            UnpackError::Truncated,
            UnpackError::BadName,
            UnpackError::BadType(b'2'),
            UnpackError::BadRecord,
            UnpackError::Duplicate,
            UnpackError::NotAFolder,
            UnpackError::TooManyEntries,
            UnpackError::TooMuchData,
            UnpackError::MissingExec,
            UnpackError::NotExecutable,
            UnpackError::WrongHash,
        ]
        .map(InstallError::Unpack),
    );
    for error in errors {
        let line = error.to_string();
        assert!(
            !line.is_empty() && !line.contains('\n'),
            "{error:?}: {line}"
        );
    }
}
