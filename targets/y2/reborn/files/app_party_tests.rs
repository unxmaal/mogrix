//! Our party in Reborn's list: what it needs, and that sleep follows. The
//! installer's thread is held at the start of each job, so that it is really
//! under way while a test looks. No pass of the main loop runs meanwhile.
use super::sound_awake_tests::{asked_for_sleep, heard, in_the_dark, SILENCE};
use super::sound_life_tests::{Reborn, LIMIT, MS};
use super::starting;
use super::tests::Folder;
use crate::app_installer::{Installer, Moment, News, Places};
use crate::*;
use mogrix_apphost::testkit::{Builder, TestKey};
use reborn_core::PlatformTask;
use reborn_platform::party::Need;
use reborn_platform::power::AwakeReason;
use std::{
    cell::RefCell,
    fs,
    path::PathBuf,
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread::sleep,
};

thread_local! {
    /// The start lock, while the installer's thread works: it starts `openssl`.
    static HELD: RefCell<Option<MutexGuard<'static, ()>>> = const { RefCell::new(None) };
}

/// A player with our party, and an installer that stops before each job.
struct Bench {
    reborn: Reborn,
    there: Receiver<()>,
    go: Sender<()>,
    /// An app in storage, which is not installed.
    file: PathBuf,
    _storage: Folder,
}

impl Bench {
    fn new() -> Bench {
        let mut reborn = Reborn::new();
        let storage = Folder::new();
        fs::create_dir(storage.0.join("Apps")).unwrap();
        let file = storage.0.join("Apps/other.run");
        let public = storage.0.join("key.pub");
        {
            let _starting = starting();
            let key = TestKey::new().unwrap();
            let app = Builder::new().id("other").name("Other").version("1");
            let app = app.exec("bin/run").file("bin/run", b"#!/bin/sh\n");
            app.write(&key, &file).unwrap();
            fs::copy(key.public(), &public).unwrap();
        }
        let (arrived, there) = mpsc::channel();
        let (go, gate) = mpsc::channel();
        let gate = Mutex::new(gate);
        let root = reborn.rt.apps.root.clone();
        let mut places = Places::new(root, public, vec![storage.0.clone()]);
        places.watch = Some(Arc::new(move |moment| match moment {
            Moment::Start => {
                let _ = arrived.send(());
                let _ = gate.lock().unwrap().recv_timeout(LIMIT);
                HELD.set(Some(starting()));
            }
            Moment::End => HELD.set(None),
            Moment::Passed(_) => {}
        }));
        reborn.rt.apps.installer = Installer::new(places);
        // The party that is there already asks the installer from before.
        let party = reborn.rt.apps.party();
        reborn.rt.parties.add(Box::new(party));
        Bench {
            reborn,
            there,
            go,
            file,
            _storage: storage,
        }
    }

    fn installer(&mut self) -> &mut Installer {
        &mut self.reborn.rt.apps.installer
    }

    /// Waits until the installer's thread has a job and stands still.
    fn held(&self) {
        self.there.recv_timeout(LIMIT).expect("no job came");
    }

    fn install(&mut self) {
        let file = self.file.clone();
        self.installer().install(file).unwrap();
        self.held();
    }

    /// Lets the job go on, and takes its news, which must be good.
    fn finish(&mut self) {
        // Nothing waits here for a job that has been let go on already.
        let _ = self.go.send(());
        let end = Instant::now() + LIMIT;
        while !self.installer().idle() {
            assert!(Instant::now() < end, "the job did not end");
            for news in self.installer().news() {
                let bad = matches!(news, News::Failed { .. } | News::NotRemoved { .. });
                assert!(!bad, "the job failed");
            }
            sleep(MS);
        }
    }

    fn needs(&self) -> Vec<Need> {
        self.reborn.rt.parties.needs(Instant::now()).collect()
    }

    /// No pass would sleep, and no timer waits for it.
    fn assert_held_awake(&mut self) {
        in_the_dark(&mut self.reborn, Runtime::automatic_sleep_tick);
        assert!(!asked_for_sleep(&mut self.reborn), "sleep is requested");
        assert_eq!(self.reborn.rt.dark_timers().next(), None, "a sleep timer");
    }
}

fn busy() -> Vec<Need> {
    vec![Need::open(AwakeReason::Busy)]
}

#[test]
fn an_install_keeps_the_player_awake() {
    let mut bench = Bench::new();
    // Looking for files is none of it.
    bench.installer().look();
    bench.held();
    assert_eq!(bench.needs(), []);
    bench.finish();

    bench.install();
    assert_eq!(bench.needs(), busy());
    assert!(!bench.reborn.rt.parties.audible(Instant::now()));
    bench.assert_held_awake();
    // The minute to sleep begins after it.
    let attempt = bench.reborn.rt.sleep_attempt.expect("no word of it");
    assert!(attempt.elapsed() < LIMIT);
    bench.finish();
    assert_eq!(bench.needs(), []);
}

#[test]
fn the_sleep_page_names_an_install() {
    let mut bench = Bench::new();
    let rt = &mut bench.reborn.rt;
    rt.model.screen = Screen::Battery;
    rt.model.navigation.filter = reborn_ui::SLEEP.into();
    bench.install();
    bench.reborn.rt.fill_sleep_page(Default::default);
    assert_eq!(bench.reborn.rt.ui.kept_awake_by, Some("busy"));
    bench.finish();
    bench.reborn.rt.fill_sleep_page(Default::default);
    assert_eq!(bench.reborn.rt.ui.kept_awake_by, None);
}

#[test]
fn a_removal_keeps_the_player_awake() {
    let mut bench = Bench::new();
    bench.install();
    bench.finish();
    bench.installer().remove("other".into(), false).unwrap();
    bench.held();
    assert_eq!(bench.needs(), busy());
    bench.assert_held_awake();
    bench.finish();
    assert_eq!(bench.needs(), []);
}

#[test]
fn an_install_refuses_an_asked_sleep() {
    let mut bench = Bench::new();
    bench.install();
    let refused = bench.reborn.rt.prepare_sleep().map(drop);
    assert_eq!(refused, Err("sleep_preparation_busy".into()));
    bench.finish();
    bench.reborn.rt.prepare_sleep().unwrap();
}

#[test]
fn sleep_comes_after_an_install() {
    let mut bench = Bench::new();
    bench.install();
    bench.assert_held_awake();
    // In the dark no pass reads the news: the need ends without that.
    bench.go.send(()).unwrap();
    let end = Instant::now() + LIMIT;
    while !bench.needs().is_empty() {
        assert!(Instant::now() < end, "it is needed for ever");
        sleep(MS);
    }
    assert!(bench.installer().installing().is_some());
    assert!(bench.reborn.rt.dark_timers().next().is_some(), "no timer");
    in_the_dark(&mut bench.reborn, Runtime::automatic_sleep_tick);
    assert!(
        asked_for_sleep(&mut bench.reborn),
        "it keeps the player awake"
    );
    bench.finish();
}

#[test]
fn a_heard_app_is_a_party_that_wants_wifi() {
    let mut reborn = heard();
    let playing = Need {
        keep_wifi: true,
        ..Need::open(AwakeReason::Playing)
    };
    let heard_now = |reborn: &Reborn| {
        let now = Instant::now();
        let parties = &reborn.rt.parties;
        let wanted = parties.needs(now).any(|need| need == playing);
        assert_eq!(parties.audible(now), wanted);
        assert_eq!(reborn.rt.apps.sounding(), wanted, "not the same answer");
        wanted
    };
    assert!(heard_now(&reborn), "not heard");
    reborn.rt.apps.set_later(SILENCE);
    assert!(!heard_now(&reborn), "heard in silence");
    reborn.rt.apps.set_later(Duration::ZERO);
    assert!(heard_now(&reborn), "not heard again");
    // Stopped for sleep, and after a key it is heard again.
    // There is no platform to ask, which is found out last.
    reborn.rt.apps.set_later(SILENCE);
    let _ = reborn.rt.on_platform(PlatformTask::SleepRequest);
    reborn.rt.effect(Effect::ScreenWake).unwrap();
    reborn.rt.apps.set_later(Duration::ZERO);
    assert!(!heard_now(&reborn), "heard when stopped");
    reborn.select();
    reborn.until("the app again", |r| r.rt.apps.sounding());
    assert!(heard_now(&reborn), "not heard after a key");
    reborn.rt.apps.close(Instant::now());
    assert!(!heard_now(&reborn), "heard while closing");
}

#[test]
fn sleep_comes_after_an_app_falls_silent() {
    let mut reborn = heard();
    // Bluetooth headphones would hold it off, as in a pause of music.
    reborn.rt.model.output = AudioOutput::Wired;
    in_the_dark(&mut reborn, Runtime::automatic_sleep_tick);
    assert!(!asked_for_sleep(&mut reborn), "sleep is requested");
    assert_eq!(reborn.rt.dark_timers().next(), None, "a sleep timer");

    reborn.rt.apps.set_later(SILENCE);
    assert!(reborn.rt.dark_timers().next().is_some(), "no timer");
    in_the_dark(&mut reborn, Runtime::automatic_sleep_tick);
    assert!(asked_for_sleep(&mut reborn), "it keeps the player awake");
}
