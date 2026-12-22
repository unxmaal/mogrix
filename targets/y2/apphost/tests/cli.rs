#![cfg(feature = "testkit")]

use mogrix_apphost::bundle::BundleError;
use mogrix_apphost::manifest::ManifestError;
use mogrix_apphost::testkit::{Builder, TestKey};
use std::ffi::{OsStr, OsString};
use std::fs::{self, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const APP: &str = env!("CARGO_BIN_EXE_mogrix-app");
const ID: &str = "testapp";
const LIMIT: Duration = Duration::from_secs(20);
const INSIDE: &str = "CLI_ROOT_FOLDER";
const APP_USER: u32 = 990;

/// What one run of the command left.
struct Run {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

impl Run {
    fn code(&self) -> i32 {
        self.status.code().unwrap_or(-1)
    }

    /// Exit 1, nothing on standard output, and one line on standard error,
    /// which is returned.
    fn fails(&self, what: &str) -> &str {
        assert_eq!(
            self.code(),
            1,
            "{what}: stdout {:?}, stderr {:?}",
            self.stdout,
            self.stderr
        );
        assert!(self.stdout.is_empty(), "{what}: stdout {:?}", self.stdout);
        one_line(&self.stderr, what)
    }
}

/// The text of the one line in `stderr`, which starts with `mogrix-app: `.
fn one_line<'a>(stderr: &'a str, what: &str) -> &'a str {
    let line = stderr.strip_suffix('\n').unwrap_or(stderr);
    assert!(
        !line.is_empty() && !line.contains('\n') && line.starts_with("mogrix-app: "),
        "{what}: stderr {stderr:?}"
    );
    line
}

fn reader<R: Read + Send + 'static>(mut pipe: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

/// Waits for `child`, and kills it if it has not ended in time.
fn wait_within(child: &mut Child) -> ExitStatus {
    let end = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("mogrix-app ran for more than {LIMIT:?}");
        }
        sleep(Duration::from_millis(5));
    }
}

/// Runs the command with `args` in `dir`, with a time limit.
fn run_in<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Run {
    let mut child = Command::new(APP)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = reader(child.stdout.take().unwrap());
    let err = reader(child.stderr.take().unwrap());
    let status = wait_within(&mut child);
    Run {
        status,
        stdout: String::from_utf8_lossy(&out.join().unwrap()).into_owned(),
        stderr: String::from_utf8_lossy(&err.join().unwrap()).into_owned(),
    }
}

/// A folder for one test, removed when dropped, with its own key.
struct Test {
    dir: PathBuf,
    key: TestKey,
}

impl Test {
    fn new() -> Test {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Test::in_dir(std::env::temp_dir().join(format!("cli-{}-{n}", std::process::id())))
    }

    fn in_dir(dir: PathBuf) -> Test {
        fs::create_dir_all(&dir).unwrap();
        Test {
            key: TestKey::new().unwrap(),
            dir,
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

    fn key_file(&self) -> &Path {
        self.key.public()
    }

    /// Runs the command with `words`, after the options that name this test's
    /// root and key.
    fn run(&self, words: &[&str]) -> Run {
        self.run_with_key(self.key_file(), words)
    }

    fn run_with_key(&self, key: &Path, words: &[&str]) -> Run {
        let mut args: Vec<OsString> = vec![
            "--root".into(),
            self.root().into_os_string(),
            "--key".into(),
            key.as_os_str().to_owned(),
        ];
        args.extend(words.iter().map(|word| OsString::from(*word)));
        run_in(&self.dir, &args)
    }

    /// Signs `builder` with this test's key and writes it as `name`.
    fn write(&self, name: &str, builder: &Builder) -> PathBuf {
        let path = self.dir.join(name);
        builder.write(&self.key, &path).unwrap();
        path
    }

    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn testapp(version: &str) -> Builder {
    Builder::new().version(version).file("bin/testapp", b"run")
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Makes `count` apps by hand, enough to fill a pipe. Each is whole as far as
/// `list` looks: a manifest, a program and `current`.
fn fabricate_apps(root: &Path, count: usize) {
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "armv7hf"
    };
    let release = "1.0.0-00000000";
    for n in 0..count {
        let id = format!("app-{n:05}");
        let app = root.join(&id);
        let folder = app.join(release);
        fs::create_dir_all(folder.join("bin")).unwrap();
        let manifest = serde_json::json!({
            "schema": 1,
            "id": id,
            "name": format!("App {n}"),
            "version": "1.0.0",
            "build": "00000000",
            "abi": 1,
            "arch": arch,
            "exec": "bin/testapp",
            "payload_size": 0,
            "payload_sha256": "0".repeat(64),
        });
        fs::write(folder.join("app.json"), manifest.to_string()).unwrap();
        let program = folder.join("bin/testapp");
        fs::write(&program, b"run").unwrap();
        fs::set_permissions(&program, Permissions::from_mode(0o755)).unwrap();
        symlink(release, app.join("current")).unwrap();
    }
}

/// Runs `test` again as root of a new user namespace, or returns the folder if
/// this already is that run. As `tests/spawn_root.rs` does.
fn as_root(test: &str) -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os(INSIDE) {
        return Some(folder.into());
    }
    let folder = std::env::temp_dir().join(format!("cli-root-{}-{test}", std::process::id()));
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
fn install_list_remove() {
    let test = Test::new();
    let file = test.write("one.run", &testapp("1.0.0"));

    let installed = test.run(&["install", s(&file)]);
    assert_eq!(installed.code(), 0, "{}", installed.stderr);
    assert_eq!(installed.stdout, "Installed Test App 1.0.0\n");
    assert!(installed.stderr.is_empty(), "{:?}", installed.stderr);

    let listed = test.run(&["list"]);
    assert_eq!(listed.code(), 0, "{}", listed.stderr);
    assert_eq!(listed.stdout, "testapp\t1.0.0\tTest App\n");
    assert!(listed.stderr.is_empty(), "{:?}", listed.stderr);

    let removed = test.run(&["remove", ID]);
    assert_eq!(removed.code(), 0, "{}", removed.stderr);
    assert_eq!(removed.stdout, "Removed testapp\n");
    assert!(!test.app().exists());

    let listed = test.run(&["list"]);
    assert_eq!(listed.code(), 0, "{}", listed.stderr);
    assert_eq!(listed.stdout, "");
}

#[test]
fn bad_file_exits_1_with_one_clear_line() {
    let test = Test::new();
    let good = test.write("good.run", &testapp("1.0.0"));
    let installed = test.run(&["install", s(&good)]);
    assert_eq!(installed.code(), 0, "{}", installed.stderr);

    let mut changed = fs::read(&good).unwrap();
    *changed.last_mut().unwrap() ^= 1;
    let other = TestKey::new().unwrap();
    let signed_by_other = test.dir.join("signed-by-other.run");
    testapp("2.0.0").write(&other, &signed_by_other).unwrap();
    let folder = test.dir.join("folder.run");
    fs::create_dir(&folder).unwrap();

    let key = test.key_file().to_path_buf();
    let cases: [(&str, PathBuf, PathBuf); 8] = [
        ("a missing file", test.dir.join("missing.run"), key.clone()),
        ("an empty file", test.put("empty.run", b""), key.clone()),
        (
            "a text file",
            test.put("text.run", b"hello, not an app\n"),
            key.clone(),
        ),
        (
            "a long text file",
            test.put("long.run", &[b'x'; 20_000]),
            key.clone(),
        ),
        (
            "a changed payload",
            test.put("changed.run", &changed),
            key.clone(),
        ),
        (
            "a file signed with another key",
            signed_by_other,
            key.clone(),
        ),
        (
            "a missing key file",
            good.clone(),
            test.dir.join("no-such-key.pub"),
        ),
        ("a folder instead of a file", folder, key.clone()),
    ];
    for (label, file, key) in &cases {
        let run = test.run_with_key(key, &["install", s(file)]);
        let line = run.fails(label);
        assert!(line.len() > "mogrix-app: ".len(), "{label}: {line:?}");

        let listed = test.run(&["list"]);
        assert_eq!(listed.code(), 0, "after {label}: {}", listed.stderr);
        assert_eq!(listed.stdout, "testapp\t1.0.0\tTest App\n", "after {label}");
        assert_eq!(
            fs::read(test.app().join("current/bin/testapp")).unwrap(),
            b"run",
            "after {label}"
        );
    }
}

#[test]
fn no_arguments_prints_help_and_exits_2() {
    let test = Test::new();
    let run = run_in::<&str>(&test.dir, &[]);
    assert_eq!(run.code(), 2, "{}", run.stderr);
    assert_eq!(run.stdout, "");
    assert!(run.stderr.starts_with("Usage:"), "{:?}", run.stderr);
}

#[test]
fn help_exits_0_on_stdout() {
    let test = Test::new();
    for flag in ["-h", "--help"] {
        let run = run_in(&test.dir, &[flag]);
        assert_eq!(run.code(), 0, "{flag}: {}", run.stderr);
        assert!(run.stdout.starts_with("Usage:"), "{flag}: {:?}", run.stdout);
        assert_eq!(run.stderr, "", "{flag}");
    }
}

#[test]
fn options_in_every_position() {
    let test = Test::new();
    let file = test.write("one.run", &testapp("1.0.0"));
    let root = test.root();
    let (r, k, f) = (s(&root), s(test.key_file()), s(&file));

    let forms: [&[&str]; 4] = [
        &["--root", r, "--key", k, "install", f],
        &["install", f, "--root", r, "--key", k],
        &["install", "--root", r, f, "--key", k],
        &["--key", k, "install", f, "--root", r],
    ];
    for form in forms {
        let run = run_in(&test.dir, form);
        assert_eq!(run.code(), 0, "{form:?}: {}", run.stderr);
        assert_eq!(run.stdout, "Installed Test App 1.0.0\n", "{form:?}");
    }

    let listings: [&[&str]; 2] = [
        &["--root", r, "--key", k, "list"],
        &["list", "--key", k, "--root", r],
    ];
    for form in listings {
        let run = run_in(&test.dir, form);
        assert_eq!(run.code(), 0, "{form:?}: {}", run.stderr);
        assert_eq!(run.stdout, "testapp\t1.0.0\tTest App\n", "{form:?}");
    }

    // `--` ends the options, so a file may start with a dash.
    test.write("-x.run", &testapp("1.0.0"));
    let run = run_in(
        &test.dir,
        &["--root", r, "--key", k, "install", "--", "-x.run"],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(run.stdout, "Installed Test App 1.0.0\n");
}

#[test]
fn update_through_the_command() {
    let test = Test::new();
    let one = test.write("one.run", &testapp("1.0.0"));
    let two = test.write("two.run", &testapp("2.0.0"));
    let first = test.run(&["install", s(&one)]);
    assert_eq!(first.code(), 0, "{}", first.stderr);

    let update = test.run(&["install", s(&two)]);
    assert_eq!(update.code(), 0, "{}", update.stderr);
    assert_eq!(update.stdout, "Installed Test App 2.0.0\n");

    let listed = test.run(&["list"]);
    assert_eq!(listed.stdout, "testapp\t2.0.0\tTest App\n");
    let current = fs::read_link(test.app().join("current")).unwrap();
    assert!(
        current.to_str().unwrap().starts_with("2.0.0-"),
        "current {current:?}"
    );
    // The release it replaced is kept, as the previous one.
    let kept: Vec<String> = fs::read_dir(test.app())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(
        kept.iter().any(|name| name.starts_with("1.0.0-")),
        "{kept:?}"
    );
}

#[test]
fn remove_with_and_without_state() {
    let test = Test::new();
    let file = test.write("one.run", &testapp("1.0.0"));
    let install = |test: &Test| {
        let run = test.run(&["install", s(&file)]);
        assert_eq!(run.code(), 0, "{}", run.stderr);
    };

    install(&test);
    assert!(test.state().is_dir());
    let removed = test.run(&["remove", ID]);
    assert_eq!(removed.code(), 0, "{}", removed.stderr);
    assert_eq!(removed.stdout, "Removed testapp\n");
    assert!(!test.app().exists());
    assert!(test.state().is_dir(), "the state is kept");

    install(&test);
    let removed = test.run(&["remove", ID, "--with-state"]);
    assert_eq!(removed.code(), 0, "{}", removed.stderr);
    assert!(!test.state().exists(), "the state is removed");

    install(&test);
    let removed = test.run(&["--with-state", "remove", ID]);
    assert_eq!(removed.code(), 0, "{}", removed.stderr);
    assert!(!test.state().exists(), "the state is removed, option first");
}

#[test]
fn removing_what_is_not_installed_is_an_error() {
    let test = Test::new();
    let run = test.run(&["remove", ID]);
    assert_eq!(
        run.fails("nothing installed"),
        "mogrix-app: the app is not installed"
    );

    let file = test.write("one.run", &testapp("1.0.0"));
    let installed = test.run(&["install", s(&file)]);
    assert_eq!(installed.code(), 0, "{}", installed.stderr);
    let removed = test.run(&["remove", ID]);
    assert_eq!(removed.code(), 0, "{}", removed.stderr);
    let again = test.run(&["remove", ID]);
    assert_eq!(
        again.fails("removed twice"),
        "mogrix-app: the app is not installed"
    );
}

#[test]
fn an_id_like_dotdot_is_refused() {
    let test = Test::new();
    let file = test.write("one.run", &testapp("1.0.0"));
    let installed = test.run(&["install", s(&file)]);
    assert_eq!(installed.code(), 0, "{}", installed.stderr);

    // `root/../x` is a folder outside the apps, which must be left alone.
    let outside = test.dir.join("data/x");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep"), b"keep").unwrap();

    let run = test.run(&["remove", "../x"]);
    assert_eq!(
        run.fails("remove ../x"),
        "mogrix-app: that is not an app id"
    );
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");

    let bad = test.write("bad.run", &testapp("1.0.0").id("../x"));
    let run = test.run(&["install", s(&bad)]);
    assert_eq!(
        run.fails("install id ../x"),
        "mogrix-app: the app's id is not valid"
    );
    let names: Vec<String> = fs::read_dir(&outside)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["keep"]);
}

#[test]
fn another_architecture_is_refused() {
    let test = Test::new();
    let other = if cfg!(target_arch = "x86_64") {
        "armv7hf"
    } else {
        "x86_64"
    };
    let file = test.write("other.run", &testapp("1.0.0").arch(other));
    let run = test.run(&["install", s(&file)]);
    assert_eq!(
        run.fails("another architecture"),
        "mogrix-app: this app is for another kind of device"
    );
    assert!(!test.root().exists(), "nothing was installed");
}

#[test]
fn list_is_in_catalog_order() {
    let test = Test::new();
    let beta = test.write("beta.run", &testapp("1.0.0").id("bbb").name("beta"));
    let alpha = test.write("alpha.run", &testapp("1.0.0").id("aaa").name("Alpha"));
    for file in [&beta, &alpha] {
        let installed = test.run(&["install", s(file)]);
        assert_eq!(installed.code(), 0, "{}", installed.stderr);
    }
    let listed = test.run(&["list"]);
    assert_eq!(listed.code(), 0, "{}", listed.stderr);
    assert_eq!(listed.stdout, "aaa\t1.0.0\tAlpha\nbbb\t1.0.0\tbeta\n");
}

#[test]
fn list_into_a_closed_pipe_exits_0() {
    let test = Test::new();
    // Enough output to fill a pipe, so that writing to a closed one must happen.
    fabricate_apps(&test.root(), 5000);
    let root = test.root();
    let mut child = Command::new(APP)
        .args(["--root", s(&root), "--key", s(test.key_file()), "list"])
        .current_dir(&test.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Nobody reads the output, as after `| head -1`.
    drop(child.stdout.take());
    let err = reader(child.stderr.take().unwrap());
    let status = wait_within(&mut child);
    let stderr = String::from_utf8_lossy(&err.join().unwrap()).into_owned();
    assert_eq!(status.code(), Some(0), "stderr {stderr:?}");
    assert_eq!(stderr, "", "a closed pipe is a normal end");
}

#[test]
fn a_failed_cleanup_is_only_a_warning() {
    let test = Test::new();
    for version in ["1.0.0", "2.0.0"] {
        let file = test.write("app.run", &testapp(version));
        assert_eq!(test.run(&["install", s(&file)]).code(), 0);
    }
    let oldest = fs::read_dir(test.app())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.file_name().unwrap().as_encoded_bytes()[0] == b'1')
        .unwrap();
    let stuck = oldest.join("bin");
    fs::set_permissions(&stuck, Permissions::from_mode(0o500)).unwrap();
    let file = test.write("app.run", &testapp("3.0.0"));
    let run = test.run(&["install", s(&file)]);
    fs::set_permissions(&stuck, Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(run.stdout, "Installed Test App 3.0.0\n");
    let line = one_line(&run.stderr, "a failed cleanup");
    assert!(line.starts_with("mogrix-app: warning: "), "{line}");
}

#[test]
fn a_file_name_need_not_be_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let test = Test::new();
    let file = test.write("app.run", &testapp("1.0.0"));
    let odd = test.dir.join(OsStr::from_bytes(b"od\xffd.run"));
    fs::rename(&file, &odd).unwrap();
    let (root, key) = (test.root(), test.key_file());
    let words = ["install", "--root", s(&root), "--key", s(key)].map(OsString::from);
    let run = run_in(&test.dir, &[&words[..], &[odd.into()]].concat());
    assert_eq!(run.code(), 0, "{}", run.stderr);

    let bad = OsStr::from_bytes(b"bad\xff\n").to_owned();
    for (words, code) in [(vec!["remove".into(), bad.clone()], 1), (vec![bad], 2)] {
        let run = run_in(&test.dir, &words);
        assert_eq!(run.code(), code, "{words:?}: {}", run.stderr);
        one_line(&run.stderr, "a name that is not UTF-8");
    }
}

#[test]
fn usage_errors_exit_2_with_one_line() {
    let test = Test::new();
    let root = test.root();
    let r = s(&root);
    let cases: [&[&str]; 12] = [
        &["--root"],
        &["--key"],
        &["frob"],
        &["--frob", "list"],
        &["list", "extra"],
        &["install", "a.run", "b.run"],
        &["remove", "a", "b"],
        &["install"],
        &["remove"],
        &["--root", r, "--root", r, "list"],
        &["install", "-x.run"],
        &["list", "--with-state"],
    ];
    for case in cases {
        let run = run_in(&test.dir, case);
        assert_eq!(
            run.code(),
            2,
            "{case:?}: stdout {:?}, stderr {:?}",
            run.stdout,
            run.stderr
        );
        assert_eq!(run.stdout, "", "{case:?}");
        one_line(&run.stderr, &format!("{case:?}"));
    }
}

#[test]
fn errors_are_one_line() {
    let io = || io::Error::other("why");
    let bundle = [
        BundleError::Io(io()),
        BundleError::Key(io()),
        BundleError::NotRegular,
        BundleError::TooShort,
        BundleError::BadSignature,
        BundleError::WrongSize {
            expected: 2,
            actual: 1,
        },
        BundleError::WrongHash,
        BundleError::Openssl(io()),
    ];
    let manifest = [
        ManifestError::TooLarge,
        ManifestError::NotJson,
        ManifestError::NotObject,
        ManifestError::UnknownField("a\nb\u{7}".into()),
        ManifestError::MissingField("id"),
        ManifestError::WrongType("id"),
        ManifestError::WrongSchema(2),
        ManifestError::BadId,
        ManifestError::ReservedId,
        ManifestError::BadName,
        ManifestError::BadVersion,
        ManifestError::BadExec,
        ManifestError::WrongArch,
        ManifestError::WrongAbi(2),
        ManifestError::BuildMismatch,
        ManifestError::BadSha256,
    ];
    let errors = bundle
        .into_iter()
        .chain(manifest.clone().into_iter().map(BundleError::Manifest));
    for error in errors {
        let line = error.to_string();
        assert!(
            !line.is_empty() && !line.chars().any(char::is_control),
            "{error:?}: {line:?}"
        );
    }
    for error in manifest {
        let line = error.to_string();
        assert!(
            !line.is_empty() && !line.chars().any(char::is_control),
            "{error:?}: {line:?}"
        );
    }
}

#[test]
fn install_as_root_gives_state_to_user_990() {
    let Some(folder) = as_root("install_as_root_gives_state_to_user_990") else {
        return;
    };
    let test = Test::in_dir(folder.join("test"));
    let file = test.write("one.run", &testapp("1.0.0"));
    let run = test.run(&["install", s(&file)]);
    assert_eq!(run.code(), 0, "{}", run.stderr);

    let owner = |path: &Path| {
        let found = fs::symlink_metadata(path).unwrap();
        (found.uid(), found.gid())
    };
    assert_eq!(owner(&test.state()), (APP_USER, APP_USER));
    let mode = fs::symlink_metadata(test.state())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o700);
    assert_eq!(owner(&test.app()), (0, 0));
}
