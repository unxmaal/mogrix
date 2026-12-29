//! Apps that read the SD card, which is a folder of the test. A whole `Runtime`.
//! Build `mogrix-testapp` first: `cargo build -p mogrix-apphost --bins`. Its mode
//! `reads` lets go of a card when it is told to, and `keeps` never does.
use super::app_journey_tests::open_paths;
use super::documents_tests::{
    ask_platform, for_a_while, platform, queued_lines, take_card, until_asked,
};
use super::sound_life_tests::{Reborn, LIMIT, MS};
use mogrix_apphost::card::opaque_id;
use mogrix_apphost::sys::{about, readable};
use reborn_core::{platform::SdCard, Event, MediaSource, PlatformTask, Screen, Source};
use std::{
    fs::{self, File},
    os::fd::AsFd,
    path::PathBuf,
    thread::sleep,
    time::{Duration, Instant},
};

/// How long an app has to let go.
const RELEASE: Duration = Duration::from_secs(2);
const LONGER: Duration = Duration::from_millis(2500);
const SAID: &str = "Clock closed: its files were on the SD card";
const READS: &str = "exec \"$APP\" reads";
const KEEPS: &str = "exec \"$APP\" keeps";

fn folder(reborn: &Reborn) -> PathBuf {
    reborn.folder.0.join("card")
}

/// Puts this card in, with one file on it.
pub(super) fn put_card(reborn: &mut Reborn, id: &str) {
    let root = folder(reborn);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("take"), "sound").unwrap();
    let mount = about(File::open(&root).unwrap().as_fd(), c"")
        .unwrap()
        .mount;
    mounted(reborn, id, mount);
}

/// Reborn sees a card with this id and mount.
fn mounted(reborn: &mut Reborn, id: &str, mount: u64) {
    take_card(reborn);
    reborn.rt.model.platform.snapshot.storage.sd = SdCard::Unknown;
    let mut sources = reborn.rt.model.sources.clone();
    sources.push(Source {
        id: id.into(),
        kind: MediaSource::SdCard("CARD".into()),
        root: folder(reborn),
        online: true,
        mount: "card".into(),
        mount_id: Some(mount),
    });
    reborn.rt.model.apply(Event::SourceChanged(sources));
}

/// What Reborn sees when the card goes to the computer.
fn lend_card(reborn: &mut Reborn) {
    take_card(reborn);
    reborn.rt.model.platform.snapshot.storage.sd = SdCard::OnComputer;
}

/// Clock's manifest says so from now on.
pub(super) fn wants_card(reborn: &Reborn) {
    let file = reborn.folder.0.join("apps/clock/1.0-00000000/app.json");
    let manifest = fs::read_to_string(&file).unwrap();
    let named = manifest.replacen('{', r#"{"reads":"sd","#, 1);
    fs::write(file, named).unwrap();
}

/// What the app has seen.
fn seen(reborn: &Reborn) -> String {
    let file = reborn.folder.0.join("apps/state/clock/card");
    fs::read_to_string(file).unwrap_or_default()
}

fn times(reborn: &Reborn, line: &str) -> usize {
    seen(reborn).lines().filter(|l| *l == line).count()
}

fn until_seen(reborn: &mut Reborn, line: &str, count: usize) {
    reborn.until(line, |r| times(r, line) == count);
}

/// Clock runs this and holds the file on the card.
fn reading(body: &str) -> Reborn {
    let mut reborn = Reborn::new();
    reborn.install(false, body);
    wants_card(&reborn);
    put_card(&mut reborn, "uuid:one");
    reborn.launch();
    until_seen(&mut reborn, "held 1", 1);
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    reborn
}

/// It is there, on the screen, and was not asked to close.
fn stays(reborn: &mut Reborn) {
    for_a_while(reborn, LONGER);
    assert!(reborn.rt.apps.app_open());
    assert!(!reborn.told("CLOSE"));
    assert_eq!(reborn.rt.model.screen, Screen::AppRunning);
    assert_eq!(reborn.rt.ui.notice, "");
}

/// Passes until the app is over, and gives how long that took.
fn end(reborn: &mut Reborn) -> Duration {
    let start = Instant::now();
    reborn.until_over();
    let took = start.elapsed();
    assert!(reborn.told("CLOSE"), "it could not save");
    assert_eq!(reborn.rt.ui.notice, SAID);
    took
}

/// Whether this process has the file on the card open.
fn holds_a_file(reborn: &Reborn) -> bool {
    let card = folder(reborn);
    open_paths().iter().any(|path| path.starts_with(&card))
}

/// Whether any process has the file on the card open.
fn is_held(reborn: &Reborn) -> bool {
    let card = folder(reborn);
    let processes = fs::read_dir("/proc").unwrap().flatten();
    let files = processes.filter_map(|process| fs::read_dir(process.path().join("fd")).ok());
    let mut open = files.flatten().flatten();
    open.any(|file| fs::read_link(file.path()).is_ok_and(|path| path.starts_with(&card)))
}

#[test]
fn an_app_reads_the_card() {
    let mut reborn = reading(READS);
    let id = opaque_id("uuid:one");
    let expected = format!("card {id}\nfile take 5 sound\nheld 1\n");
    assert_eq!(seen(&reborn), expected);
    assert!(!holds_a_file(&reborn), "Reborn keeps it open");
    assert!(is_held(&reborn), "the app does not");
    stays(&mut reborn);
}

#[test]
fn an_app_whose_manifest_does_not_say_so_gets_nothing() {
    let mut reborn = Reborn::new();
    put_card(&mut reborn, "uuid:one");
    let tell = "echo \"${MOGRIX_FILES_FD-none}\" >\"$HOME/card\"";
    reborn.started(false, &format!("{tell}; exec \"$APP\" good"));
    until_seen(&mut reborn, "none", 1);
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    assert!(reborn.rt.apps.card_files().is_none());
    // Nor does it mind when the card goes.
    lend_card(&mut reborn);
    stays(&mut reborn);
}

#[test]
fn an_app_that_lets_go_stays_when_the_card_is_lent() {
    let mut reborn = reading(READS);
    lend_card(&mut reborn);
    until_seen(&mut reborn, "card_going", 1);
    stays(&mut reborn);
    assert_eq!(times(&reborn, "card_gone"), 0);
    // It comes back, mounted anew.
    put_card(&mut reborn, "uuid:one");
    until_seen(&mut reborn, "held 1", 2);
    assert_eq!(times(&reborn, "card_here"), 1);
}

#[test]
fn an_app_that_keeps_a_lent_card_is_closed() {
    let mut reborn = reading(KEEPS);
    lend_card(&mut reborn);
    let took = end(&mut reborn);
    assert!(took >= RELEASE && took < 2 * RELEASE, "it took {took:?}");
    assert_eq!(times(&reborn, "card_going"), 1);
}

#[test]
fn an_app_stays_when_the_card_is_pulled() {
    // Even one that never lets go: that card is gone all the same.
    let mut reborn = reading(KEEPS);
    take_card(&mut reborn);
    until_seen(&mut reborn, "card_gone", 1);
    stays(&mut reborn);
    assert_eq!(times(&reborn, "card_going"), 0);
    let first = format!("card {}", opaque_id("uuid:one"));
    let second = format!("card {}", opaque_id("uuid:two"));
    put_card(&mut reborn, "uuid:two");
    until_seen(&mut reborn, "held 1", 2);
    assert_eq!((times(&reborn, &first), times(&reborn, &second)), (1, 1));

    // Pulled and put in again between two looks: the old mount has gone.
    mounted(&mut reborn, "uuid:two", u64::MAX);
    until_seen(&mut reborn, "card_gone", 2);
    until_seen(&mut reborn, "card_here", 2);
    // Nothing is given of what is mounted there instead.
    until_seen(&mut reborn, "held 0", 1);
}

/// Apps rely on it, also those that were started without a card.
#[test]
fn every_card_that_comes_is_told_of() {
    let mut reborn = Reborn::new();
    reborn.install(false, READS);
    wants_card(&reborn);
    reborn.launch();
    until_seen(&mut reborn, "card none", 1);
    assert_eq!(times(&reborn, "card_here"), 0);
    for (n, goes) in [lend_card, take_card, lend_card].into_iter().enumerate() {
        put_card(&mut reborn, &format!("uuid:{n}"));
        until_seen(&mut reborn, "card_here", n + 1);
        until_seen(&mut reborn, "held 1", n + 1);
        goes(&mut reborn);
        let told = |r: &Reborn| times(r, "card_going") + times(r, "card_gone");
        reborn.until("the news", |r| told(r) == n + 1);
    }
    assert_eq!(times(&reborn, "card_going"), 2);
}

#[test]
fn an_app_with_nothing_open_need_not_let_go() {
    let mut reborn = Reborn::new();
    reborn.install(false, KEEPS);
    wants_card(&reborn);
    reborn.launch();
    until_seen(&mut reborn, "card none", 1);
    // A card with nothing on it.
    put_card(&mut reborn, "uuid:one");
    fs::remove_file(folder(&reborn).join("take")).unwrap();
    until_seen(&mut reborn, "held 0", 1);
    lend_card(&mut reborn);
    until_seen(&mut reborn, "card_going", 1);
    stays(&mut reborn);
}

#[test]
fn a_repair_waits_for_the_app_to_let_go() {
    let mut reborn = reading(READS);
    let asked = platform(&mut reborn);
    ask_platform(&mut reborn, PlatformTask::SdRepair);
    until_asked(&mut reborn, &asked, PlatformTask::SdRepair);
    assert!(!is_held(&reborn), "the file is still open");
    assert_eq!(times(&reborn, "card_going"), 1);
    // None if the app was so fast that the task did not have to wait.
    assert!(queued_lines(&reborn) <= 1, "the log is flooded");
    // Reborn's sources still have the card while it is repaired.
    stays(&mut reborn);
    assert_eq!(times(&reborn, "card_here"), 0);
    reborn.rt.model.platform.busy = None;
    until_seen(&mut reborn, "held 1", 2);
    assert_eq!(times(&reborn, "card_gone"), 0);
}

#[test]
fn a_repair_closes_an_app_that_keeps_the_card() {
    let mut reborn = reading(KEEPS);
    let asked = platform(&mut reborn);
    let start = Instant::now();
    ask_platform(&mut reborn, PlatformTask::SdRepair);
    until_asked(&mut reborn, &asked, PlatformTask::SdRepair);
    let took = start.elapsed();
    assert!(took >= RELEASE && took < 2 * RELEASE, "it took {took:?}");
    assert!(!reborn.rt.apps.app_open(), "the app is still there");
    assert!(reborn.told("CLOSE"), "it could not save");
    assert_eq!(reborn.rt.ui.notice, SAID);
    assert_eq!(queued_lines(&reborn), 1, "the log is flooded");
}

#[test]
fn an_app_that_starts_during_a_repair_has_no_card() {
    let mut reborn = Reborn::new();
    reborn.install(false, READS);
    wants_card(&reborn);
    put_card(&mut reborn, "uuid:one");
    reborn.rt.model.platform.busy = Some(PlatformTask::SdRepair);
    reborn.launch();
    until_seen(&mut reborn, "card none", 1);
    reborn.rt.model.platform.busy = None;
    until_seen(&mut reborn, "held 1", 1);
}

#[test]
fn a_task_for_the_internal_storage_does_not_concern_it() {
    let mut reborn = reading(KEEPS);
    let asked = platform(&mut reborn);
    let task = PlatformTask::InternalStorageSetup;
    ask_platform(&mut reborn, task);
    assert_eq!(asked.try_recv(), Ok(task));
    stays(&mut reborn);
    assert_eq!(times(&reborn, "card_going"), 0);
}

#[test]
fn a_card_that_hangs_holds_up_nothing() {
    let mut reborn = reading(READS);
    take_card(&mut reborn);
    until_seen(&mut reborn, "card_gone", 1);
    let files = |r: &Reborn, hangs| r.rt.apps.card_files().unwrap().hang(hangs);
    files(&reborn, true);
    put_card(&mut reborn, "uuid:one");
    until_seen(&mut reborn, "card_here", 1);
    reborn.a_while();
    assert_eq!(times(&reborn, "held 1"), 1, "it does not hang");
    // The main loop, the keys and the pictures go on.
    let start = Instant::now();
    for _ in 0..20 {
        reborn.pass();
    }
    assert!(start.elapsed() < LIMIT / 20, "it is waited for");
    let before = reborn.rt.apps.frame().to_vec();
    reborn.select();
    reborn.until("another picture", |r| r.rt.apps.frame() != before);
    assert!(reborn.told("KEY 1 1"));

    // It is let go of all the same, by closing the app.
    lend_card(&mut reborn);
    let start = Instant::now();
    reborn.pass();
    assert!(start.elapsed() < LIMIT / 20, "it is waited for");
    let took = end(&mut reborn);
    assert!(took < 2 * RELEASE, "it took {took:?}");
}

#[test]
fn the_main_loop_wakes_for_it() {
    let ready = |reborn: &Reborn| {
        let (_, fd) = reborn.rt.apps.wait(LIMIT, Instant::now());
        fd.is_some_and(|fd| readable([fd, fd], false).unwrap()[0])
    };
    // When it has let go.
    let mut reborn = reading(READS);
    reborn.a_while();
    assert!(!ready(&reborn), "it never rests");
    lend_card(&mut reborn);
    reborn.rt.apps_pass();
    let end = Instant::now() + LIMIT;
    // One that let go within that pass was heard in it, and wakes nothing.
    let waits = |reborn: &Reborn| reborn.rt.apps.wait(LIMIT, Instant::now()).0 < LIMIT;
    while waits(&reborn) && !ready(&reborn) {
        assert!(Instant::now() < end, "nothing wakes it");
        sleep(MS);
    }
    reborn.rt.apps_pass();
    assert!(!ready(&reborn), "it would never rest again");
    let (wait, _) = reborn.rt.apps.wait(LIMIT, Instant::now());
    assert_eq!(wait, LIMIT, "it still waits for the app");

    // And when its time is over.
    let mut reborn = reading(KEEPS);
    // Its last picture is not what is waited for.
    reborn.a_while();
    lend_card(&mut reborn);
    reborn.rt.apps_pass();
    let (wait, _) = reborn.rt.apps.wait(LIMIT, Instant::now());
    assert!(wait <= RELEASE && wait > RELEASE / 2, "{wait:?}");
}
