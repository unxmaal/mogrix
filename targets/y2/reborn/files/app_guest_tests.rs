//! The app with sound as the guest of Reborn's one owner of the output. A whole
//! `Runtime`, as in `sound_life_tests`. These start an app without the helpers
//! that wait for it, to look at what comes before the start.
use super::sound_life_tests::{Reborn, LIMIT, MS, SILENT, ZEROS};
use super::starting;
use super::tests::testapp;
use crate::*;
use reborn_core::AppsRequest;
use reborn_platform::sound::{Guest, Quiet};
use std::{
    os::unix::fs::{symlink, PermissionsExt},
    thread::sleep,
};

const OFF: &str = "Music stays paused while Clock is open";

/// Clock is this shell script, as `sound_life_tests` installs it. It leaves
/// `ran` in its folder. Again to change what Clock is.
fn install(reborn: &Reborn, sound: bool, body: &str) {
    let root = &reborn.rt.root;
    let release = root.join("apps/clock/1.0-00000000");
    fs::create_dir_all(release.join("bin")).unwrap();
    let mut manifest = json!({
        "schema": 1, "id": "clock", "name": "Clock", "version": "1.0",
        "build": "00000000", "abi": 1, "arch": std::env::consts::ARCH,
        "exec": "bin/run", "payload_size": 1,
        "payload_sha256": "0".repeat(64),
    });
    if sound {
        manifest["sound"] = json!(true);
    }
    fs::write(release.join("app.json"), manifest.to_string()).unwrap();
    let program = release.join("bin/run");
    let script = format!(
        "#!/bin/sh\nAPP='{}'\nDIE='{}'\necho >\"$HOME/ran\"\n{body}\n",
        testapp().display(),
        root.join("die").display()
    );
    {
        let _starting = starting();
        fs::write(&program, script).unwrap();
    }
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let current = root.join("apps/clock/current");
    if !current.exists() {
        symlink("1.0-00000000", current).unwrap();
    }
}

fn request(reborn: &mut Reborn, request: AppsRequest) {
    reborn.rt.effect(Effect::MogrixApps(request)).unwrap();
}

fn ask(reborn: &mut Reborn) {
    request(reborn, AppsRequest::Launch("clock".into()));
}

/// What Reborn does for a guest, then what we do for apps.
fn pass(reborn: &mut Reborn) {
    reborn.rt.sound_tick();
    reborn.pass();
}

fn a_while(reborn: &mut Reborn) {
    for _ in 0..50 {
        pass(reborn);
        sleep(2 * MS);
    }
}

fn until(reborn: &mut Reborn, what: &str, done: impl Fn(&Reborn) -> bool) {
    let end = Instant::now() + LIMIT;
    while !done(reborn) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        pass(reborn);
        sleep(MS);
    }
}

/// Whether the app's process has run.
fn ran(reborn: &Reborn) -> bool {
    reborn.rt.root.join("apps/state/clock/ran").exists()
}

#[test]
fn an_app_with_sound_is_the_guest() {
    let mut reborn = Reborn::new();
    install(&reborn, true, SILENT);
    let _starting = starting();
    ask(&mut reborn);
    until(&mut reborn, "the app", |r| r.rt.apps.has_sound());
    assert!(reborn.rt.listening.sound.taken(), "no guest");
    assert_eq!(reborn.rt.listening.sound.refusal().as_deref(), Some(OFF));
}

#[test]
fn an_app_without_sound_is_no_guest() {
    let mut reborn = Reborn::playing();
    install(&reborn, false, SILENT);
    {
        let _starting = starting();
        ask(&mut reborn);
        a_while(&mut reborn);
    }
    assert!(reborn.rt.apps.app_open());
    assert!(!reborn.rt.listening.sound.taken(), "it is a guest");
    assert_eq!(reborn.rt.model.playback, PlaybackState::Playing);
    request(&mut reborn, AppsRequest::Close);
    until(&mut reborn, "the end", |r| !r.rt.apps.app_open());

    // The same app with sound is one.
    install(&reborn, true, SILENT);
    let _starting = starting();
    ask(&mut reborn);
    until(&mut reborn, "the app", |r| r.rt.apps.has_sound());
    assert!(reborn.rt.listening.sound.taken(), "no guest");
}

#[test]
fn an_app_starts_only_once_it_is_admitted() {
    let mut reborn = Reborn::playing();
    install(&reborn, true, SILENT);
    let _starting = starting();
    ask(&mut reborn);
    assert!(reborn.rt.apps.app_open(), "while it waits");
    assert!(
        !reborn.rt.apps.has_sound(),
        "started before it was admitted"
    );
    assert_eq!(reborn.rt.model.playback, PlaybackState::Playing);
    assert_eq!(reborn.rt.ui.notice, "");

    // The installer takes it for open.
    let remove = AppsRequest::Remove {
        id: "clock".into(),
        state: false,
    };
    request(&mut reborn, remove);
    let end = Instant::now() + LIMIT;
    while reborn.rt.ui.notice.is_empty() {
        assert!(Instant::now() < end, "no word of the removal");
        reborn.rt.apps_pass();
        sleep(MS);
    }
    assert_eq!(reborn.rt.ui.notice, "Close the app first");
    assert!(!reborn.rt.apps.has_sound() && !ran(&reborn), "started");

    // A sleep is prepared: nobody is admitted, so nothing starts.
    reborn.rt.sleep_prepared = true;
    a_while(&mut reborn);
    assert!(
        !reborn.rt.apps.has_sound() && !ran(&reborn),
        "started asleep"
    );
    reborn.rt.sleep_prepared = false;

    // Admitted: the output is free, and the app comes in the pass after.
    reborn.rt.sound_tick();
    reborn.assert_paused("admitted");
    assert_eq!(reborn.speaker.open(), None);
    assert!(!reborn.rt.apps.has_sound(), "started by Reborn's pass");
    reborn.rt.apps_pass();
    assert!(reborn.rt.apps.has_sound(), "not started");
    assert_eq!(reborn.rt.ui.notice, "Music paused for Clock");
}

#[test]
fn an_app_admitted_before_a_sleep_starts_after_the_wake() {
    let mut reborn = Reborn::new();
    install(&reborn, true, SILENT);
    let _starting = starting();
    ask(&mut reborn);
    reborn.rt.sound_tick();
    // The sleep is prepared between Reborn's pass and ours.
    reborn.rt.sleep_prepared = true;
    reborn.rt.apps_pass();
    a_while(&mut reborn);
    assert!(
        !reborn.rt.apps.has_sound() && !ran(&reborn),
        "started asleep"
    );
    reborn.rt.sleep_prepared = false;
    until(&mut reborn, "the app", |r| r.rt.apps.has_sound());
}

#[test]
fn an_app_that_does_not_start_leaves() {
    let mut reborn = Reborn::playing();
    // It cannot have its folder.
    fs::write(reborn.rt.root.join("apps/state"), "in the way").unwrap();
    install(&reborn, true, SILENT);
    {
        let _starting = starting();
        ask(&mut reborn);
        assert!(
            reborn.rt.listening.sound.taken(),
            "it never asked for the sound"
        );
        until(&mut reborn, "the guest to go", |r| {
            !r.rt.listening.sound.taken()
        });
    }
    assert!(!reborn.rt.apps.app_open());
    assert_eq!(reborn.rt.ui.notice, "Clock did not start");
    reborn.until_music();
}

#[derive(Clone, Default)]
struct Stand(Arc<Mutex<usize>>);

impl Guest for Stand {
    fn admitted(&mut self, closed: Result<(), String>) {
        closed.unwrap();
        *self.0.lock().unwrap() += 1;
    }
    fn refusal(&self) -> String {
        "the stand-in".into()
    }
    fn sounding(&self, _: Instant) -> bool {
        false
    }
    fn last_sounded(&self) -> Option<Instant> {
        None
    }
    fn quiet(&mut self, _: Quiet) -> bool {
        false
    }
    fn output_changed(&mut self) {}
    fn release(&mut self) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn an_app_that_ends_leaves_once() {
    let mut reborn = Reborn::new();
    install(&reborn, true, ZEROS);
    {
        let _starting = starting();
        ask(&mut reborn);
        until(&mut reborn, "the app", |r| r.rt.apps.has_sound());
    }
    assert!(reborn.rt.listening.sound.taken(), "no guest");
    reborn.die();
    until(&mut reborn, "the end", |r| !r.rt.apps.app_open());

    // Another asks at once. A second `leave` would withdraw it.
    let stand = Stand::default();
    let entered = reborn.rt.listening.sound.enter(Box::new(stand.clone()));
    assert_eq!(entered, Ok(()), "the app has not left");
    a_while(&mut reborn);
    assert_eq!(*stand.0.lock().unwrap(), 1, "the next was withdrawn");
    let refusal = reborn.rt.listening.sound.refusal();
    assert_eq!(refusal.as_deref(), Some("the stand-in"));
}

#[test]
fn an_app_closed_before_it_is_admitted_never_starts() {
    let mut reborn = Reborn::playing();
    install(&reborn, true, SILENT);
    let _starting = starting();
    ask(&mut reborn);
    assert!(reborn.rt.apps.app_open(), "while it waits");
    assert!(
        !reborn.rt.apps.has_sound(),
        "started before it was admitted"
    );
    request(&mut reborn, AppsRequest::Close);
    assert!(!reborn.rt.apps.app_open(), "still open");
    assert!(
        !reborn.rt.listening.sound.taken(),
        "still asks for the sound"
    );
    a_while(&mut reborn);
    assert!(!reborn.rt.apps.has_sound() && !ran(&reborn), "it started");
    assert_eq!(reborn.rt.model.playback, PlaybackState::Playing);
    assert_eq!(reborn.rt.ui.notice, "");

    // It can be started again.
    ask(&mut reborn);
    until(&mut reborn, "the app", |r| r.rt.apps.has_sound());
}

/// Without the comments, and with one space for each gap.
fn code(source: &str) -> String {
    let lines = source.lines().map(|l| l.split("//").next().unwrap());
    let words = lines.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

/// What `rt.listening.sound` does for a guest, no hook of ours does beside it.
#[test]
fn reborn_alone_guards_the_output() {
    let files = [
        (
            "transport.rs",
            code(include_str!("runtime/transport.rs")),
            &[
                "music_refused",
                "apps.has_sound",
                "app_jack_changed",
                "apps.output_chosen",
            ][..],
        ),
        (
            "sleep.rs",
            code(include_str!("runtime/sleep.rs")),
            &["release_sound", "app_loses_headphones"][..],
        ),
        (
            "sleep_timer.rs",
            code(include_str!("sleep_timer.rs")),
            &["sleep_timer_quiets_app"][..],
        ),
        (
            "audio.rs",
            code(include_str!("runtime/audio.rs")),
            &["apps.sounding"][..],
        ),
        (
            "effects/platform.rs",
            code(include_str!("runtime/effects/platform.rs")),
            &["release_sound"][..],
        ),
        (
            "idle.rs",
            code(include_str!("runtime/idle.rs")),
            &["app_headset_hold"][..],
        ),
    ];
    for (file, source, hooks) in files {
        for hook in hooks {
            assert!(!source.contains(hook), "{file}: {hook}");
        }
    }
}
