//! What Reborn's main loop does with a running app, through the functions its
//! hooks call. A closure stands in for the renderer. Build `mogrix-testapp`
//! first: `cargo build -p mogrix-apphost --bins`.
//!
//! `after` is the main loop's clock, counted from the start; the waits for the
//! app's process are real and have a deadline.
use super::tests::{starting, Folder, Player};
use super::{keep_app_screen, Paint, FRAME_GAP};
use mogrix_apphost::sys::readable;
use reborn_core::{AppModel, AppsRequest, Modal, Screen};
use reborn_observability::Observer;
use reborn_ui::keyboard::{Keyboard, Purpose};
use reborn_ui::{Alert, Ui};
use std::{
    thread::sleep,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(10);
const MS: Duration = Duration::from_millis(1);
const QUARTER: Duration = Duration::from_millis(250);

/// The main loop, as far as apps are concerned.
struct Loop {
    player: Player,
    log: Observer,
    _logs: Folder,
    clock: Duration,
    /// What the renderer was given, and how often it was told to forget it.
    uploads: Vec<Vec<u8>>,
    forgets: usize,
    renderer_fails: bool,
}

impl Loop {
    fn new() -> Loop {
        let logs = Folder::new();
        Loop {
            player: Player::new(),
            log: Observer::new(&logs.0).unwrap(),
            _logs: logs,
            clock: Duration::ZERO,
            uploads: Vec::new(),
            forgets: 0,
            renderer_fails: false,
        }
    }

    /// The test app in this mode, installed as Clock and asked for.
    fn launched(mode: &str) -> Loop {
        let mut main = Loop::new();
        main.player.install("clock", "Clock", mode);
        main.request(AppsRequest::Launch("clock".into()));
        main
    }

    /// The same, once its first picture has been uploaded.
    fn playing() -> Loop {
        let mut main = Loop::launched("good");
        main.until("the first picture", |main| main.uploads.len() == 1);
        main
    }

    fn request(&mut self, request: AppsRequest) {
        let _starting = starting();
        let p = &mut self.player;
        let now = p.start + self.clock;
        p.apps
            .request(&mut p.ui, &mut p.model, request, now, &self.log);
    }

    /// One pass, `FRAME_GAP` after the last. Returns whether to draw again.
    fn pass(&mut self) -> bool {
        self.pass_after(FRAME_GAP)
    }

    fn pass_after(&mut self, time: Duration) -> bool {
        self.clock += time;
        let (uploads, forgets) = (&mut self.uploads, &mut self.forgets);
        let fails = self.renderer_fails;
        let mut paint = |picture: Option<&[u8]>| {
            match picture {
                Some(rgba) => uploads.push(rgba.to_vec()),
                None => *forgets += 1,
            }
            if fails {
                Err("no memory".to_owned())
            } else {
                Ok(())
            }
        };
        let p = &mut self.player;
        let now = p.start + self.clock;
        let paint: Paint = &mut paint;
        p.apps
            .pass(&mut p.ui, &mut p.model, now, Some(paint), &self.log)
    }

    /// Passes until then. The clock moves only when the next picture has to wait
    /// for it, so that no time limit of the app's is reached.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Loop) -> bool) {
        let end = Instant::now() + LIMIT;
        self.pass();
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            sleep(2 * MS);
            let now = self.player.start + self.clock;
            let rest = self.player.apps.wait(FRAME_GAP, now);
            self.pass_after(if rest.1.is_some() {
                Duration::ZERO
            } else {
                rest.0
            });
        }
    }

    fn until_told(&mut self, line: &str) {
        self.until(line, |main| main.told(line));
    }

    fn told(&self, line: &str) -> bool {
        self.player.state("messages").lines().any(|l| l == line)
    }

    fn until_over(&mut self) {
        self.until("the end", |main| !main.running());
    }

    fn running(&self) -> bool {
        self.player.apps.running.is_some()
    }

    /// A click of the wheel, for which the test app draws a new picture.
    fn click(&mut self) {
        let now = self.player.start + self.clock;
        let running = self.player.apps.running.as_mut().unwrap();
        running.session.send_wheel(1, now);
    }

    /// The app's news is there to be read, within the limit.
    fn news(&self) -> bool {
        let fd = self.player.apps.running.as_ref().unwrap().session.fd();
        let end = Instant::now() + LIMIT;
        while !readable([fd, fd], false).unwrap()[0] {
            if Instant::now() >= end {
                return false;
            }
            sleep(MS);
        }
        true
    }

    fn installed(&self) -> Vec<&str> {
        let list = &self.player.ui.apps.list;
        list.iter().map(|app| app.name.as_str()).collect()
    }

    /// This event's lines in Reborn's log, with their fields.
    fn logged(&self, event: &str) -> Vec<String> {
        let events = self.log.events(100, None, None, None);
        events
            .into_iter()
            .filter(|e| e.event == event)
            .map(|e| format!("{} {}", e.message, e.fields))
            .collect()
    }
}

#[test]
fn apps_effect_reaches_the_manager() {
    let mut main = Loop::playing();
    main.request(AppsRequest::Close);
    main.until_over();
    assert_eq!(main.player.state("counter"), "1", "it was asked to close");

    main.player.install("other", "Other", "good");
    main.request(AppsRequest::Refresh);
    main.pass();
    assert_eq!(main.installed(), ["Clock", "Other"]);
}

#[test]
fn a_launch_shows_the_app_screen() {
    let mut main = Loop::launched("good");
    assert_eq!(main.player.model.screen, Screen::AppRunning);
    assert_eq!(main.player.ui.apps.running.as_deref(), Some("Clock"));
    main.until("the first picture", |main| main.uploads.len() == 1);
    assert!(main.player.ui.apps.has_frame);
    assert_eq!(main.player.model.screen, Screen::AppRunning);
    // Were it closed by a pass, it would be told before this.
    main.click();
    main.until_told("WHEEL 1");
    assert!(!main.told("CLOSE"));
}

#[test]
fn a_failed_launch_stays_on_apps_and_says_why() {
    let mut main = Loop::new();
    main.player.install("clock", "Clock", "good");
    std::fs::write(main.player.folder.0.join("state"), "in the way").unwrap();
    main.request(AppsRequest::Launch("clock".into()));
    assert_eq!(main.player.model.screen, Screen::Apps);
    assert_eq!(main.player.ui.notice, "Clock did not start");
    let logged = main.logged("app_not_started");
    assert_eq!(logged.len(), 1);
    // The reason the screen leaves out.
    assert!(logged[0].contains("(os error "), "{logged:?}");

    // A bad end is logged with its reason, a good one is not.
    for (mode, reasons) in [("crash", vec!["Killed(6)"]), ("report", vec![])] {
        let mut main = Loop::launched(mode);
        main.until_over();
        let logged = main.logged("app_ended");
        assert_eq!(logged.len(), reasons.len(), "{mode}: {logged:?}");
        for (line, reason) in logged.iter().zip(reasons) {
            assert!(line.contains(reason), "{line}");
        }
    }
}

#[test]
fn an_app_closed_because_nobody_used_it_is_logged() {
    let limit = Duration::from_secs(5 * 60);
    let mut main = Loop::playing();
    main.pass_after(limit);
    main.until_over();
    let logged = main.logged("app_ended");
    assert_eq!(logged.len(), 1, "{logged:?}");
    let why = "Clock: closed after 5 minutes without use, Exited(0)";
    assert!(logged[0].contains(why), "{logged:?}");
    assert_eq!(main.player.ui.notice, "", "nothing on the screen");
}

#[test]
fn upload_happens_only_for_a_new_frame() {
    let mut main = Loop::playing();
    assert_eq!(main.uploads[0], main.player.apps.frame());
    for _ in 0..20 {
        assert!(!main.pass(), "nothing new to draw");
        sleep(MS);
    }
    assert_eq!(main.uploads.len(), 1);

    main.click();
    main.until("the second picture", |main| main.uploads.len() == 2);
    assert_ne!(main.uploads[0], main.uploads[1]);
    assert_eq!(main.forgets, 0);

    // The picture goes with the app.
    main.request(AppsRequest::Close);
    main.until_over();
    assert_eq!((main.uploads.len(), main.forgets), (2, 1));

    // On another screen the texture may be a film's: hands off.
    let mut main = Loop::playing();
    main.click();
    assert!(main.news());
    main.player.model.screen = Screen::NowPlaying;
    main.player.ui.video.width = 480;
    main.until_over();
    assert_eq!((main.uploads.len(), main.forgets), (1, 0));
}

#[test]
fn upload_failure_closes_the_app() {
    let mut main = Loop::launched("good");
    main.renderer_fails = true;
    main.until("the first picture", |main| main.uploads.len() == 1);
    main.player.apps.picture_lost();
    main.until_over();
    assert_eq!(main.uploads.len(), 1, "tried once");
    assert_eq!(main.player.state("counter"), "1", "it could save");
    assert_eq!(main.player.model.screen, Screen::Apps);
    let logged = main.logged("app_picture");
    assert!(
        logged.len() == 1 && logged[0].contains("no memory"),
        "{logged:?}"
    );
}

#[test]
fn picture_returns_after_graphics_are_recreated() {
    let mut main = Loop::playing();
    main.player.apps.picture_lost();
    assert!(main.pass(), "it has to be drawn again");
    assert_eq!(main.uploads.len(), 2);
    assert_eq!(main.uploads[0], main.uploads[1]);
    main.pass();
    assert_eq!(main.uploads.len(), 2, "once is enough");

    // Without a picture there is nothing to give back.
    let mut main = Loop::launched("good");
    main.player.apps.picture_lost();
    main.pass_after(Duration::ZERO);
    assert!(main.uploads.iter().all(|picture| !picture.is_empty()));
}

#[test]
fn app_socket_wakes_the_loop() {
    let mut main = Loop::playing();
    main.pass();
    main.click();
    let now = main.player.start + main.clock;
    let (interval, fd) = main.player.apps.wait(QUARTER, now);
    let fd = fd.expect("the app's socket");
    assert_eq!(interval, QUARTER);
    let end = Instant::now() + LIMIT;
    while !readable([fd, fd], false).unwrap()[0] {
        assert!(Instant::now() < end, "its picture did not wake the loop");
        sleep(MS);
    }
    // Read, it is quiet again, or the loop would spin.
    main.until("the second picture", |main| main.uploads.len() == 2);
    main.pass();
    let now = main.player.start + main.clock;
    let fd = main.player.apps.wait(QUARTER, now).1.unwrap();
    assert!(!readable([fd, fd], false).unwrap()[0]);
}

#[test]
fn installed_apps_show_after_start() {
    let mut main = Loop::new();
    main.player.install("clock", "Clock", "good");
    let p = &mut main.player;
    p.model.screen = Screen::Home;
    let last = p.ui.rows(&p.model, &[]).len() - 1;
    p.model.navigation.focus = last;
    assert!(main.pass(), "Home has a new row");
    assert_eq!(main.installed(), ["Clock"]);
    let p = &main.player;
    let rows = p.ui.rows(&p.model, &[]);
    assert_eq!(rows.iter().filter(|row| row.key == "apps").count(), 1);
    // Settings was in focus and still is.
    assert_eq!(rows[p.model.navigation.focus].key, "settings");
}

#[test]
fn the_refresh_flag_is_taken_once() {
    let mut main = Loop::new();
    main.pass();
    main.player.install("clock", "Clock", "report");
    main.pass();
    assert_eq!(main.installed(), [""; 0], "nobody asked");
    main.player.ui.apps.refresh_wanted = true;
    assert!(main.pass());
    assert!(!main.player.ui.apps.refresh_wanted);
    assert_eq!(main.installed(), ["Clock"]);
    main.player.ui.apps.refresh_wanted = true;
    assert!(!main.pass(), "the same list is not drawn again");
    main.player.install("other", "Other", "good");
    main.pass();
    assert_eq!(main.installed(), ["Clock"]);

    // Back from an app counts as a visit.
    main.request(AppsRequest::Launch("clock".into()));
    main.until_over();
    assert_eq!(main.installed(), ["Clock", "Other"]);
}

#[test]
fn apps_effect_works_while_audio_is_starting() {
    // Past the check that refuses everything else meanwhile.
    let source = include_str!("runtime/effects.rs");
    let run = source.split("fn run_effect").nth(1).unwrap();
    let straight = run.split("return self.effect_inner(e);").next().unwrap();
    assert!(straight.contains("| Effect::MogrixApps(_)"));

    // A start that fails puts the old model back, but the app has started.
    let mut main = Loop::new();
    main.player.install("clock", "Clock", "good");
    let mut before = main.player.model.clone();
    main.request(AppsRequest::Launch("clock".into()));
    keep_app_screen(&mut main.player.model, &mut before);
    main.player.model = before;
    main.until("the first picture", |main| main.uploads.len() == 1);
    assert_eq!(main.player.model.screen, Screen::AppRunning);

    // Or it has ended, and its screen must not come back.
    let mut before = main.player.model.clone();
    main.request(AppsRequest::Close);
    main.until_over();
    keep_app_screen(&mut main.player.model, &mut before);
    assert_eq!(before.screen, Screen::Apps);
    assert!(!before.navigation.stack.contains(&Screen::AppRunning));

    // Without an app the old screen comes back, as it always did.
    let (mut live, mut before) = (AppModel::default(), AppModel::default());
    live.screen = Screen::NowPlaying;
    live.navigation.focus = 3;
    keep_app_screen(&mut live, &mut before);
    assert_eq!(before.screen, AppModel::default().screen);
    assert_eq!(before.navigation.focus, 0);
}

#[test]
fn a_dialog_hides_the_app() {
    type Change = fn(&mut Ui, &mut AppModel);
    let dialogs: [(&str, Change, Change); 4] = [
        (
            "a menu",
            |_, m| m.navigation.modal = Some(Modal::QuickMenu),
            |_, m| m.navigation.modal = None,
        ),
        (
            "an alert",
            |ui, _| ui.alert = Some(Alert::BatteryLow),
            |ui, _| ui.alert = None,
        ),
        (
            "a pairing question",
            |ui, _| ui.pairing = Some("Pair?".into()),
            |ui, _| ui.pairing = None,
        ),
        (
            "the keyboard",
            |ui, _| ui.keyboard = Some(Keyboard::new(Purpose::LibrarySearch, "")),
            |ui, _| ui.keyboard = None,
        ),
    ];
    for (what, open, close) in dialogs {
        let mut main = Loop::playing();
        // A toast is no dialog.
        main.player.ui.flash("Volume");
        main.click();
        main.until_told("WHEEL 1");
        assert!(!main.told("VISIBLE 0"), "{what}");

        open(&mut main.player.ui, &mut main.player.model);
        main.until_told("VISIBLE 0");
        assert!(!main.told("VISIBLE 1"), "{what}");
        close(&mut main.player.ui, &mut main.player.model);
        main.until_told("VISIBLE 1");
        assert_eq!(main.player.model.screen, Screen::AppRunning, "{what}");
    }
}

#[test]
fn frames_are_paced() {
    let mut main = Loop::playing();
    // `until` took it at the clock's time.
    main.click();
    assert!(main.news());
    let wait = |main: &Loop| {
        let now = main.player.start + main.clock;
        let (interval, fd) = main.player.apps.wait(QUARTER, now);
        (interval, fd.is_some())
    };
    assert_eq!(wait(&main), (FRAME_GAP, false));
    main.pass_after(10 * MS);
    assert_eq!(wait(&main), (FRAME_GAP - 10 * MS, false));
    let now = main.player.start + main.clock;
    let shorter = main.player.apps.wait(5 * MS, now).0;
    assert_eq!(shorter, 5 * MS, "never longer than without an app");
    main.pass_after(FRAME_GAP - 11 * MS);
    assert_eq!(wait(&main), (MS, false));
    assert_eq!(main.uploads.len(), 1, "too soon");

    main.clock += MS;
    assert_eq!(wait(&main), (QUARTER, true));
    main.pass_after(Duration::ZERO);
    assert_eq!(main.uploads.len(), 2);

    // Only pictures wait: a dialog is told at once.
    main.player.model.navigation.modal = Some(Modal::QuickMenu);
    main.pass_after(MS);
    assert_eq!(wait(&main), (FRAME_GAP - MS, false));
    let end = Instant::now() + LIMIT;
    while !main.told("VISIBLE 0") {
        assert!(
            Instant::now() < end,
            "VISIBLE 0 waited for the next picture"
        );
        sleep(MS);
    }
}

#[test]
fn nothing_is_uploaded_with_the_screen_off() {
    let mut main = Loop::playing();
    main.click();
    assert!(main.news());
    main.player.model.screen_off = true;
    main.renderer_fails = true;
    let first = main.uploads[0].clone();
    main.until("a picture", |main| main.player.apps.frame() != first);
    main.player.apps.picture_lost();
    main.until_told("VISIBLE 0");
    assert_eq!(main.uploads.len(), 1);
    assert!(!main.told("CLOSE"), "no upload, so none that failed");

    let newest = main.player.apps.frame().to_vec();
    main.player.model.screen_off = false;
    main.renderer_fails = false;
    assert!(main.pass_after(Duration::ZERO), "drawn on waking");
    assert_eq!(main.uploads.len(), 2);
    assert_eq!(main.uploads[1], newest);
}

#[test]
fn no_app_means_no_extra_wakeups() {
    let mut main = Loop::new();
    main.pass();
    for screen in [Screen::Home, Screen::Apps, Screen::NowPlaying] {
        for screen_off in [false, true] {
            main.player.model.screen = screen;
            main.player.model.screen_off = screen_off;
            assert!(!main.pass(), "nothing to draw");
            for ms in [0, 5, 12, 34, 50, 250, 500, 1000] {
                let interval = ms * MS;
                let now = main.player.start + main.clock;
                let (wait, fd) = main.player.apps.wait(interval, now);
                assert_eq!((wait, fd.is_none()), (interval, true));
            }
        }
    }
    assert_eq!((main.uploads.len(), main.forgets), (0, 0));
}

/// Without the comments, and with one space for each gap.
fn code(source: &str) -> String {
    let lines = source.lines().map(|l| l.split("//").next().unwrap());
    let words = lines.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn hooks_are_applied() {
    let main_loop = code(include_str!("main_loop.rs"));
    let effects = code(include_str!("runtime/effects.rs"));
    let sleep = code(include_str!("runtime/sleep.rs"));
    let audio = code(include_str!("runtime/audio.rs"));
    let video = code(include_str!("video.rs"));
    for (source, hook) in [
        (
            &main_loop,
            "apps: app_manager::AppManager::for_reborn(&root, headless),",
        ),
        (
            &main_loop,
            "rt.apps_pass(); self.render(rt); \
             if rt.graphics_recovery.given_up().is_some() { return ControlFlow::Break(()); } \
             self.wait(rt);",
        ),
        (
            &main_loop,
            "let (interval, app) = rt.apps.wait(interval, Instant::now());",
        ),
        (
            &main_loop,
            "interval, std::iter::once(self.server.wake_fd()) .chain(self.live.fd()) .chain(app),",
        ),
        (
            &effects,
            "Effect::MogrixApps(request) => self.mogrix_apps_request(request),",
        ),
        (
            &effects,
            "| Effect::MogrixApps(_) ) { return self.effect_inner(e); }",
        ),
        (&sleep, "self.log.clone())?); self.apps.picture_lost();"),
        (&audio, "app_manager::keep_app_screen(live, previous);"),
        (&video, "renderer.forget_video(); self.apps.picture_lost();"),
    ] {
        assert_eq!(source.matches(hook).count(), 1, "{hook}");
    }
}
