//! Apps that are started with a document. A whole `Runtime`, whose Internal
//! Storage and card are folders of the test. Build `mogrix-testapp` first:
//! `cargo build -p mogrix-apphost --bins`.
use super::app_journey_tests::open_paths;
use super::sound_life_tests::{Reborn, LIMIT, MS};
use super::starting;
use super::tests::testapp;
use crate::app_documents::{Handed, Origin, Place};
use mogrix_apphost::spawn::Document;
use mogrix_apphost::sys::readable;
use reborn_core::{
    Action, AppsRequest, Effect, Event, MediaSource, PlatformTask, PlaybackState, Screen, Source,
};
use reborn_platform::client::Client;
use std::{
    fs::{self, File},
    os::unix::fs::{symlink, PermissionsExt},
    path::PathBuf,
    sync::{
        mpsc::{sync_channel, Receiver},
        Arc,
    },
    thread::sleep,
    time::{Duration, Instant},
};

const INTERNAL: &str = "storage";
const CARD: &str = "card";
/// The test app, which first reads its document as a reader does.
const READER: &str = "cat \"/dev/fd/$MOGRIX_DOCUMENT_FD\" >\"$HOME/document\"; exec \"$APP\" good";
const NO_DOCUMENT: &str = "exec \"$APP\" good";
/// Reads its document and never answers.
const FROZEN: &str =
    "cat \"/dev/fd/$MOGRIX_DOCUMENT_FD\" >\"$HOME/document\"; exec \"$APP\" freeze";

fn source(id: &str, kind: MediaSource, mount: &str, mount_id: u64) -> Source {
    Source {
        id: id.into(),
        kind,
        root: mount.into(),
        online: true,
        mount: mount.into(),
        mount_id: Some(mount_id),
    }
}

/// What Reborn makes of its sources once the card is lent, about to be, or gone.
fn take_card(reborn: &mut Reborn) {
    let internal = source("internal", MediaSource::Internal, "/media/internal", 40);
    let event = Event::SourceChanged(vec![internal]);
    reborn.rt.model.apply(event);
}

/// Puts a card in, mounted as this.
fn put_card(reborn: &mut Reborn, mount: u64) {
    take_card(reborn);
    let card = MediaSource::SdCard("CARD".into());
    let mut sources = reborn.rt.model.sources.clone();
    sources.push(source("uuid:CARD", card, "/media/sd", mount));
    reborn.rt.model.apply(Event::SourceChanged(sources));
}

/// Clock runs this and opens books.
fn install(reborn: &Reborn, opens: bool, sound: bool, body: &str) {
    let release = reborn.folder.0.join("apps/clock/1.0-00000000");
    fs::create_dir_all(release.join("bin")).unwrap();
    let mut manifest = serde_json::json!({
        "schema": 1, "id": "clock", "name": "Clock", "version": "1.0",
        "build": "00000000", "abi": 1, "arch": std::env::consts::ARCH,
        "exec": "bin/run", "payload_size": 1,
        "payload_sha256": "0".repeat(64),
    });
    if sound {
        manifest["sound"] = serde_json::json!(true);
    }
    if opens {
        manifest["opens"] = serde_json::json!({"folder": "Books", "types": ["epub", "txt"]});
    }
    fs::write(release.join("app.json"), manifest.to_string()).unwrap();
    let program = release.join("bin/run");
    let script = format!("#!/bin/sh\nAPP='{}'\n{body}\n", testapp().display());
    {
        let _starting = starting();
        fs::write(&program, script).unwrap();
    }
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let current = reborn.folder.0.join("apps/clock/current");
    if !current.exists() {
        symlink("1.0-00000000", current).unwrap();
    }
}

/// With a card in it, and these books: the storage and the name of each.
fn with_books(mut reborn: Reborn, books: &[(&str, &str)]) -> Reborn {
    let storage = [INTERNAL, CARD].map(|name| reborn.folder.0.join(name));
    for folder in &storage {
        fs::create_dir_all(folder.join("Books")).unwrap();
    }
    reborn.rt.apps.installer.set_storage(storage.to_vec());
    put_card(&mut reborn, 41);
    for (storage, name) in books {
        put(&reborn, storage, name);
    }
    reborn
}

fn path(reborn: &Reborn, storage: &str, name: &str) -> PathBuf {
    reborn.folder.0.join(storage).join("Books").join(name)
}

/// A book with its own name in it.
fn put(reborn: &Reborn, storage: &str, name: &str) {
    fs::write(path(reborn, storage, name), name).unwrap();
}

fn request(reborn: &mut Reborn, request: AppsRequest) {
    let _starting = starting();
    reborn.rt.effect(Effect::Apps(request)).unwrap();
}

fn labels(reborn: &Reborn) -> Vec<String> {
    let rows = reborn.rt.ui.rows(&reborn.rt.model, &[]).into_iter();
    rows.map(|row| row.label).collect()
}

fn listed(reborn: &Reborn) -> bool {
    reborn.rt.ui.apps.listed_app(&reborn.rt.model) == Some("clock")
}

/// Clock's list, as Select on its row opens it.
fn open_list(reborn: &mut Reborn, expected: &[&str]) {
    request(reborn, AppsRequest::Launch("clock".into()));
    assert!(listed(reborn), "no list: {}", reborn.rt.ui.notice);
    until_labels(reborn, expected);
}

fn until_labels(reborn: &mut Reborn, expected: &[&str]) {
    reborn.until("the documents", |r| labels(r) == expected);
}

fn select(reborn: &mut Reborn, label: &str) {
    let at = labels(reborn).iter().position(|l| l == label);
    reborn.rt.model.navigation.focus = at.expect(label);
    // For a moment after the row in focus has gone, no press counts.
    let rt = &mut reborn.rt;
    let end = Instant::now() + LIMIT;
    let effect = loop {
        match rt.ui.model_action(&mut rt.model, Action::Select) {
            Effect::None => assert!(Instant::now() < end, "Select does nothing"),
            effect => break effect,
        }
        sleep(MS);
    };
    rt.effect(effect).unwrap();
}

fn read(reborn: &Reborn) -> String {
    let file = reborn.folder.0.join("apps/state/clock/document");
    fs::read_to_string(file).unwrap_or_default()
}

/// Clock reads this book and has shown a picture.
fn reading(reborn: &mut Reborn, label: &str, name: &str) {
    let _ = fs::remove_file(reborn.folder.0.join("apps/state/clock/document"));
    select(reborn, label);
    {
        let _starting = starting();
        reborn.until("the start", |r| r.rt.apps.running.is_some());
    }
    reborn.until("the reader", |r| read(r) == name);
}

/// As `reading`, with one book, from this storage.
fn reads_from(storage: &str, body: &str) -> Reborn {
    let mut reborn = with_books(Reborn::new(), &[(storage, "Dune.epub")]);
    install(&reborn, true, false, body);
    open_list(&mut reborn, &["Dune"]);
    reading(&mut reborn, "Dune", "Dune.epub");
    reborn
}

/// Whether this process has one of the test's documents open.
fn holds_a_document(reborn: &Reborn) -> bool {
    let books = [INTERNAL, CARD].map(|storage| path(reborn, storage, ""));
    let open = open_paths();
    open.iter().any(|p| books.iter().any(|b| p.starts_with(b)))
}

/// Passes for this long.
fn for_a_while(reborn: &mut Reborn, time: Duration) {
    let end = Instant::now() + time;
    while Instant::now() < end {
        reborn.pass();
        sleep(MS);
    }
}

#[test]
fn an_app_that_opens_documents_lists_them() {
    let mut reborn = with_books(
        Reborn::new(),
        &[
            (INTERNAL, "Emma.epub"),
            (CARD, "Dune.txt"),
            (CARD, "cover.jpg"),
        ],
    );
    install(&reborn, true, false, READER);
    open_list(&mut reborn, &["Dune", "Emma"]);
    assert_eq!(reborn.rt.model.screen, Screen::Apps);
    assert!(!reborn.rt.apps.app_open(), "it has started");
    assert_eq!(reborn.rt.ui.notice, "");
    // It is still an app that can be removed.
    assert!(reborn.rt.apps.installer.app_starts("clock"));

    // One that opens none starts at once.
    install(&reborn, false, false, NO_DOCUMENT);
    request(&mut reborn, AppsRequest::Launch("clock".into()));
    assert!(reborn.rt.apps.app_open());
}

#[test]
fn the_picked_document_is_read_and_the_list_is_there_again() {
    let mut reborn = with_books(
        Reborn::new(),
        &[(INTERNAL, "Dune.epub"), (CARD, "Emma.epub")],
    );
    install(&reborn, true, false, READER);
    open_list(&mut reborn, &["Dune", "Emma"]);
    reading(&mut reborn, "Emma", "Emma.epub");
    assert_eq!(reborn.rt.model.screen, Screen::AppRunning);
    assert!(!holds_a_document(&reborn), "Reborn keeps it open");

    put(&reborn, INTERNAL, "Atlas.epub");
    request(&mut reborn, AppsRequest::Close);
    reborn.until_over();
    assert_eq!(reborn.rt.ui.notice, "");
    until_labels(&mut reborn, &["Atlas", "Dune", "Emma"]);
    assert_eq!(reborn.rt.model.navigation.focus, 2, "not on the same book");
    assert!(!holds_a_document(&reborn));
    reading(&mut reborn, "Dune", "Dune.epub");
}

#[test]
fn a_document_that_has_gone_starts_nothing() {
    let mut reborn = with_books(
        Reborn::new(),
        &[(INTERNAL, "Dune.epub"), (INTERNAL, "Emma.epub")],
    );
    install(&reborn, true, false, READER);
    open_list(&mut reborn, &["Dune", "Emma"]);
    fs::remove_file(path(&reborn, INTERNAL, "Dune.epub")).unwrap();
    select(&mut reborn, "Dune");
    until_labels(&mut reborn, &["Emma"]);
    assert_eq!(reborn.rt.ui.notice, "That file is no longer there");
    assert!(!reborn.rt.apps.app_open());
    assert!(listed(&reborn));

    // One that is there and cannot be read.
    let emma = path(&reborn, INTERNAL, "Emma.epub");
    fs::set_permissions(&emma, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(File::open(&emma).is_err(), "not to be run as root");
    select(&mut reborn, "Emma");
    reborn.until("a word", |r| r.rt.ui.notice == "Couldn't open that file");
    assert!(!reborn.rt.apps.app_open());
}

#[test]
fn an_app_with_sound_has_its_document_once_it_is_let_in() {
    let mut reborn = with_books(Reborn::playing(), &[(CARD, "Dune.epub")]);
    install(&reborn, true, true, READER);
    open_list(&mut reborn, &["Dune"]);
    assert_eq!(reborn.rt.model.playback, PlaybackState::Playing);
    assert!(!reborn.rt.listening.sound.taken(), "a list has no sound");
    reading(&mut reborn, "Dune", "Dune.epub");
    assert!(reborn.rt.apps.has_sound());
    assert_eq!(reborn.rt.ui.notice, "Music paused for Clock");
    assert!(!holds_a_document(&reborn), "Reborn keeps it open");
}

#[test]
fn a_document_of_another_type_is_not_handed_over() {
    let mut reborn = with_books(Reborn::new(), &[(INTERNAL, "Dune.jpg")]);
    install(&reborn, true, false, READER);
    let document = Document {
        name: "Dune.jpg".into(),
        file: Arc::new(File::open(path(&reborn, INTERNAL, "Dune.jpg")).unwrap()),
    };
    let origin = Origin::new(Place::Internal, &reborn.rt.model);
    reborn
        .rt
        .launch_app("clock", Some(Handed { document, origin }));
    assert_eq!(reborn.rt.ui.notice, "Clock did not start");
    assert!(!reborn.rt.apps.app_open());
    assert!(!holds_a_document(&reborn));
}

#[test]
fn a_storage_that_hangs_holds_up_nothing() {
    let mut reborn = with_books(Reborn::new(), &[(CARD, "Dune.epub")]);
    install(&reborn, true, false, READER);
    let storage = reborn.rt.apps.documents.storage();
    let hanging = storage.hang();
    let start = Instant::now();
    for _ in 0..5 {
        request(&mut reborn, AppsRequest::Launch("clock".into()));
        reborn.pass();
        let rt = &mut reborn.rt;
        rt.ui.model_action(&mut rt.model, Action::Back);
        assert!(!listed(&reborn));
    }
    assert!(start.elapsed() < LIMIT / 5, "it is waited for");
    request(&mut reborn, AppsRequest::Launch("clock".into()));
    drop(hanging);
    until_labels(&mut reborn, &["Dune"]);
    assert_eq!(reborn.rt.apps.documents.threads, 1);

    // Picked, and left before it could be opened: nothing starts.
    let hanging = storage.hang();
    select(&mut reborn, "Dune");
    reborn.a_while();
    let rt = &mut reborn.rt;
    rt.ui.model_action(&mut rt.model, Action::Back);
    drop(hanging);
    reborn.a_while();
    assert!(!reborn.rt.apps.app_open());
    assert!(!holds_a_document(&reborn));
}

#[test]
fn an_answer_wakes_the_main_loop() {
    let mut reborn = with_books(Reborn::new(), &[(INTERNAL, "Dune.epub")]);
    install(&reborn, true, false, READER);
    request(&mut reborn, AppsRequest::Launch("clock".into()));
    // Asks for the list, and nothing else.
    reborn.rt.apps_pass();
    let ready = |reborn: &Reborn| {
        let (_, fd) = reborn.rt.apps.wait(Duration::ZERO, Instant::now());
        fd.is_some_and(|fd| readable([fd, fd], false).unwrap()[0])
    };
    let end = Instant::now() + LIMIT;
    while !ready(&reborn) {
        assert!(Instant::now() < end, "nothing wakes it");
        sleep(MS);
    }
    reborn.rt.apps_pass();
    assert_eq!(labels(&reborn), ["Dune"]);
    assert!(!ready(&reborn), "it would never rest again");
}
