//! Installing from `.run` files made by `testkit`, through the functions that
//! Reborn's main loop calls. Build `mogrix-testapp` first:
//! `cargo build -p mogrix-apphost --bins`.
//!
//! A gate holds the installer's thread at one step, so that no test depends on
//! how fast it is. The waits are real and have a deadline.
use super::tests::{starting, testapp, Folder, Player};
use super::{AppManager, Change};
use crate::app_installer::{Failure, Installer, Moment, Places, Watch};
use mogrix_apphost::bundle::BundleError;
use mogrix_apphost::fsys::Lock;
use mogrix_apphost::install::{InstallError, Step};
use mogrix_apphost::testkit::{Builder, TestKey};
use mogrix_apphost::unpack::UnpackError;
use reborn_core::{AppsRequest, Screen};
use reborn_observability::Observer;
use reborn_ui::{Fit, WaitingRow};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::{self, ErrorKind},
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::sleep,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(10);
const MS: Duration = Duration::from_millis(1);
/// Far less than `LIMIT`, which a call that waited for the gate would take.
const AT_ONCE: Duration = Duration::from_millis(500);

const NOT_SIGNED: &str = "This app isn't signed for this player";
const DAMAGED: &str = "The file is damaged. Copy it again.";
const NO_SPACE: &str = "Not enough space";
const RUNNING: &str = "Close the app first";
const OTHER: &str = "Couldn't install the app";

thread_local! {
    /// The start lock, while an installer's thread has it: `openssl` is started
    /// and programs are written.
    static HELD: RefCell<Option<MutexGuard<'static, ()>>> = const { RefCell::new(None) };
}

/// Where the installer's thread is held up.
#[derive(Default)]
struct Gate(Mutex<Way>, Condvar);

#[derive(Default)]
struct Way {
    closed_at: Option<Moment>,
    /// The thread stands at the gate.
    there: bool,
    /// The thread dies here, once.
    dies_at: Option<Moment>,
    /// How many jobs have started, and how many of them have ended.
    started: usize,
    ended: usize,
}

impl Gate {
    /// Also after a test has failed, for the clearing up.
    fn way(&self) -> MutexGuard<'_, Way> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn close(&self, at: Moment) {
        self.way().closed_at = Some(at);
    }

    fn open(&self) {
        self.way().closed_at = None;
        self.1.notify_all();
    }

    fn wait(&self, what: &str, done: impl Fn(&Way) -> bool) {
        let way = self.way();
        let (_way, late) = self
            .1
            .wait_timeout_while(way, LIMIT, |way| !done(way))
            .unwrap();
        assert!(!late.timed_out(), "timed out waiting for {what}");
    }

    fn wait_there(&self) {
        self.wait("the installer at the gate", |way| way.there);
    }

    fn ended(&self) -> usize {
        self.way().ended
    }

    fn jobs(&self) -> (usize, usize) {
        let way = self.way();
        (way.started, way.ended)
    }

    fn pass(&self, moment: Moment) {
        let mut way = self.way();
        if moment == Moment::Start {
            way.started += 1;
        }
        if moment == Moment::End {
            way.ended += 1;
        }
        if way.dies_at == Some(moment) {
            way.dies_at = None;
            drop(way);
            panic!("this test wants the installer's thread to die");
        }
        if way.closed_at == Some(moment) {
            way.there = true;
            self.1.notify_all();
            // Not for ever, should the test have failed.
            let wait = self
                .1
                .wait_timeout_while(way, 2 * LIMIT, |way| way.closed_at == Some(moment));
            way = wait.unwrap().0;
            way.there = false;
        }
        drop(way);
        self.1.notify_all();
    }

    fn watch(self: Arc<Gate>) -> Watch {
        Arc::new(move |moment| {
            match moment {
                Moment::Passed(Step::Unpacked) | Moment::End => HELD.set(None),
                // A removal starts and writes nothing, and a test launches here.
                Moment::Passed(Step::Locked) if self.way().closed_at == Some(moment) => {
                    HELD.set(None);
                }
                _ => {}
            }
            self.pass(moment);
            if moment == Moment::Start {
                HELD.set(Some(starting()));
            }
        })
    }
}

/// The player, a storage with an `Apps` folder, and the main loop as far as
/// apps are concerned.
struct Shop {
    player: Player,
    gate: Arc<Gate>,
    key: TestKey,
    storage: Folder,
    log: Observer,
    logs: Folder,
}

impl Shop {
    fn new() -> Shop {
        let logs = Folder::new();
        let key = {
            let _starting = starting();
            TestKey::new().unwrap()
        };
        let mut shop = Shop {
            player: Player::new(),
            gate: Arc::default(),
            key,
            storage: Folder::new(),
            log: Observer::new(&logs.0).unwrap(),
            logs,
        };
        // Passes here go by the real clock. An app that is started by the
        // player's own has no time left to say HELLO.
        shop.player.start -= Duration::from_secs(6);
        fs::create_dir(shop.storage.0.join("Apps")).unwrap();
        shop.set_places(|_| {});
        shop.look();
        shop
    }

    /// The same with Clock 1 installed, which has saved something.
    fn with_clock() -> Shop {
        let mut shop = Shop::new();
        let file = shop.clock("1");
        assert_eq!(shop.install(&file), "Clock installed");
        fs::write(shop.root().join("state/clock/score"), "9000").unwrap();
        shop.look();
        shop.player.ui.notice.clear();
        shop
    }

    /// An installer that starts afresh, with this changed.
    fn set_places(&mut self, change: impl FnOnce(&mut Places)) {
        let key = self.key.public().to_owned();
        let mut places = Places::new(self.root(), key, vec![self.storage.0.clone()]);
        places.watch = Some(self.gate.clone().watch());
        change(&mut places);
        self.player.apps.installer = Installer::new(places);
    }

    fn root(&self) -> PathBuf {
        self.player.folder.0.clone()
    }

    /// A good app that runs the test app.
    fn app(id: &str, name: &str, version: &str) -> Builder {
        let program = format!("#!/bin/sh\nexec '{}' good\n", testapp().display());
        Builder::new()
            .id(id)
            .name(name)
            .version(version)
            .exec("bin/run")
            .file("bin/run", program.as_bytes())
            .file("share/version", version.as_bytes())
    }

    /// Writes this app's `.run` file to storage.
    fn put(&self, file: &str, app: &Builder) -> PathBuf {
        let path = self.storage.0.join("Apps").join(file);
        let _starting = starting();
        app.write(&self.key, &path).unwrap();
        path
    }

    fn clock(&self, version: &str) -> PathBuf {
        let file = format!("clock-{version}.run");
        self.put(&file, &Shop::app("clock", "Clock", version))
    }

    /// Gives this file a name as an old computer writes it: not UTF-8.
    fn oddly_named(&self, file: &Path) -> PathBuf {
        let odd = file.with_file_name(OsStr::from_bytes(b"caf\xe9.run"));
        fs::rename(file, &odd).unwrap();
        odd
    }

    fn request(&mut self, request: AppsRequest) {
        let start = Instant::now();
        let p = &mut self.player;
        p.apps
            .request(&mut p.ui, &mut p.model, request, start, &self.log);
        assert!(start.elapsed() < AT_ONCE, "a request held up the main loop");
    }

    fn launch(&mut self, id: &str) -> Change {
        self.player.start = Instant::now();
        self.player.launch(id)
    }

    fn ask(&mut self, file: &Path) {
        self.request(AppsRequest::Install(file.to_owned()));
    }

    /// One pass of the main loop. Returns whether to draw again.
    fn pass(&mut self) -> bool {
        let start = Instant::now();
        let p = &mut self.player;
        let redraw = p.apps.pass(&mut p.ui, &mut p.model, start, None, &self.log);
        assert!(start.elapsed() < AT_ONCE, "a pass was held up");
        redraw
    }

    fn until(&mut self, what: &str, done: impl Fn(&Shop) -> bool) {
        let end = Instant::now() + LIMIT;
        self.pass();
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            sleep(2 * MS);
            self.pass();
        }
    }

    /// Installs this file and returns what is said about it.
    fn install(&mut self, file: &Path) -> String {
        self.player.ui.notice.clear();
        self.ask(file);
        self.until("the result", |shop| {
            shop.player.ui.apps.installing.is_none() && !shop.player.ui.notice.is_empty()
        });
        self.player.ui.notice.clone()
    }

    /// Reads storage again, and waits until the installer has nothing to do.
    fn look(&mut self) {
        self.request(AppsRequest::Refresh);
        self.until("the look", |shop| shop.player.apps.installer.idle());
    }

    /// The installed version of this app, by its own files.
    fn version(&self, id: &str) -> String {
        let file = self.root().join(id).join("current/share/version");
        fs::read_to_string(file).unwrap_or_default()
    }

    fn listed(&self) -> Vec<String> {
        let list = &self.player.ui.apps.list;
        list.iter()
            .map(|app| format!("{} {}", app.name, app.version))
            .collect()
    }

    /// All that no failed install may change: Clock, what it saved and the
    /// files in storage.
    fn belongings(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        let mut found = BTreeMap::new();
        let root = self.root();
        for folder in ["clock", "state"] {
            read_tree(&root.join(folder), &mut found);
        }
        read_tree(&self.storage.0, &mut found);
        found
    }

    fn logged(&self, event: &str) -> Vec<String> {
        let events = self.log.events(100, None, None, None);
        let lines = events.into_iter().filter(|e| e.event == event);
        lines
            .map(|e| format!("{} {}", e.message, e.fields))
            .collect()
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        self.gate.open();
        let end = Instant::now() + LIMIT;
        // A look cut off by the end of the tests would leave its files.
        let installer = &mut self.player.apps.installer;
        while !installer.idle() && Instant::now() < end {
            installer.news();
            sleep(MS);
        }
        // The log's own thread would make its folder again.
        let file = self.logs.0.join("reborn-current.jsonl");
        let lines = self.log.events(1000, None, None, None).len();
        while fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .count()
            < lines
            && Instant::now() < end
        {
            sleep(MS);
        }
    }
}

/// Every file, folder and link below, with its mode and its bytes.
fn read_tree(path: &Path, found: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    let bytes = if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            read_tree(&entry.unwrap().path(), found);
        }
        Vec::new()
    } else if meta.is_symlink() {
        let to = fs::read_link(path).unwrap();
        to.into_os_string().into_encoded_bytes()
    } else {
        fs::read(path).unwrap()
    };
    found.insert(path.to_owned(), (meta.permissions().mode(), bytes));
}

fn passed(step: Step) -> Moment {
    Moment::Passed(step)
}

#[test]
fn install_does_not_block_the_loop() {
    let mut shop = Shop::with_clock();
    let file = shop.clock("2");
    // Before the file is even opened, and halfway. `request` and `pass` check
    // that they return at once.
    for at in [Moment::Start, passed(Step::Unpacked)] {
        shop.gate.close(at);
        shop.ask(&file);
        shop.gate.wait_there();
        assert!(shop.pass(), "it shows that it is under way");
        assert_eq!(shop.player.ui.apps.installing.as_ref(), Some(&file));
        for _ in 0..20 {
            assert!(!shop.pass(), "nothing new to draw");
        }
        assert_eq!(shop.player.ui.notice, "");
        assert_eq!(shop.version("clock"), "1");
        shop.gate.open();
        shop.until("the result", |s| s.player.ui.apps.installing.is_none());
        assert_eq!(shop.player.ui.notice, "Clock installed");
        assert_eq!(shop.version("clock"), "2");
        let first = shop.storage.0.join("Apps/clock-1.run");
        shop.install(&first);
        shop.player.ui.notice.clear();
        shop.look();
    }
}

#[test]
fn no_install_wakes_the_loop() {
    let mut shop = Shop::with_clock();
    let file = shop.clock("2");
    let assert_quiet = |shop: &Shop| {
        for ms in [0, 5, 50, 250, 1000] {
            let (wait, fd) = shop.player.apps.wait(ms * MS, Instant::now());
            assert_eq!((wait, fd.is_none()), (ms * MS, true));
        }
    };
    assert_quiet(&shop);
    shop.gate.close(passed(Step::Unpacked));
    shop.ask(&file);
    shop.gate.wait_there();
    shop.pass();
    assert_quiet(&shop);
    shop.gate.open();
    shop.until("the result", |s| s.player.ui.apps.installing.is_none());
    shop.look();
    assert_quiet(&shop);
    // A job's news is sent before it ends: the last may not have ended yet.
    shop.gate
        .wait("the jobs to end", |way| way.ended == way.started);
    // With nothing asked for, nothing is done.
    let jobs = shop.gate.jobs();
    for _ in 0..20 {
        assert!(!shop.pass());
        sleep(MS);
    }
    assert_eq!(shop.gate.jobs(), jobs);
    assert!(shop.player.apps.installer.idle());
}

#[test]
fn result_message_for_each_error() {
    let mut shop = Shop::with_clock();
    let good = shop.clock("2");
    let bytes = fs::read(&good).unwrap();
    let changed = |at: usize| {
        let mut bytes = bytes.clone();
        bytes[at] ^= 1;
        bytes
    };
    let write = |name: &str, bytes: &[u8]| {
        let path = shop.storage.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let clock = || Shop::app("clock", "Clock", "2");
    let cases = [
        // Cut in the header, in the payload, and one byte of each changed.
        (write("header.run", &bytes[..9000]), DAMAGED),
        (write("short.run", &bytes[..bytes.len() - 1]), DAMAGED),
        (write("payload.run", &changed(bytes.len() - 20)), DAMAGED),
        (write("manifest.run", &changed(8300)), NOT_SIGNED),
        (write("signature.run", &changed(8200)), NOT_SIGNED),
        // Signed, but of no use here.
        (shop.put("arch.run", &clock().arch("mips")), OTHER),
        (shop.put("own.run", &clock().file("app.json", b"{}")), OTHER),
        (shop.put("exec.run", &clock().exec("bin/none")), OTHER),
        (shop.storage.0.join("gone.run"), OTHER),
        (shop.storage.0.join("Apps"), OTHER),
    ];
    // Small: openssl looks for a key through all of a file, seconds for a whole app.
    let no_key = write("none.pub", b"not a key");
    let before = shop.belongings();
    for (file, message) in &cases {
        assert_eq!(shop.install(file), *message, "{file:?}");
        assert_eq!(shop.belongings(), before, "{file:?}");
    }
    // Each is logged with the reason that the screen leaves out.
    let logged = shop.logged("app_not_installed");
    assert_eq!(logged.len(), cases.len());
    assert!(
        logged[2].contains("its contents were changed"),
        "{logged:?}"
    );

    // Another key, no key, and a file that is none.
    let other = {
        let _starting = starting();
        TestKey::new().unwrap()
    };
    let keys = [
        other.public().to_owned(),
        shop.storage.0.join("no.pub"),
        no_key,
    ];
    for key in keys {
        shop.set_places(|places| places.key = key);
        let told = shop.install(&good);
        assert_eq!(
            told,
            NOT_SIGNED,
            "{:?}",
            shop.logged("app_not_installed").last()
        );
    }
    shop.set_places(|places| places.free_space = |_| Ok(96 << 20));
    assert_eq!(shop.install(&good), NO_SPACE);
    assert_eq!(shop.belongings(), before);

    // What a test cannot bring about.
    let error = |kind: ErrorKind| io::Error::from(kind);
    let full = ErrorKind::StorageFull;
    let short = ErrorKind::UnexpectedEof;
    let install = |e: InstallError| Failure::Install(e);
    for (failure, message) in [
        (install(InstallError::Io(error(full))), NO_SPACE),
        (install(InstallError::State(error(full))), NO_SPACE),
        (
            install(InstallError::Unpack(UnpackError::Io(error(full)))),
            NO_SPACE,
        ),
        (
            install(InstallError::Unpack(UnpackError::WrongHash)),
            DAMAGED,
        ),
        (
            install(InstallError::Unpack(UnpackError::Truncated)),
            DAMAGED,
        ),
        (
            install(InstallError::Unpack(UnpackError::Archive(error(short)))),
            DAMAGED,
        ),
        (Failure::Bundle(BundleError::Openssl(error(short))), DAMAGED),
        (
            Failure::Bundle(BundleError::Openssl(error(ErrorKind::NotFound))),
            OTHER,
        ),
        (install(InstallError::Io(error(short))), OTHER),
        (install(InstallError::Busy), OTHER),
        (Failure::AppRunning, RUNNING),
        (Failure::Underway, OTHER),
        (Failure::Worker("no memory".into()), OTHER),
    ] {
        assert_eq!(failure.message(), message, "{failure:?}");
    }
    // Nothing of all this is in the way of a good one.
    shop.set_places(|_| {});
    assert_eq!(shop.install(&good), "Clock installed");
}

#[test]
fn only_one_at_a_time() {
    let mut shop = Shop::new();
    let clock = shop.clock("1");
    let other = shop.put("other.run", &Shop::app("other", "Other", "1"));
    shop.gate.close(Moment::Start);
    shop.ask(&clock);
    shop.gate.wait_there();
    shop.ask(&other);
    assert_eq!(shop.player.ui.notice, OTHER);
    shop.pass();
    assert_eq!(shop.player.ui.apps.installing.as_ref(), Some(&clock));
    shop.gate.open();
    shop.until("the first", |s| s.player.ui.apps.installing.is_none());
    assert_eq!(shop.player.ui.notice, "Clock installed");
    shop.look();
    assert_eq!(shop.listed(), ["Clock 1"], "the second was not kept");
    assert_eq!(shop.install(&other), "Other installed");

    // `mogrix-app` may be at work too.
    let lock = Lock::take(&shop.root().join(".lock")).unwrap().unwrap();
    let newer = shop.clock("2");
    assert_eq!(shop.install(&newer), OTHER);
    drop(lock);
    assert_eq!(shop.install(&newer), "Clock installed");
}

#[test]
fn cannot_update_a_running_app() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    let other = shop.put("other.run", &Shop::app("other", "Other", "1"));
    let before = shop.belongings();
    assert_eq!(shop.launch("clock"), Change::Started("Clock".into()));
    shop.player.first_frame();
    assert_eq!(shop.install(&newer), RUNNING);
    assert_eq!(shop.version("clock"), "1");
    for (path, was) in &before {
        if !path.starts_with(shop.root().join("state")) {
            assert_eq!(shop.belongings().get(path), Some(was), "{path:?}");
        }
    }
    // Another app is not in its way, and the running one goes on.
    assert_eq!(shop.install(&other), "Other installed");
    assert_eq!(shop.player.model.screen, Screen::AppRunning);
    assert!(!shop.player.state("messages").contains("CLOSE"));

    shop.request(AppsRequest::Close);
    shop.until("the end", |s| !s.player.apps.app_open());
    assert_eq!(shop.install(&newer), "Clock installed");
    assert_eq!(shop.version("clock"), "2");

    // One that did not start is not running.
    let state = shop.root().join("state/clock");
    fs::rename(&state, shop.root().join("state/kept")).unwrap();
    fs::write(&state, "in the way").unwrap();
    let refused = Change::Refused("Clock did not start".into());
    assert_eq!(shop.launch("clock"), refused);
    fs::remove_file(&state).unwrap();
    assert_eq!(shop.install(&newer), "Clock installed");
}

#[test]
fn an_app_does_not_start_while_it_is_updated() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    shop.player.install("other", "Other", "good");
    for at in [Step::Unpacked, Step::Switched] {
        shop.gate.close(passed(at));
        shop.ask(&newer);
        shop.gate.wait_there();
        let refused = Change::Refused("Clock is being updated".into());
        assert_eq!(shop.launch("clock"), refused);
        assert_eq!(shop.player.model.screen, Screen::Apps);
        assert!(!shop.player.apps.app_open());
        // Another one does, and the update goes on under it.
        let started = Change::Started("Other".into());
        assert_eq!(shop.launch("other"), started);
        shop.gate.open();
        shop.until("the result", |s| s.player.ui.apps.installing.is_none());
        assert_eq!(shop.player.ui.notice, "Clock installed");
        let events = shop.log.events(100, None, None, None).into_iter();
        let why: Vec<_> = events
            .map(|e| format!("{} {}", e.event, e.fields))
            .collect();
        assert_eq!(shop.player.model.screen, Screen::AppRunning, "{why:?}");
        shop.request(AppsRequest::Close);
        shop.until("the end", |s| !s.player.apps.app_open());
    }
    let started = Change::Started("Clock".into());
    assert_eq!(shop.launch("clock"), started);
    shop.player.first_frame();
    assert_eq!(shop.version("clock"), "2");
}

#[test]
fn list_refreshes_after_install() {
    let mut shop = Shop::new();
    let first = shop.clock("1");
    // Asking for an app that is not there does not keep it from coming.
    let refused = Change::Refused("That app is not installed".into());
    assert_eq!(shop.launch("clock"), refused);
    assert_eq!(shop.listed(), [""; 0]);
    assert_eq!(shop.install(&first), "Clock installed");
    // In the same pass that says so, with no visit to Home or Apps.
    assert_eq!(shop.listed(), ["Clock 1"]);

    fs::write(shop.root().join("state/clock/score"), "9000").unwrap();
    let second = shop.clock("2");
    assert_eq!(shop.install(&second), "Clock installed");
    assert_eq!(shop.listed(), ["Clock 2"]);
    assert_eq!(shop.player.state("score"), "9000");
    assert!(first.is_file() && second.is_file(), "the files stay");
    // Storage is looked at again too.
    shop.until("the files", |s| s.player.ui.apps.waiting.len() == 2);
}

#[test]
fn waiting_files_reach_the_ui() {
    let mut shop = Shop::new();
    assert_eq!(shop.player.ui.apps.waiting, []);
    let clock = shop.clock("1");
    let apps = shop.storage.0.join("Apps");
    let mut bytes = fs::read(&clock).unwrap();
    let size = bytes.len() as u64;
    bytes[8200] ^= 1;
    let bad = apps.join("bad.run");
    fs::write(&bad, &bytes).unwrap();

    // Not on the main loop's thread, which `pass` checks.
    shop.gate.close(Moment::Start);
    shop.request(AppsRequest::Refresh);
    shop.pass();
    shop.gate.wait_there();
    assert!(!shop.pass());
    assert_eq!(shop.player.ui.apps.waiting, []);
    let ended = shop.gate.ended();
    // Another look that is asked for meanwhile comes after it.
    shop.request(AppsRequest::Refresh);
    shop.pass();
    shop.gate.open();
    shop.gate.wait("the look", |way| way.ended > ended);
    let row = WaitingRow {
        path: clock.clone(),
        fit: Fit::Good,
        id: "clock".into(),
        name: "Clock".into(),
        version: "1".into(),
        size,
        may: String::new(),
    };
    // Nothing that an unsigned file says of itself is shown.
    let unsigned = WaitingRow {
        path: bad.clone(),
        name: "bad.run".into(),
        size,
        ..WaitingRow::default()
    };
    shop.until("the files", |s| !s.player.ui.apps.waiting.is_empty());
    assert_eq!(shop.player.ui.apps.waiting, [unsigned, row.clone()]);
    shop.gate
        .wait("the second look", |way| way.ended > ended + 1);
    assert!(!shop.pass(), "the same files are not drawn again");

    // A visit to Home or Apps looks too.
    fs::remove_file(&bad).unwrap();
    shop.player.ui.apps.refresh_wanted = true;
    shop.until("the change", |s| s.player.ui.apps.waiting.len() == 1);
    assert_eq!(shop.player.ui.apps.waiting, [row]);
}

#[test]
fn never_runs_the_stub() {
    let mut shop = Shop::new();
    let ran = shop.storage.0.join("ran");
    let stub = format!("#!/bin/sh\n: >'{}'\n", ran.display());
    let app = Shop::app("clock", "Clock", "1").stub(stub.as_bytes());
    let good = shop.put("good.run", &app);
    let bad = shop.storage.0.join("Apps/bad.run");
    let mut bytes = fs::read(&good).unwrap();
    bytes[8200] ^= 1;
    fs::write(&bad, bytes).unwrap();
    for file in [&good, &bad] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    shop.look();
    assert_eq!(shop.player.ui.apps.waiting.len(), 2);
    assert_eq!(shop.install(&bad), NOT_SIGNED);
    assert_eq!(shop.install(&good), "Clock installed");
    assert_eq!(shop.launch("clock"), Change::Started("Clock".into()));
    shop.player.first_frame();
    assert!(!ran.exists());
}

#[test]
fn an_install_that_reborns_end_cuts_off_changes_nothing() {
    for powering_off in [true, false] {
        for at in [Moment::Start, passed(Step::Unpacked), passed(Step::Synced)] {
            let mut shop = Shop::with_clock();
            let newer = shop.clock("2");
            let before = shop.belongings();
            let ended = shop.gate.ended();
            shop.gate.close(at);
            shop.ask(&newer);
            shop.gate.wait_there();

            // It holds nothing up.
            let start = Instant::now();
            let closing = shop.player.apps.shut_down(powering_off, start);
            closing.wait(&shop.log);
            assert!(start.elapsed() < AT_ONCE, "waited for the install");
            assert_eq!(shop.logged("app_install_cut_off").len(), 1);
            // This is what a cut of the power would leave.
            assert_eq!(shop.belongings(), before, "{at:?}");

            // Its thread gives up, should Reborn take a while to end.
            shop.gate.open();
            shop.gate.wait("its end", |way| way.ended > ended);
            assert_eq!(shop.belongings(), before, "{at:?}");

            // Reborn starts again: nothing is in the way.
            shop.player.apps = AppManager::new(shop.root(), None);
            shop.set_places(|_| {});
            shop.pass();
            assert_eq!(shop.listed(), ["Clock 1"]);
            assert_eq!(shop.install(&newer), "Clock installed");
            assert_eq!(shop.version("clock"), "2");
            assert_eq!(shop.player.state("score"), "9000");
            assert!(!shop.root().join(".tmp-clock").exists());
        }
    }
}

/// The log takes no name that is not UTF-8 as it is.
#[test]
fn a_file_with_an_odd_name_that_cannot_be_installed_is_only_refused() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    let odd = shop.oddly_named(&newer);
    let good = fs::read(&odd).unwrap();
    let mut damaged = good.clone();
    let at = damaged.len() - 20;
    damaged[at] ^= 1;
    fs::write(&odd, damaged).unwrap();
    assert_eq!(shop.install(&odd), DAMAGED);
    let logged = shop.logged("app_not_installed");
    assert_eq!(logged.len(), 1);
    assert!(logged[0].contains("caf\u{fffd}.run"), "{logged:?}");
    assert_eq!(shop.version("clock"), "1");

    // One that nobody signed is in the list by its name.
    let mut unsigned = good.clone();
    unsigned[8200] ^= 1;
    fs::write(&odd, unsigned).unwrap();
    shop.look();
    let waiting = &shop.player.ui.apps.waiting;
    let row = waiting.iter().find(|w| w.path == odd).unwrap();
    assert_eq!((row.fit, &*row.name), (Fit::NotSigned, "caf\u{fffd}.run"));
    assert_eq!(shop.install(&odd), NOT_SIGNED);

    // So is one that the player is not allowed to read.
    let mode = |mode| fs::set_permissions(&odd, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o000);
    assert!(fs::read(&odd).is_err(), "root reads everything");
    shop.look();
    let waiting = &shop.player.ui.apps.waiting;
    let row = waiting.iter().find(|w| w.path == odd).unwrap();
    assert_eq!((row.fit, &*row.name), (Fit::Unreadable, "caf\u{fffd}.run"));
    mode(0o644);

    // The name is in the way of nothing else.
    fs::write(&odd, good).unwrap();
    assert_eq!(shop.install(&odd), "Clock installed");
    assert_eq!(shop.version("clock"), "2");
}

#[test]
fn an_install_with_an_odd_name_can_be_cut_off_by_reborns_end() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    let odd = shop.oddly_named(&newer);
    shop.gate.close(passed(Step::Unpacked));
    shop.ask(&odd);
    shop.gate.wait_there();
    let closing = shop.player.apps.shut_down(true, Instant::now());
    closing.wait(&shop.log);
    let logged = shop.logged("app_install_cut_off");
    assert_eq!(logged.len(), 1);
    assert!(logged[0].contains("caf\u{fffd}.run"), "{logged:?}");
}

#[test]
fn an_install_that_is_all_but_done_goes_on_when_reborn_ends() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    let ended = shop.gate.ended();
    shop.gate.close(passed(Step::StateReady));
    shop.ask(&newer);
    shop.gate.wait_there();
    let closing = shop.player.apps.shut_down(true, Instant::now());
    shop.gate.open();
    shop.gate.wait("its end", |way| way.ended > ended);
    assert_eq!(shop.version("clock"), "2");
    closing.wait(&shop.log);
    assert_eq!(shop.logged("app_installed").len(), 1);
    assert_eq!(shop.logged("app_install_cut_off"), [""; 0]);
}

#[test]
fn an_install_outlives_sleep_and_is_told_in_the_light() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    let ended = shop.gate.ended();
    shop.gate.close(passed(Step::Unpacked));
    shop.ask(&newer);
    shop.gate.wait_there();
    shop.pass();

    // `prepare_sleep` asks this, and must not be held up.
    let start = Instant::now();
    shop.player.apps.hide(start);
    assert!(start.elapsed() < AT_ONCE);
    // As in a suspend, the thread stands still, and then goes on.
    shop.player.model.screen_off = true;
    for _ in 0..5 {
        assert!(!shop.pass());
    }
    assert_eq!(shop.version("clock"), "1");
    shop.gate.open();
    shop.gate.wait("its end", |way| way.ended > ended);
    assert!(!shop.pass(), "nobody would see it");
    assert_eq!(shop.player.ui.notice, "");

    shop.player.model.screen_off = false;
    assert!(shop.pass());
    assert_eq!(shop.player.ui.notice, "Clock installed");
    assert_eq!(shop.listed(), ["Clock 2"]);
    assert_eq!(shop.player.ui.apps.installing, None);
}

#[test]
fn a_dead_worker_is_reported_and_replaced() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    shop.gate.way().dies_at = Some(passed(Step::Unpacked));
    let before = shop.belongings();
    assert_eq!(shop.install(&newer), OTHER);
    assert_eq!(shop.belongings(), before);
    // It no longer claims the app.
    assert_eq!(shop.launch("clock"), Change::Started("Clock".into()));
    shop.request(AppsRequest::Close);
    shop.until("the end", |s| !s.player.apps.app_open());
    assert_eq!(shop.install(&newer), "Clock installed");
}

/// Without the comments, and with one space for each gap.
fn code(source: &str) -> String {
    let lines = source.lines().map(|l| l.split("//").next().unwrap());
    let words = lines.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn installer_hooks_are_applied() {
    let main_loop = code(include_str!("main_loop.rs"));
    let manager = code(include_str!("app_manager.rs"));
    let cargo = include_str!("../Cargo.toml");
    let (product, tests) = cargo.split_once("[dev-dependencies]").unwrap();
    assert!(!product.contains("testkit"), "never on the player");
    for (source, hook) in [
        (&code(include_str!("main.rs")), "mod app_installer;"),
        (
            &code(include_str!("runtime/effects.rs")),
            "Effect::MogrixApps(request) => self.mogrix_apps_request(request),",
        ),
        (&main_loop, "rt.apps_pass(); self.render(rt);"),
        (&main_loop, "let closing = rt.apps.shut_down("),
        (&tests.to_owned(), "features = [\"testkit\"]"),
        // The player's own places.
        (
            &manager,
            "app_installer::KEY.into()); let storage = STORAGE",
        ),
        (
            &manager,
            "let mut places = Places::new(root, key, storage); \
             places.launcher = (!headless).then(|| wire::SOCKET.into()); \
             apps.installer = Installer::new(places);",
        ),
        (&manager, "let install = self.installer.stop();"),
    ] {
        assert_eq!(source.matches(hook).count(), 1, "{hook}");
    }
    let key = "/usr/share/mogrix/app-key.pub";
    assert_eq!(crate::app_installer::KEY, key);
}

const CLOCK: &str = "clock";

impl Shop {
    fn ask_to_remove(&mut self, id: &str, state: bool) {
        let id = id.to_owned();
        self.request(AppsRequest::Remove { id, state });
    }

    /// Removes this app and returns what is said about it.
    fn remove(&mut self, id: &str, state: bool) -> String {
        self.player.ui.notice.clear();
        self.ask_to_remove(id, state);
        self.until("the removal", |shop| {
            shop.player.ui.apps.removing.is_none() && !shop.player.ui.notice.is_empty()
        });
        self.player.ui.notice.clone()
    }

    /// Whether anything of Clock is there: the app, and what it saved.
    fn left(&self) -> (bool, bool) {
        let root = self.root();
        (
            root.join("clock").exists(),
            root.join("state/clock").exists(),
        )
    }
}

const NOT_REMOVED: &str = "Couldn't remove the app";

#[test]
fn remove_does_not_block_the_loop() {
    let mut shop = Shop::with_clock();
    let before = shop.belongings();
    shop.gate.close(Moment::Start);
    // `request` and `pass` check that they return at once.
    shop.ask_to_remove(CLOCK, false);
    shop.gate.wait_there();
    assert!(shop.pass(), "it shows that it is under way");
    assert_eq!(shop.player.ui.apps.removing.as_deref(), Some(CLOCK));
    for _ in 0..20 {
        assert!(!shop.pass(), "nothing new to draw");
    }
    let (wait, fd) = shop.player.apps.wait(250 * MS, Instant::now());
    assert_eq!((wait, fd.is_none()), (250 * MS, true), "it wakes nothing");
    assert_eq!(shop.player.ui.notice, "");
    assert_eq!(shop.belongings(), before);
    // One job at a time.
    let other = shop.storage.0.join("Apps/clock-1.run");
    shop.ask(&other);
    assert_eq!(shop.player.ui.notice, OTHER);
    shop.ask_to_remove(CLOCK, true);
    assert_eq!(shop.player.ui.notice, NOT_REMOVED);
    shop.gate.open();
    shop.until("the removal", |s| s.player.ui.apps.removing.is_none());
    assert_eq!(shop.player.ui.notice, "Clock removed");
    assert_eq!(shop.listed(), [""; 0], "in the same pass");
    assert_eq!(shop.left(), (false, true), "the second was not kept");
}

#[test]
fn a_running_or_updating_app_is_not_removed() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    assert_eq!(shop.launch(CLOCK), Change::Started("Clock".into()));
    shop.player.first_frame();
    assert_eq!(shop.remove(CLOCK, true), RUNNING);
    assert_eq!(shop.player.model.screen, Screen::AppRunning);
    assert_eq!(shop.version(CLOCK), "1");
    assert_eq!(shop.player.state("score"), "9000");
    shop.request(AppsRequest::Close);
    shop.until("the end", |s| !s.player.apps.app_open());

    shop.gate.close(passed(Step::Unpacked));
    shop.ask(&newer);
    shop.gate.wait_there();
    shop.ask_to_remove(CLOCK, true);
    assert_eq!(shop.player.ui.notice, NOT_REMOVED);
    shop.gate.open();
    shop.until("the update", |s| s.player.ui.apps.installing.is_none());
    assert_eq!(shop.version(CLOCK), "2");
    assert_eq!(shop.player.state("score"), "9000");

    // `mogrix-app` may be at work too.
    let lock = Lock::take(&shop.root().join(".lock")).unwrap().unwrap();
    assert_eq!(shop.remove(CLOCK, true), NOT_REMOVED);
    drop(lock);
    assert_eq!(shop.logged("app_not_removed").len(), 3);
    assert_eq!(shop.listed(), ["Clock 2"]);
    assert_eq!(shop.remove(CLOCK, false), "Clock removed");
    // It is gone, so there is nothing to remove.
    assert_eq!(shop.remove(CLOCK, false), NOT_REMOVED);
    assert_eq!(shop.player.state("score"), "9000");
}

#[test]
fn an_app_being_removed_does_not_start() {
    let mut shop = Shop::with_clock();
    shop.player.install("other", "Other", "good");
    shop.gate.close(passed(Step::Locked));
    shop.ask_to_remove(CLOCK, false);
    shop.gate.wait_there();
    let refused = Change::Refused("Clock is being removed".into());
    assert_eq!(shop.launch(CLOCK), refused);
    assert_eq!(shop.player.model.screen, Screen::Apps);
    // Another one does, and the removal goes on under it.
    assert_eq!(shop.launch("other"), Change::Started("Other".into()));
    shop.gate.open();
    shop.until("the removal", |s| s.player.ui.apps.removing.is_none());
    assert_eq!(shop.player.ui.notice, "Clock removed");
    assert_eq!(shop.player.model.screen, Screen::AppRunning);
    let refused = Change::Refused("Another app is still closing".into());
    assert_eq!(shop.launch(CLOCK), refused);
    assert_eq!(shop.left(), (false, true));
}

#[test]
fn remove_keeps_the_saved_data_or_not_as_asked() {
    for state in [false, true] {
        let mut shop = Shop::with_clock();
        shop.player.install("other", "Other", "good");
        let file = shop.storage.0.join("Apps/clock-1.run");
        assert_eq!(shop.remove(CLOCK, state), "Clock removed");
        assert_eq!(shop.left(), (false, !state));
        assert_eq!(shop.listed(), ["Other 1.0"], "only that one");
        // The file stays, and brings the app back.
        assert!(file.is_file());
        assert_eq!(shop.install(&file), "Clock installed");
        let score = if state { "" } else { "9000" };
        assert_eq!(shop.player.state("score"), score);
    }
}

#[test]
fn a_remove_that_reborns_end_cuts_off_leaves_all_or_nothing() {
    let begun = [Step::Unlisted, Step::AppRemoved].map(passed);
    for at in [Moment::Start, passed(Step::Locked), begun[0], begun[1]] {
        let mut shop = Shop::with_clock();
        let before = shop.belongings();
        shop.gate.close(at);
        shop.ask_to_remove(CLOCK, true);
        shop.gate.wait_there();
        // Now the look before it has ended for certain.
        let ended = shop.gate.ended();
        // It holds nothing up.
        let start = Instant::now();
        let closing = shop.player.apps.shut_down(true, start);
        closing.wait(&shop.log);
        assert!(start.elapsed() < AT_ONCE, "waited for the removal");
        assert_eq!(shop.logged("app_remove_cut_off").len(), 1);
        // This is what a cut of the power would leave: all of it, or no app
        // and all that it saved.
        let all = !begun.contains(&at);
        let listed = mogrix_apphost::catalog::installed(&shop.root());
        assert_eq!(listed.len(), usize::from(all), "{at:?}");
        assert_eq!(shop.player.state("score"), "9000", "{at:?}");
        assert_eq!(shop.belongings() == before, all, "{at:?}");

        // Its thread gives up or goes on to the end, should there be time.
        shop.gate.open();
        shop.gate.wait("its end", |way| way.ended > ended);
        assert_eq!(shop.left(), (all, all), "{at:?}");
        assert_eq!(shop.belongings() == before, all, "{at:?}");

        // Reborn starts again: nothing is in the way.
        shop.player.apps = AppManager::new(shop.root(), None);
        shop.set_places(|_| {});
        shop.look();
        let file = shop.storage.0.join("Apps/clock-1.run");
        assert_eq!(shop.install(&file), "Clock installed");
        assert_eq!(shop.remove(CLOCK, true), "Clock removed");
        assert_eq!(shop.left(), (false, false));
    }
}

#[test]
fn a_remove_whose_worker_dies_is_reported() {
    let mut shop = Shop::with_clock();
    shop.gate.way().dies_at = Some(passed(Step::Locked));
    assert_eq!(shop.remove(CLOCK, true), NOT_REMOVED);
    assert_eq!(shop.version(CLOCK), "1");
    assert_eq!(shop.launch(CLOCK), Change::Started("Clock".into()));
}

#[test]
fn a_file_that_is_gone_leaves_the_list() {
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    shop.look();
    assert_eq!(shop.player.ui.apps.waiting.len(), 2);
    // It goes while its question is open.
    fs::remove_file(&newer).unwrap();
    assert_eq!(shop.install(&newer), OTHER);
    shop.until("the look", |s| s.player.ui.apps.waiting.len() == 1);
    assert_eq!(shop.listed(), ["Clock 1"]);
}

/// What the Apps screen says of each row: `label | secondary`.
fn rows(shop: &Shop) -> Vec<String> {
    let rows = shop.player.ui.rows(&shop.player.model, &[]).into_iter();
    rows.map(|r| format!("{} | {}", r.label, r.secondary))
        .collect()
}

/// One pass at `now`. True if it sent the installer to look at storage.
fn looks_at(shop: &mut Shop, now: Instant) -> bool {
    let p = &mut shop.player;
    assert!(p.apps.installer.idle());
    p.apps.pass(&mut p.ui, &mut p.model, now, None, &shop.log);
    !p.apps.installer.idle()
}

/// Lets the look under way end. Gives the times just before and after its news
/// was taken.
fn answer(shop: &mut Shop) -> (Instant, Instant) {
    let end = Instant::now() + LIMIT;
    loop {
        let before = Instant::now();
        shop.pass();
        if shop.player.apps.installer.idle() {
            return (before, Instant::now());
        }
        assert!(before < end, "timed out waiting for the look");
        sleep(2 * MS);
    }
}

#[test]
fn an_unchecked_file_is_looked_at_again() {
    const AGAIN: Duration = Duration::from_secs(5);
    let mut shop = Shop::with_clock();
    let newer = shop.clock("2");
    // The key that the installer is to read is not there.
    let key = shop.storage.0.join("player.pub");
    let at = key.clone();
    shop.set_places(|places| places.key = at);
    shop.player.model.screen = Screen::Apps;
    shop.request(AppsRequest::Refresh);
    let (before, mut after) = answer(&mut shop);
    let not_yet = [
        "clock-1.run | Not checked yet",
        "clock-2.run | Not checked yet",
        "Clock | 1",
    ];
    assert_eq!(rows(&shop), not_yet);
    // The installer, given the path, does not take it either.
    shop.install(&newer);
    assert_eq!(shop.version("clock"), "1");
    shop.look();
    after = after.max(Instant::now());

    // Three looks of its own, each 5 seconds after the last, and no more.
    let mut from = after;
    assert!(!looks_at(&mut shop, before + AGAIN - MS), "too soon");
    for n in 1..=3 {
        assert!(looks_at(&mut shop, from + AGAIN), "look {n}");
        let (_, after) = answer(&mut shop);
        assert!(!looks_at(&mut shop, after + AGAIN - Duration::from_secs(1)));
        from = after;
    }
    assert!(!looks_at(&mut shop, from + AGAIN), "a fourth look");
    assert!(!looks_at(&mut shop, from + 100 * AGAIN));

    // A visit counts anew. Elsewhere and in the dark none comes by itself.
    shop.look();
    let after = Instant::now();
    for screen in [Screen::Home, Screen::Settings, Screen::NowPlaying] {
        shop.look();
        shop.player.model.screen = screen;
        assert!(!looks_at(&mut shop, Instant::now() + AGAIN), "{screen:?}");
        shop.player.model.screen = Screen::Apps;
    }
    shop.look();
    shop.player.model.screen_off = true;
    assert!(!looks_at(&mut shop, after + 100 * AGAIN), "in the dark");
    shop.player.model.screen_off = false;

    // Nothing is left to look at once the files are gone.
    let bytes = fs::read(&newer).unwrap();
    fs::remove_file(&newer).unwrap();
    fs::remove_file(shop.storage.0.join("Apps/clock-1.run")).unwrap();
    assert!(looks_at(&mut shop, Instant::now() + AGAIN));
    let (_, after) = answer(&mut shop);
    assert!(!looks_at(&mut shop, after + AGAIN), "the files are gone");

    // A good result shows Update.
    fs::write(&newer, bytes).unwrap();
    shop.look();
    assert_eq!(rows(&shop), ["clock-2.run | Not checked yet", "Clock | 1"]);
    fs::copy(shop.key.public(), &key).unwrap();
    assert!(looks_at(&mut shop, Instant::now() + AGAIN));
    let (_, after) = answer(&mut shop);
    assert_eq!(rows(&shop), ["Clock | Update", "Clock | 1"]);
    assert!(!looks_at(&mut shop, after + AGAIN), "all is checked");
}

/// Passes with the clock this far ahead, and lets what they began end.
/// Returns how many jobs that were for the installer.
fn ahead(shop: &mut Shop, seconds: &[u64]) -> usize {
    let (start, ended) = (Instant::now(), shop.gate.ended());
    for &n in seconds {
        let p = &mut shop.player;
        let now = start + Duration::from_secs(n);
        p.apps.pass(&mut p.ui, &mut p.model, now, None, &shop.log);
        sleep(100 * MS);
    }
    shop.gate.ended() - ended
}

#[test]
fn a_file_that_comes_while_apps_is_open_is_shown() {
    let mut shop = Shop::with_clock();
    shop.player.model.screen = Screen::Apps;
    shop.look();
    assert_eq!(rows(&shop), ["Clock | 1"]);
    let newer = shop.clock("2");
    assert_eq!(ahead(&mut shop, &[0, 4]), 0, "too soon");
    ahead(&mut shop, &[6]);
    shop.until("the file", |s| rows(s) == ["Clock | Update", "Clock | 1"]);

    // Also one that is as long as the one before it.
    let mut bytes = fs::read(&newer).unwrap();
    bytes[8200] ^= 1;
    fs::write(&newer, bytes).unwrap();
    ahead(&mut shop, &[20]);
    shop.until("the change", |s| {
        rows(s) == ["clock-2.run | Not signed", "Clock | 1"]
    });
    fs::remove_file(&newer).unwrap();
    ahead(&mut shop, &[40]);
    shop.until("the end", |s| rows(s) == ["Clock | 1"]);
}

#[test]
fn a_file_that_cannot_be_used_says_why() {
    let mut shop = Shop::new();
    let clock = || Shop::app("clock", "Clock", "1");
    shop.put("later.run", &clock().field("later", true));
    shop.put("other.run", &clock().arch("mips"));
    shop.look();
    let told = [
        "later.run | Needs newer system",
        "other.run | Not for this player",
    ];
    assert_eq!(rows(&shop), told);
}

#[test]
fn storage_that_comes_while_apps_is_open_is_read() {
    let mut shop = Shop::with_clock();
    shop.clock("2");
    let (there, away) = (shop.storage.0.join("Apps"), shop.storage.0.join("away"));
    fs::rename(&there, &away).unwrap();
    shop.player.model.screen = Screen::Apps;
    shop.look();
    assert_eq!(rows(&shop), ["Clock | 1"]);
    fs::rename(&away, &there).unwrap();
    ahead(&mut shop, &[0, 6]);
    shop.until("the file", |s| rows(s) == ["Clock | Update", "Clock | 1"]);
}

#[test]
fn files_that_stay_the_same_are_not_checked_again() {
    let mut shop = Shop::with_clock();
    shop.clock("2");
    let key = shop.storage.0.join("player.pub");
    fs::copy(shop.key.public(), &key).unwrap();
    let at = key.clone();
    shop.set_places(|places| places.key = at);
    shop.player.model.screen = Screen::Apps;
    shop.look();
    let good = ["Clock | Update", "Clock | 1"];
    assert_eq!(rows(&shop), good);
    // A check would now fail.
    fs::remove_file(&key).unwrap();
    let ended = shop.gate.ended();
    ahead(&mut shop, &[0, 6]);
    shop.gate.wait("a glance", |way| way.ended > ended);
    ahead(&mut shop, &[7]);
    assert_eq!(rows(&shop), good);
    // A visit checks them all.
    shop.look();
    assert_eq!(rows(&shop)[0], "clock-1.run | Not checked yet");
}

#[test]
fn nobody_looks_for_new_files_in_the_dark_or_elsewhere() {
    let mut shop = Shop::with_clock();
    shop.look();
    shop.clock("2");
    for screen in [Screen::Home, Screen::Settings, Screen::NowPlaying] {
        shop.player.model.screen = screen;
        assert_eq!(ahead(&mut shop, &[0, 6, 12]), 0, "{screen:?}");
    }
    shop.player.model.screen = Screen::Apps;
    shop.player.model.screen_off = true;
    assert_eq!(ahead(&mut shop, &[0, 6, 12]), 0, "in the dark");
    // The light shows it at once.
    shop.player.model.screen_off = false;
    ahead(&mut shop, &[13]);
    shop.until("the file", |s| rows(s) == ["Clock | Update", "Clock | 1"]);
}

#[test]
fn the_first_app_file_brings_the_apps_row_to_an_open_home() {
    let mut shop = Shop::new();
    shop.player.model.screen = Screen::Home;
    shop.look();
    assert!(!shop.player.ui.apps.any());
    let file = shop.clock("1");
    ahead(&mut shop, &[0, 6]);
    shop.until("the file", |s| s.player.ui.apps.any());
    let home = |s: &Shop| {
        let rows = s.player.ui.rows(&s.player.model, &[]).into_iter();
        rows.filter(|r| r.label == "Apps").count()
    };
    assert_eq!(home(&shop), 1);
    // With the row there, Home has no more to find.
    fs::remove_file(&file).unwrap();
    assert_eq!(ahead(&mut shop, &[20, 40]), 0);
}
