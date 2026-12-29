#![cfg(feature = "testkit")]

use mogrix_apphost::bundle::Bundle;
use mogrix_apphost::catalog::{installed, Installed};
use mogrix_apphost::install::{install, remove, InstallError, Step, Target};
use mogrix_apphost::spawn::User;
use mogrix_apphost::testkit::{Builder, TestKey};
use mogrix_apphost::users::AppUsers;
use std::ffi::CString;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const PLENTY: u64 = 1 << 40;
const LIMIT: Duration = Duration::from_secs(10);
/// The app that each damage is done to. Its neighbour `good` must stay listed.
const BAD: &str = "bad";
const GOOD: &str = "good";

/// A folder for one test, removed when dropped.
struct Test {
    dir: PathBuf,
    key: TestKey,
    user: User,
}

impl Test {
    fn new() -> Test {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("catalog-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let owner = fs::metadata(&dir).unwrap();
        Test {
            user: User {
                uid: owner.uid(),
                gid: owner.gid(),
            },
            key: TestKey::new().unwrap(),
            dir,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.join("data/apps")
    }

    /// Installs version 1.0.0 of the app `id`, named `name`, with the real installer.
    fn install(&self, id: &str, name: &str) {
        let builder = Builder::new()
            .id(id)
            .name(name)
            .file("bin/testapp", b"run")
            .file("share/level", id.as_bytes());
        let bundle = self.open(&builder);
        let root = self.root();
        let free = |_: &Path| Ok(PLENTY);
        let target = Target {
            root: &root,
            users: AppUsers::only(self.user),
            free_space: &free,
        };
        install(&bundle, &target, &mut |_| Ok(())).expect("the app should install");
    }

    fn open(&self, builder: &Builder) -> Bundle {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = self.dir.join(format!("{n}.run"));
        builder.write(&self.key, &path).unwrap();
        Bundle::open(&path, self.key.public()).unwrap()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Sets a folder back to 755, so that the test can clean up.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, Permissions::from_mode(0o755));
    }
}

/// The ids that are listed, in order.
fn listed(root: &Path) -> Vec<String> {
    installed(root).into_iter().map(|a| a.manifest.id).collect()
}

/// Only the healthy app is listed, and it is listed whole.
fn assert_only_good(root: &Path, case: &str) {
    let found = installed(root);
    let ids: Vec<&str> = found.iter().map(|a| a.manifest.id.as_str()).collect();
    assert_eq!(ids, [GOOD], "{case}");
    check_whole(root, &found[0]);
}

/// The listed app has its release folder, not a link, and its program.
fn check_whole(root: &Path, app: &Installed) {
    let release = format!("{}-{}", app.manifest.version, app.manifest.build);
    let folder = root.join(&app.manifest.id).join(&release);
    assert_eq!(app.folder, folder);
    assert_eq!(app.program, folder.join("bin/testapp"));
    assert!(app.program.is_file(), "{}", app.program.display());
}

/// The `app.json` of the release that `current` names, in the app folder `app`.
fn manifest_path(app: &Path) -> PathBuf {
    app.join(release_name(app)).join("app.json")
}

/// The name of the release that `current` names.
fn release_name(app: &Path) -> String {
    fs::read_link(app.join("current"))
        .unwrap()
        .into_string()
        .unwrap()
}

/// Points `app/current` at `target`, a link as is.
fn repoint(app: &Path, target: &str) {
    fs::remove_file(app.join("current")).unwrap();
    symlink(target, app.join("current")).unwrap();
}

/// Changes the id in the `app.json` of the app folder `dir` from `from` to `to`.
fn rewrite_id(dir: &Path, from: &str, to: &str) {
    let path = manifest_path(dir);
    let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
    let text = text.replace(&format!("\"id\":\"{from}\""), &format!("\"id\":\"{to}\""));
    fs::write(path, text).unwrap();
}

/// Copies a folder tree, links included. Each link is kept as a link.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    fs::set_permissions(to, fs::metadata(from).unwrap().permissions()).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dst = to.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_symlink() {
            symlink(fs::read_link(entry.path()).unwrap(), &dst).unwrap();
        } else if kind.is_dir() {
            copy_tree(&entry.path(), &dst);
        } else {
            fs::copy(entry.path(), &dst).unwrap();
        }
    }
}

/// Makes a FIFO at `path`.
fn mkfifo(path: &Path) {
    let c = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c` ends in NUL and names a path that does not exist yet.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
}

/// Damage to the app `bad` in `root`. `scratch` is a folder outside the apps,
/// for what is moved away.
type Damage = fn(&Path, &Path);

/// A name for a `current` target, from the apps root and the release name.
type Retarget = fn(&Path, &str) -> String;
type Case = (&'static str, Retarget);

const DAMAGES: &[(&str, Damage)] = &[
    ("entry is a link", |root, scratch| {
        let out = scratch.join("outside");
        fs::create_dir_all(&out).unwrap();
        fs::rename(root.join(BAD), out.join(BAD)).unwrap();
        symlink(out.join(BAD), root.join(BAD)).unwrap();
    }),
    ("entry is a file", |root, _| {
        fs::remove_dir_all(root.join(BAD)).unwrap();
        fs::write(root.join(BAD), b"not a folder").unwrap();
    }),
    ("id is not valid", |root, _| {
        fs::rename(root.join(BAD), root.join("Bad_Id")).unwrap();
        rewrite_id(&root.join("Bad_Id"), BAD, "Bad_Id");
    }),
    ("id is reserved", |root, _| {
        fs::rename(root.join(BAD), root.join("y2player")).unwrap();
        rewrite_id(&root.join("y2player"), BAD, "y2player");
    }),
    ("folder name is not the id", |root, _| {
        fs::rename(root.join(BAD), root.join("other")).unwrap();
    }),
    ("app.json is a link", |root, scratch| {
        let app = root.join(BAD);
        let saved = scratch.join("saved.json");
        fs::rename(manifest_path(&app), &saved).unwrap();
        symlink(&saved, manifest_path(&app)).unwrap();
    }),
    ("app.json is too big", |root, _| {
        let path = manifest_path(&root.join(BAD));
        let mut bytes = fs::read(&path).unwrap();
        bytes.resize(8129, b'\n');
        fs::write(path, bytes).unwrap();
    }),
    ("app.json is not JSON", |root, _| {
        fs::write(manifest_path(&root.join(BAD)), b"not json").unwrap();
    }),
    ("app.json is missing", |root, _| {
        fs::remove_file(manifest_path(&root.join(BAD))).unwrap();
    }),
    ("release is a link", |root, scratch| {
        let app = root.join(BAD);
        let release = app.join(release_name(&app));
        let out = scratch.join("outside-release");
        fs::rename(&release, &out).unwrap();
        symlink(&out, &release).unwrap();
    }),
    ("release folder name is not version-build", |root, _| {
        let app = root.join(BAD);
        let release = release_name(&app);
        fs::rename(app.join(&release), app.join("0.0.1-deadbeef")).unwrap();
        repoint(&app, "0.0.1-deadbeef");
    }),
    ("current is not a link", |root, _| {
        let app = root.join(BAD);
        fs::remove_file(app.join("current")).unwrap();
        fs::create_dir(app.join("current")).unwrap();
    }),
    ("current names a missing release", |root, _| {
        let app = root.join(BAD);
        fs::remove_dir_all(app.join(release_name(&app))).unwrap();
    }),
    ("exec is missing", |root, _| {
        let app = root.join(BAD);
        let exec = app.join(release_name(&app)).join("bin/testapp");
        fs::remove_file(exec).unwrap();
    }),
    ("exec is not executable", |root, _| {
        let app = root.join(BAD);
        let exec = app.join(release_name(&app)).join("bin/testapp");
        fs::set_permissions(exec, Permissions::from_mode(0o644)).unwrap();
    }),
    ("exec is a link", |root, scratch| {
        let app = root.join(BAD);
        let exec = app.join(release_name(&app)).join("bin/testapp");
        let real = scratch.join("real-exec");
        fs::rename(&exec, &real).unwrap();
        symlink(&real, &exec).unwrap();
    }),
    ("exec is reached through a link", |root, scratch| {
        let app = root.join(BAD);
        let bin = app.join(release_name(&app)).join("bin");
        let out = scratch.join("outside-bin");
        fs::rename(&bin, &out).unwrap();
        symlink(&out, &bin).unwrap();
    }),
    ("exec is a folder", |root, _| {
        let app = root.join(BAD);
        let exec = app.join(release_name(&app)).join("bin/testapp");
        fs::remove_file(&exec).unwrap();
        fs::create_dir(&exec).unwrap();
    }),
];

#[test]
fn lists_by_name() {
    let t = Test::new();
    t.install("zeta", "Zeta");
    t.install("alpha", "alpha");
    t.install("beta-b", "Beta");
    t.install("beta", "beta");
    let root = t.root();

    let found = installed(&root);
    let ids: Vec<&str> = found.iter().map(|a| a.manifest.id.as_str()).collect();
    assert_eq!(ids, ["alpha", "beta", "beta-b", "zeta"]);
    for app in &found {
        check_whole(&root, app);
    }
    // The same answer every time.
    assert_eq!(installed(&root), found);
}

#[test]
fn apps_with_one_name_are_sorted_by_id() {
    let t = Test::new();
    // Enough that the disk's own order is not this one by chance.
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h"];
    for id in ids.iter().rev() {
        t.install(id, "Same");
    }
    assert_eq!(listed(&t.root()), ids);
}

#[test]
fn missing_folder_is_empty() {
    let t = Test::new();
    assert!(installed(&t.dir.join("nowhere")).is_empty());
    // A root that is a file is not a folder of apps either.
    fs::write(t.dir.join("file"), b"x").unwrap();
    assert!(installed(&t.dir.join("file")).is_empty());
}

#[test]
fn broken_app_is_skipped_and_others_shown() {
    for (case, damage) in DAMAGES {
        let t = Test::new();
        t.install(GOOD, "Good");
        t.install(BAD, "Bad");
        let root = t.root();
        assert_eq!(listed(&root), [BAD, GOOD], "before the damage is done");
        damage(&root, &t.dir);
        assert_only_good(&root, case);
    }
}

#[test]
fn current_pointing_outside_is_skipped() {
    // Each target is a real release folder, but `current` may not name it.
    let cases: &[Case] = &[
        ("absolute path", |root, rel| {
            root.join("elsewhere")
                .join(rel)
                .to_str()
                .unwrap()
                .to_string()
        }),
        ("path with a folder in it", |_, rel| {
            format!("../{BAD}/{rel}")
        }),
        ("dot-dot", |_, _| "..".to_string()),
        ("trailing slash", |_, rel| format!("{rel}/")),
        ("dot-prefixed name", |_, rel| format!(".{rel}")),
    ];
    for (case, target) in cases {
        let t = Test::new();
        t.install(GOOD, "Good");
        t.install(BAD, "Bad");
        let root = t.root();
        let app = root.join(BAD);
        let rel = release_name(&app);
        match *case {
            "absolute path" => {
                let elsewhere = root.join("elsewhere");
                fs::create_dir(&elsewhere).unwrap();
                fs::rename(app.join(&rel), elsewhere.join(&rel)).unwrap();
            }
            "dot-prefixed name" => {
                fs::rename(app.join(&rel), app.join(format!(".{rel}"))).unwrap();
            }
            _ => {}
        }
        repoint(&app, &target(&root, &rel));
        assert_only_good(&root, case);
    }
}

#[test]
fn state_and_dot_folders_are_ignored() {
    let t = Test::new();
    t.install(GOOD, "Good");
    let root = t.root();
    // An app-looking folder in each place that is not an app's own.
    copy_tree(&root.join(GOOD), &root.join(".hidden"));
    copy_tree(&root.join(GOOD), &root.join(".tmp-good"));
    copy_tree(&root.join(GOOD), &root.join("state/fresh"));
    rewrite_id(&root.join("state/fresh"), GOOD, "fresh");
    assert!(root.join("state").is_dir());
    assert_only_good(&root, "state and dot folders");
}

#[test]
fn fifo_app_json_does_not_hang() {
    let t = Test::new();
    t.install(GOOD, "Good");
    t.install(BAD, "Bad");
    let root = t.root();
    let json = manifest_path(&root.join(BAD));
    fs::remove_file(&json).unwrap();
    mkfifo(&json);

    let (tx, rx) = mpsc::channel();
    let apps = root.clone();
    thread::spawn(move || {
        let _ = tx.send(listed(&apps));
    });
    let got = rx
        .recv_timeout(LIMIT)
        .expect("installed() did not return: a FIFO for app.json must not block it");
    assert_eq!(got, [GOOD]);
}

#[test]
fn unreadable_folder_is_skipped() {
    let t = Test::new();
    t.install(GOOD, "Good");
    t.install(BAD, "Bad");
    let root = t.root();
    let app = root.join(BAD);
    fs::set_permissions(&app, Permissions::from_mode(0o000)).unwrap();
    // Set back before `t` is dropped, which removes the folders.
    let _restore = Restore(app.clone());
    assert!(
        fs::read_dir(&app).is_err(),
        "the folder must be unreadable here"
    );
    assert_eq!(listed(&root), [GOOD]);
}

#[test]
fn removal_stopped_after_unlisting_is_not_listed() {
    let t = Test::new();
    t.install(GOOD, "Good");
    t.install(BAD, "Bad");
    let root = t.root();
    let mut stop = |step: Step| {
        if step == Step::Unlisted {
            Err(io::Error::other("stopped"))
        } else {
            Ok(())
        }
    };
    let err = remove(&root, BAD, false, &mut stop).unwrap_err();
    assert!(
        matches!(err, InstallError::Stopped(Step::Unlisted)),
        "{err}"
    );
    // What the removal left behind is not an app any more.
    assert!(root.join(BAD).is_dir());
    assert_only_good(&root, "removal stopped after unlisting");
}
