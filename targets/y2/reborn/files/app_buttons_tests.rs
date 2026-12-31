//! Buttons while an app runs, from Reborn's normalized input to what
//! `mogrix-testapp` is told, with Reborn's own router and `Ui` in between.
//! Build it first: `cargo build -p mogrix-apphost --bins`.
use super::dialog_open;
use super::tests::{starting, testapp, Folder, Player};
use crate::app_sound::{Outlet, Output};
use crate::playback::Playback;
use reborn_audio::{AudioSink, Parameters, SinkSpec};
use reborn_core::{
    Action, AppsRequest, AudioOutput, Effect, Modal, NormalizedInput, PcmFormat, PhysicalControl,
    Screen,
};
use reborn_observability::Observer;
use reborn_platform::avrcp::RemoteAction;
use reborn_platform::input::{ActionRouter, InputEvent};
use reborn_ui::Alert;
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    thread::sleep,
    time::{Duration, Instant},
};

use NormalizedInput::{Cancel, LongPress, Press, Release, Repeat};
use NormalizedInput::{WheelClockwise, WheelCounterClockwise};
use PhysicalControl::{Back, Next, PlayPause, Power, Previous, Select, VolumeDown, VolumeUp};

const LIMIT: Duration = Duration::from_secs(10);
const NOTHING: [Action; 0] = [];

/// The main loop, as far as buttons and apps are concerned.
struct Main {
    player: Player,
    router: ActionRouter,
    log: Observer,
    _logs: Folder,
    last_activity: Instant,
    /// How often full speed was asked for.
    full_speed: usize,
    /// What Reborn was asked to do, but for apps and the screen.
    effects: Vec<Effect>,
}

impl Main {
    /// On the Apps screen, with Clock installed to run the test app in this mode.
    fn new(mode: &str) -> Main {
        let logs = Folder::new();
        let player = Player::new();
        player.install("clock", "Clock", mode);
        let mut main = Main {
            player,
            router: ActionRouter::default(),
            log: Observer::new(&logs.0).unwrap(),
            _logs: logs,
            last_activity: Instant::now(),
            full_speed: 0,
            effects: Vec::new(),
        };
        main.pass();
        main
    }

    /// Clock is on the screen and has drawn.
    fn playing() -> Main {
        let mut main = Main::new("good");
        main.launch();
        main.until("a picture", |main| main.player.ui.apps.has_frame);
        main
    }

    /// The same with a Clock that has sound, which is this shell script.
    fn sound_script(body: &str) -> Main {
        let mut main = Main::new("good");
        let clock = main.player.folder.0.join("clock");
        let release = clock.join("1.0-00000000");
        let manifest = fs::read_to_string(release.join("app.json")).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        fs::remove_dir_all(&clock).unwrap();
        main.player.install_script("clock", "Clock", body);
        manifest["sound"] = true.into();
        fs::write(release.join("app.json"), manifest.to_string()).unwrap();
        main.launch();
        main
    }

    fn until_picture(&mut self) {
        self.until("a picture", |main| main.player.ui.apps.has_frame);
    }

    /// A Clock that has sound, but makes none, is on the screen and has drawn.
    fn sound() -> Main {
        let mut main = Main::sound_script(&format!("exec '{}' good", testapp().display()));
        main.until_picture();
        main
    }

    /// A button of Bluetooth headphones, as the main loop handles it. Returns
    /// whether the app had it.
    fn remote(&mut self, request: RemoteAction) -> bool {
        self.player.apps.remote(request, Instant::now())
    }

    /// An action from the control socket, the same.
    fn control(&mut self, action: Action) -> bool {
        self.player.apps.media_action(action, Instant::now())
    }

    fn launch(&mut self) {
        self.request(AppsRequest::Launch("clock".into()));
        assert_eq!(self.player.model.screen, Screen::AppRunning);
    }

    fn request(&mut self, request: AppsRequest) {
        let _starting = starting();
        let p = &mut self.player;
        let now = Instant::now();
        p.apps
            .request(&mut p.ui, &mut p.model, request, now, &self.log);
    }

    /// What `AppManager` makes of this input. `None`: it is the router's.
    fn button(&mut self, input: NormalizedInput) -> Option<Vec<Action>> {
        let p = &mut self.player;
        let full_speed = &mut self.full_speed;
        p.apps.button(
            &p.ui,
            &p.model,
            input,
            Instant::now(),
            &mut self.last_activity,
            &mut || *full_speed += 1,
        )
    }

    /// One input, as the main loop handles it. Returns Reborn's actions.
    fn feed(&mut self, input: NormalizedInput) -> Vec<Action> {
        if self.player.ui.lock_takes(input) {
            return Vec::new();
        }
        let event = event(input);
        let p = &mut self.player;
        self.router.set_context(p.ui.button_context(&p.model));
        let lit = !p.model.screen_off;
        let begun = self.router.began_dark(&event);
        let ours = if begun { None } else { self.button(input) };
        let actions = ours.unwrap_or_else(|| self.router.route(&event, lit));
        for &action in &actions {
            let p = &mut self.player;
            match p.ui.model_action(&mut p.model, action) {
                Effect::None => {}
                Effect::MogrixApps(request) => self.request(request),
                Effect::ScreenWake => p.model.screen_off = false,
                Effect::ScreenSleep | Effect::PowerSleep => {
                    p.model.screen_off = true;
                }
                effect => self.effects.push(effect),
            }
        }
        actions
    }

    /// Locks the buttons in the Quick Menu, over the app.
    fn lock(&mut self) {
        self.feed(Press(Power));
        self.feed(LongPress(Power));
        self.feed(Release(Power));
        let p = &mut self.player;
        assert_eq!(p.model.navigation.modal, Some(Modal::QuickMenu));
        p.ui.model_action(&mut p.model, Action::PowerShort);
        p.ui.locked = true;
    }

    fn pass(&mut self) {
        let p = &mut self.player;
        p.apps
            .pass(&mut p.ui, &mut p.model, Instant::now(), None, &self.log);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Main) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}; told {:?}",
                self.told()
            );
            self.pass();
            sleep(Duration::from_millis(2));
        }
    }

    fn until_over(&mut self) {
        self.until("the end", |main| main.player.apps.running.is_none());
    }

    /// What the app has been told, but for the business of its pictures.
    fn told(&self) -> Vec<String> {
        let messages = self.player.state("messages");
        let lines = messages.lines();
        lines
            .filter(|l| !l.starts_with("RELEASE") && !l.starts_with("WELCOME"))
            .map(str::to_owned)
            .collect()
    }

    /// Waits for that many messages and checks them. Whatever else was sent
    /// before the last of them is there too.
    fn assert_told(&mut self, expected: &[&str]) {
        let count = expected.len();
        self.until("its messages", |main| main.told().len() >= count);
        assert_eq!(self.told(), expected);
    }

    fn dialog(&self) -> bool {
        dialog_open(&self.player.ui, &self.player.model)
    }
}

fn event(input: NormalizedInput) -> InputEvent {
    InputEvent {
        device: "test".into(),
        kernel_mono_us: None,
        input,
    }
}

#[test]
fn input_goes_through_app_input_only_while_an_app_runs() {
    let mut main = Main::playing();
    for input in [
        WheelClockwise(3),
        WheelCounterClockwise(1),
        Press(Select),
        Repeat(Select),
        LongPress(Select),
        Release(Select),
        Press(Back),
        Repeat(Back),
        Release(Back),
    ] {
        assert_eq!(main.feed(input), NOTHING, "{input:?}");
    }
    let mut told = vec!["WHEEL 1", "WHEEL -1", "KEY 1 1", "KEY 1 0"];
    told.extend(["KEY 2 1", "KEY 2 0"]);
    main.assert_told(&told);
    assert_eq!(main.player.model.screen, Screen::AppRunning);

    // Volume and Power stay the router's.
    for control in [VolumeUp, VolumeDown, Power] {
        assert_eq!(main.button(Press(control)), None, "{control:?}");
        assert_eq!(main.button(Release(control)), None, "{control:?}");
    }
    assert_eq!(main.feed(Press(VolumeUp)), [Action::VolumeUp]);
    main.feed(Release(VolumeUp));

    // Held Back closes it, and is no key.
    main.feed(Press(Back));
    assert_eq!(main.feed(LongPress(Back)), NOTHING);
    main.until_over();
    told.push("CLOSE");
    assert_eq!(main.told(), told);
    assert_eq!(main.player.state("counter"), "1", "it could save");
    main.feed(Release(Back));
    assert_eq!(main.player.model.screen, Screen::Apps);

    // With the app gone the list is Reborn's again.
    assert_eq!(main.button(Press(Select)), None);
    assert_eq!(main.button(WheelClockwise(1)), None);
}

#[test]
fn with_no_app_every_button_is_the_routers() {
    let controls = [
        Select, Back, Previous, Next, PlayPause, Power, VolumeUp, VolumeDown,
    ];
    let mut main = Main::new("good");
    let check = |main: &mut Main| {
        for screen in [Screen::Home, Screen::Apps, Screen::NowPlaying] {
            for (screen_off, dialog) in [(false, false), (true, false), (false, true)] {
                main.player.model.screen = screen;
                main.player.model.screen_off = screen_off;
                main.player.ui.alert = dialog.then_some(Alert::BatteryLow);
                for turn in [WheelClockwise(4), WheelCounterClockwise(1)] {
                    assert_eq!(main.button(turn), None);
                }
                for kind in [Press, Repeat, LongPress, Repeat, Release, Press, Cancel] {
                    for control in controls {
                        assert_eq!(main.button(kind(control)), None, "{:?}", kind(control));
                    }
                }
            }
        }
    };
    let before = main.last_activity;
    check(&mut main);
    assert_eq!((main.last_activity, main.full_speed), (before, 0));

    // Nor has an app that was there left anything behind.
    main.player.ui.alert = None;
    main.player.model.screen = Screen::Apps;
    main.player.model.screen_off = false;
    main.launch();
    for input in [Press(Select), Release(Select), Press(Next), Release(Next)] {
        assert!(main.button(input).is_some());
    }
    main.request(AppsRequest::Close);
    main.until_over();
    check(&mut main);
}

#[test]
fn release_after_the_app_ended_does_not_reach_reborn() {
    for mode in ["good", "crash"] {
        let mut main = Main::new(mode);
        main.launch();
        if mode == "good" {
            main.until("a picture", |main| main.player.ui.apps.has_frame);
        }
        for control in [Select, Back, PlayPause] {
            assert_eq!(main.feed(Press(control)), NOTHING);
        }
        if mode == "good" {
            main.request(AppsRequest::Close);
        }
        main.until_over();
        let told = main.told();
        // Select would start it again, and Back would leave the list.
        for input in [Repeat(Select), LongPress(Select), Release(Select)] {
            assert_eq!(main.feed(input), NOTHING, "{mode}: {input:?}");
        }
        assert_eq!(main.feed(LongPress(Back)), NOTHING);
        assert_eq!(main.feed(Release(Back)), NOTHING);
        // A music button does what it went down for.
        assert_eq!(main.feed(Release(PlayPause)), [Action::PlayPause]);
        assert_eq!(main.player.model.screen, Screen::Apps);
        assert!(main.player.apps.running.is_none());
        if mode == "good" {
            // It saw the whole of Select.
            assert_eq!(told, ["KEY 1 1", "KEY 1 0", "CLOSE"]);
        }

        // The next press is Reborn's, all of it.
        assert_eq!(main.feed(Press(Select)), NOTHING);
        assert_eq!(main.feed(Release(Select)), [Action::Select]);
        assert_eq!(main.player.model.screen, Screen::AppRunning);
    }
}

#[test]
fn a_new_app_sees_no_half_of_an_older_press() {
    // Down in one app, up in the next.
    let mut main = Main::playing();
    for control in [Select, Back] {
        main.feed(Press(control));
    }
    main.request(AppsRequest::Close);
    main.until_over();
    let mut told = vec!["KEY 1 1", "KEY 1 0", "CLOSE"];
    assert_eq!(main.told(), told);
    main.launch();
    main.until("a picture", |main| main.player.ui.apps.has_frame);
    for control in [Select, Back] {
        assert_eq!(main.feed(Release(control)), NOTHING);
    }
    main.feed(WheelClockwise(1));
    told.push("WHEEL 1");
    main.assert_told(&told);

    // Down in Reborn's list: the router has the rest, the app nothing.
    let mut main = Main::new("good");
    main.feed(Press(Next));
    main.feed(Press(Select));
    assert_eq!(main.feed(Release(Select)), [Action::Select]);
    assert_eq!(main.player.model.screen, Screen::AppRunning);
    assert_eq!(main.feed(Release(Next)), [Action::NextTrack]);

    // Down before the app could be told: it does not get the release alone.
    assert!(!main.player.ui.apps.has_frame);
    assert_eq!(main.feed(Press(Select)), NOTHING);
    main.until("a picture", |main| main.player.ui.apps.has_frame);
    assert_eq!(main.feed(Release(Select)), NOTHING);
    main.feed(WheelClockwise(1));
    main.assert_told(&["WHEEL 1"]);
}

#[test]
fn app_input_counts_as_activity() {
    let mut main = Main::playing();
    let long_ago = main.last_activity;
    for input in [
        WheelClockwise(1),
        Press(Select),
        Repeat(Select),
        Release(Select),
        Press(PlayPause),
        Release(PlayPause),
    ] {
        main.last_activity = long_ago;
        main.button(input);
        assert!(main.last_activity > long_ago, "{input:?}");
    }

    // In the dark it is none, as for Reborn's own buttons.
    main.player.model.screen_off = true;
    main.last_activity = long_ago;
    for input in [Press(PlayPause), Release(PlayPause)] {
        assert!(main.button(input).is_some());
        assert_eq!(main.last_activity, long_ago, "{input:?}");
    }
}

#[test]
fn app_input_asks_for_full_speed() {
    let mut main = Main::playing();
    for (count, input) in [WheelClockwise(1), Press(Select), Release(Select)]
        .into_iter()
        .enumerate()
    {
        main.button(input);
        assert_eq!(main.full_speed, count + 1, "{input:?}");
    }
    // Reborn's own path has asked by itself, and in the dark nobody does.
    main.button(Press(VolumeUp));
    main.player.model.screen_off = true;
    main.button(Press(Next));
    assert_eq!(main.full_speed, 3);
}

#[test]
fn a_held_select_is_released_when_a_dialog_opens() {
    let mut main = Main::playing();
    main.feed(Press(Select));
    main.feed(Press(Back));
    main.feed(Press(Power));
    assert_eq!(main.feed(LongPress(Power)), [Action::PowerHold]);
    main.feed(Release(Power));
    assert_eq!(main.player.model.navigation.modal, Some(Modal::QuickMenu));
    // Before it is told that it is hidden.
    let mut told = vec!["KEY 1 1", "KEY 1 0", "VISIBLE 0"];
    main.assert_told(&told);

    // The rest of those presses is for nobody: Select would close the app.
    for input in [LongPress(Select), Release(Select), LongPress(Back)] {
        assert_eq!(main.feed(input), NOTHING, "{input:?}");
    }
    assert!(main.dialog());

    // The dialog closes with Back still down.
    main.feed(Press(Power));
    assert_eq!(main.feed(Release(Power)), [Action::PowerShort]);
    assert!(!main.dialog());
    told.push("VISIBLE 1");
    main.assert_told(&told);
    assert_eq!(main.feed(Release(Back)), NOTHING);

    // A press in a dialog that closes meanwhile stays the router's.
    main.player.ui.alert = Some(Alert::BatteryLow);
    main.feed(Press(Select));
    main.player.ui.alert = None;
    assert_eq!(main.feed(Release(Select)), [Action::Select]);
    assert_eq!(main.player.model.screen, Screen::AppRunning);

    // The release comes with the dialog, before the pass that hides the app.
    main.feed(Press(Select));
    main.player.model.navigation.modal = Some(Modal::QuickMenu);
    assert_eq!(main.feed(Release(Select)), NOTHING);
    told.extend(["KEY 1 1", "KEY 1 0", "VISIBLE 0"]);
    main.assert_told(&told);
}

#[test]
fn a_held_select_is_released_when_the_screen_goes_off() {
    let mut main = Main::playing();
    main.feed(Press(Select));
    main.feed(Press(Back));
    main.feed(Press(Power));
    assert_eq!(main.feed(Release(Power)), [Action::PowerShort]);
    assert!(main.player.model.screen_off);
    let mut told = vec!["KEY 1 1", "KEY 1 0", "VISIBLE 0"];
    main.assert_told(&told);
    assert_eq!(main.feed(Release(Select)), NOTHING);

    // Select goes down in the dark, and the screen comes on.
    assert_eq!(main.feed(Press(Select)), [Action::ScreenWake]);
    told.push("VISIBLE 1");
    main.assert_told(&told);
    assert_eq!(main.feed(Release(Select)), NOTHING);
    assert_eq!(main.feed(Release(Back)), NOTHING);

    // After a sleep every button is forgotten.
    main.feed(Press(Select));
    main.player.apps.input_reset(Instant::now());
    main.router.reset();
    assert_eq!(main.button(Release(Select)), None);
    main.feed(WheelClockwise(1));
    told.extend(["KEY 1 1", "KEY 1 0", "WHEEL 1"]);
    main.assert_told(&told);
    assert_eq!(main.player.model.screen, Screen::AppRunning);
}

#[test]
fn media_buttons_go_the_way_of_reborns_own() {
    let short = |control| vec![Press(control), Release(control)];
    let held = |control| {
        let mut inputs = vec![Press(control), Repeat(control), LongPress(control)];
        inputs.extend([Repeat(control), Repeat(control), Release(control)]);
        inputs
    };
    let run = |main: &mut Main| {
        let mut all = Vec::new();
        for inputs in [
            short(PlayPause),
            short(Next),
            short(Previous),
            held(Next),
            held(Previous),
        ] {
            for input in inputs {
                all.push(main.feed(input));
            }
        }
        (all, std::mem::take(&mut main.effects))
    };
    let mut plain = Main::new("good");
    let mut app = Main::playing();
    for screen_off in [false, true] {
        plain.player.model.screen_off = screen_off;
        app.player.model.screen_off = screen_off;
        let (actions, effects) = run(&mut app);
        assert_eq!((actions, effects.clone()), run(&mut plain));
        assert!(!app.player.model.screen_off, "it stays dark");
        let first = [
            Effect::TogglePlayback,
            Effect::NextTrack,
            Effect::PreviousTrack,
            Effect::Seek(1),
        ];
        assert_eq!(effects[..4], first);
        assert_eq!(effects.len(), 9);
    }

    // But Play/Pause held long, which would leave the app for Now Playing.
    app.player.model.screen_off = false;
    app.feed(Press(PlayPause));
    assert_eq!(app.feed(LongPress(PlayPause)), NOTHING);
    assert_eq!(app.feed(Release(PlayPause)), [Action::PlayPause]);
    assert_eq!(app.player.model.screen, Screen::AppRunning);
}

/// Without the comments, and with one space for each gap.
fn code(source: &str) -> String {
    let lines = source.lines().map(|l| l.split("//").next().unwrap());
    let words = lines.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn an_app_gets_no_button_while_they_are_locked() {
    let mut main = Main::playing();
    main.lock();
    for input in [Press(Select), Release(Select), WheelClockwise(1)] {
        assert_eq!(main.feed(input), NOTHING);
    }
    for input in [Press(Back), LongPress(Back), Release(Back)] {
        assert_eq!(main.feed(input), NOTHING);
    }
    assert!(main.player.apps.running.is_some(), "Back closed it");
    // Power shows the lock screen over the app, short or held, and no menu opens.
    for held in [false, true] {
        main.player.ui.lock_page = None;
        main.pass();
        assert!(!main.dialog());
        main.feed(Press(Power));
        if held {
            main.feed(LongPress(Power));
        }
        main.feed(Release(Power));
        assert!(main.player.ui.lock_page_shows() && main.player.ui.locked);
        assert_eq!(main.player.model.navigation.modal, None);
        assert!(main.dialog(), "the app draws under it");
    }
    main.pass();
    let mut told = vec!["VISIBLE 0"];
    main.assert_told(&told);
    // Three short presses unlock.
    for _ in 0..3 {
        main.feed(Press(Power));
        main.feed(Release(Power));
    }
    assert!(!main.player.ui.locked && !main.dialog());
    main.pass();
    assert_eq!(main.player.model.screen, Screen::AppRunning);
    main.feed(Press(Select));
    main.feed(Release(Select));
    told.extend(["VISIBLE 1", "KEY 1 1", "KEY 1 0"]);
    main.assert_told(&told);
}

#[test]
fn a_key_that_is_down_when_the_buttons_lock_comes_up() {
    let mut main = Main::sound();
    main.feed(Press(Next));
    main.assert_told(&["KEY 4 1"]);
    main.lock();
    // Another key, which the lock takes, does not end it.
    main.feed(Press(PlayPause));
    main.feed(Release(PlayPause));
    main.pass();
    assert_eq!(main.told(), ["KEY 4 1"]);
    assert_eq!(main.feed(Release(Next)), NOTHING);
    main.assert_told(&["KEY 4 1", "KEY 4 0"]);
    // One that went down under the lock is not the app's, nor the music's, when it comes up.
    main.feed(Press(Next));
    main.player.ui.locked = false;
    assert_eq!(main.feed(Release(Next)), NOTHING);
    main.feed(Press(Previous));
    main.assert_told(&["KEY 4 1", "KEY 4 0", "KEY 5 1"]);
}

#[test]
fn input_hooks_are_applied() {
    let main_loop = code(include_str!("main_loop.rs"));
    for hook in [
        // The router runs only for what is not the app's, and the actions of
        // both go on together, through `Runtime::effect`.
        "let begun = self.action_router.began_dark(&event); \
         let ours = (!begun).then(|| rt.app_input(event.input)).flatten(); \
         let actions = ours.unwrap_or_else(|| self.action_router.route(&event, !rt.model.screen_off)); \
         for &action in &actions {",
        "self.action_router.reset(); rt.apps.input_reset(Instant::now());",
        "if rt.locked_out(event.input) { continue; }",
    ] {
        assert_eq!(main_loop.matches(hook).count(), 1, "{hook}");
    }
    assert_eq!(main_loop.matches("action_router.route(").count(), 1);
}

#[test]
fn media_hooks_are_applied() {
    let main_loop = code(include_str!("main_loop.rs"));
    let hook = "let effect = if rt.app_action(action) { Effect::None } else { \
                rt.ui.model_action(&mut rt.model, action) };";
    assert_eq!(main_loop.matches(hook).count(), 1, "{hook}");
    let remote = code(include_str!("runtime/remote.rs"));
    // After it is logged, before Reborn does it itself.
    let hook = "); if self.app_remote(button) { return Ok(()); } match action {";
    assert_eq!(remote.matches(hook).count(), 1, "{hook}");
    let hook = "match rt.apps.for_car(Instant::now()) { \
                Some(view) => player.publish_view(view), \
                None => player.publish(&rt.model), }";
    assert_eq!(main_loop.matches(hook).count(), 1, "{hook}");
    let idle = code(include_str!("runtime/idle.rs"));
    for hook in [
        "PlaybackAction::Next if self.app_action(reborn_core::Action::NextTrack) => Ok(()),",
        "PlaybackAction::Previous if self.app_action(reborn_core::Action::PreviousTrack) => \
         { Ok(()) }",
    ] {
        assert_eq!(idle.matches(hook).count(), 1, "{hook}");
    }
}

const MEDIA: [(PhysicalControl, &str); 3] = [(PlayPause, "3"), (Next, "4"), (Previous, "5")];

/// Presses each media button short and then long. Reborn has nothing to do.
fn press_all(main: &mut Main, told: &mut Vec<String>) {
    for (control, key) in MEDIA {
        for held in [false, true] {
            assert_eq!(main.feed(Press(control)), NOTHING, "{control:?}");
            // It is down at once, not on its release.
            told.push(format!("KEY {key} 1"));
            main.assert_told(&told.iter().map(String::as_str).collect::<Vec<_>>());
            if held {
                for input in [Repeat(control), LongPress(control), Repeat(control)] {
                    assert_eq!(main.feed(input), NOTHING, "{input:?}");
                }
            }
            assert_eq!(main.feed(Release(control)), NOTHING, "{control:?}");
            told.push(format!("KEY {key} 0"));
            main.assert_told(&told.iter().map(String::as_str).collect::<Vec<_>>());
        }
    }
    assert_eq!(main.effects, []);
}

#[test]
fn media_keys_reach_a_sound_app() {
    let mut main = Main::sound();
    let mut told = Vec::new();
    press_all(&mut main, &mut told);

    // Also while a dialog of Reborn's covers it.
    main.player.ui.alert = Some(Alert::BatteryLow);
    main.pass();
    told.push("VISIBLE 0".into());
    press_all(&mut main, &mut told);
}

#[test]
fn a_media_key_lights_the_dark_and_reaches_the_app() {
    for sound in [true, false] {
        let mut main = if sound {
            Main::sound()
        } else {
            Main::playing()
        };
        for (control, key) in MEDIA {
            let from = main.told().len();
            main.player.model.screen_off = true;
            main.pass();
            assert_eq!(main.feed(Press(control)), [Action::ScreenWake]);
            assert!(!main.player.model.screen_off, "{control:?}");
            main.pass();
            // Its release acts as in the dark: nothing lights twice.
            let rest = main.feed(Release(control));
            assert_eq!(rest.len(), usize::from(!sound), "{control:?}");
            assert!(!rest.contains(&Action::ScreenWake));
            let (down, up) = (format!("KEY {key} 1"), format!("KEY {key} 0"));
            let mut told = vec!["VISIBLE 0", "VISIBLE 1"];
            if sound {
                told = vec!["VISIBLE 0", &down, "VISIBLE 1", &up];
            }
            let count = from + told.len();
            main.until("its messages", |main| main.told().len() >= count);
            assert_eq!(main.told()[from..], told, "{control:?}");
        }
    }
}

#[test]
fn what_only_lights_the_dark_does_not_reach_the_app() {
    let mut main = Main::sound();
    let mut told = Vec::new();
    let presses = [Select, Back].map(|key| [Press(key), LongPress(key), Release(key)]);
    let (on, back) = (WheelClockwise(1), WheelCounterClockwise(1));
    let turn = [on, on, back];
    for inputs in presses.into_iter().chain([turn]) {
        main.player.model.screen_off = true;
        main.pass();
        assert_eq!(main.feed(inputs[0]), [Action::ScreenWake]);
        assert!(!main.player.model.screen_off);
        main.pass();
        told.extend(["VISIBLE 0", "VISIBLE 1"]);
        // The rest of the same press or turn.
        for input in &inputs[1..] {
            assert_eq!(main.feed(*input), NOTHING, "{input:?}");
        }
        main.assert_told(&told);
    }
    assert!(main.player.apps.running.is_some(), "Back closed it");
    // The next turn is the app's.
    sleep(Duration::from_millis(450));
    main.feed(WheelClockwise(1));
    told.push("WHEEL 1");
    main.assert_told(&told);
}

#[test]
fn the_setting_keeps_the_dark() {
    let mut main = Main::sound();
    main.player.model.settings.buttons_wake = false;
    main.player.model.screen_off = true;
    main.pass();
    let (before, full_speed) = (main.last_activity, main.full_speed);
    let mut told = vec!["VISIBLE 0".into()];
    press_all(&mut main, &mut told);
    assert!(main.player.model.screen_off);
    // Nor is it to come on, as for music.
    assert_eq!((main.last_activity, main.full_speed), (before, full_speed));
}

#[test]
fn bluetooth_buttons_too() {
    use RemoteAction as Remote;
    let mut main = Main::sound();
    main.player.model.screen_off = true;
    main.pass();
    let before = main.last_activity;
    let mut told = vec!["VISIBLE 0".to_owned()];
    // The app has one key for the first three, so what it does already is not asked of it.
    for (request, key) in [
        (Remote::Pause, None),
        (Remote::Play, Some(3)),
        (Remote::Play, None),
        (Remote::Pause, Some(3)),
        (Remote::Pause, None),
        (Remote::Toggle, Some(3)),
        (Remote::Toggle, Some(3)),
        (Remote::Pause, None),
        (Remote::Next, Some(4)),
        (Remote::Previous, Some(5)),
    ] {
        assert!(main.remote(request), "{request:?}");
        let Some(key) = key else { continue };
        told.extend([format!("KEY {key} 1"), format!("KEY {key} 0")]);
    }
    main.assert_told(&told.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(main.player.model.screen_off);
    assert_eq!(main.last_activity, before);
}

#[test]
fn the_control_socket_too() {
    let mut main = Main::sound();
    for action in [Action::PlayPause, Action::NextTrack, Action::PreviousTrack] {
        assert!(main.control(action), "{action:?}");
    }
    // The rest is Reborn's.
    for action in [Action::Select, Action::VolumeUp, Action::SeekForward] {
        assert!(!main.control(action), "{action:?}");
    }
    let mut told = vec!["KEY 3 1", "KEY 3 0", "KEY 4 1", "KEY 4 0"];
    told.extend(["KEY 5 1", "KEY 5 0"]);
    main.assert_told(&told);

    // Next is down already: it is not pressed twice, nor let go too soon.
    main.feed(Press(Next));
    assert!(main.control(Action::NextTrack));
    main.feed(WheelClockwise(1));
    main.feed(Release(Next));
    told.extend(["KEY 4 1", "WHEEL 1", "KEY 4 0"]);
    main.assert_told(&told);
}

#[test]
fn volume_stays_with_reborn() {
    let mut main = Main::sound();
    for (control, action, effect) in [
        (VolumeUp, Action::VolumeUp, Effect::AdjustVolume(2)),
        (VolumeDown, Action::VolumeDown, Effect::AdjustVolume(-2)),
    ] {
        assert_eq!(main.feed(Press(control)), [action]);
        main.feed(Release(control));
        assert_eq!(std::mem::take(&mut main.effects), [effect]);
    }
    main.feed(WheelClockwise(1));
    main.assert_told(&["WHEEL 1"]);
}

#[test]
fn an_app_without_the_key_is_as_before() {
    let mut main = Main::playing();
    for (control, action) in [
        (PlayPause, Action::PlayPause),
        (Next, Action::NextTrack),
        (Previous, Action::PreviousTrack),
    ] {
        assert_eq!(main.feed(Press(control)), NOTHING);
        assert_eq!(main.feed(Release(control)), [action]);
        assert!(!main.control(action), "{action:?}");
    }
    let expected = [
        Effect::TogglePlayback,
        Effect::NextTrack,
        Effect::PreviousTrack,
    ];
    assert_eq!(main.effects, expected);
    assert!(!expected.iter().any(|effect| main.player.apps.drops(effect)));
    assert!(!main.remote(RemoteAction::Pause));
    assert_eq!(main.player.apps.for_car(Instant::now()), None);
    main.feed(WheelClockwise(1));
    main.assert_told(&["WHEEL 1"]);

    // Nor is there anyone to have them without an app.
    let mut main = Main::new("good");
    assert!(!main.remote(RemoteAction::Next));
    assert!(!main.control(Action::PlayPause));
}

#[test]
fn the_wheel_makes_no_click() {
    let mut main = Main::sound();
    for input in [
        WheelClockwise(1),
        WheelCounterClockwise(1),
        Press(Select),
        Release(Select),
    ] {
        assert_eq!(main.feed(input), NOTHING, "{input:?}");
    }
    main.assert_told(&["WHEEL 1", "WHEEL -1", "KEY 1 1", "KEY 1 0"]);
    // What asks for the click finds that the app has sound.
    assert!(main.player.apps.has_sound());
    let transport = code(include_str!("runtime/transport.rs"));
    let body = transport.split("fn wheel_click(").nth(1).unwrap();
    let body = body.split(" fn ").next().unwrap();
    assert!(body.contains("if self.listening.sound.taken() { return; }"));
}

#[test]
fn every_down_has_its_up() {
    // The app is closed with the button down, and another comes.
    let mut main = Main::sound();
    main.feed(Press(Next));
    main.request(AppsRequest::Close);
    let mut told = vec!["KEY 4 1", "KEY 4 0", "CLOSE"];
    main.until_over();
    assert_eq!(main.told(), told);
    main.launch();
    main.until_picture();
    for input in [Repeat(Next), LongPress(Next), Release(Next)] {
        assert_eq!(main.feed(input), NOTHING, "{input:?}");
    }
    main.feed(WheelClockwise(1));
    told.push("WHEEL 1");
    main.assert_told(&told);

    // It is hidden meanwhile.
    main.feed(Press(PlayPause));
    main.player.model.screen_off = true;
    main.pass();
    assert_eq!(main.feed(Release(PlayPause)), NOTHING);
    told.extend(["KEY 3 1", "VISIBLE 0", "KEY 3 0"]);
    main.assert_told(&told);

    // After a sleep every button is forgotten.
    main.feed(Press(Previous));
    main.player.apps.input_reset(Instant::now());
    main.router.reset();
    assert_eq!(main.button(Release(Previous)), None);
    told.extend(["KEY 5 1", "KEY 5 0", "VISIBLE 1"]);
    main.assert_told(&told);
    assert_eq!(main.effects, []);
}

#[test]
fn a_press_from_before_the_app_is_not_its_own() {
    let mut main = Main::sound();
    main.request(AppsRequest::Close);
    main.until_over();
    main.feed(Press(Next));
    main.launch();
    main.until_picture();
    // The router's, and then for nobody.
    assert_eq!(main.feed(Release(Next)), [Action::NextTrack]);
    assert_eq!(main.effects, [Effect::NextTrack]);
    assert!(main.player.apps.drops(&Effect::NextTrack));
    main.feed(Press(Next));
    main.assert_told(&["CLOSE", "KEY 4 1"]);
}

#[test]
fn no_media_key_before_hello_or_after_close() {
    let slow = format!(
        "while [ ! -e \"$HOME/go\" ]; do sleep 0.02; done; exec '{}' good",
        testapp().display()
    );
    let go = |main: &Main| fs::write(main.player.folder.0.join("state/clock/go"), "").unwrap();
    let mut main = Main::sound_script(&slow);
    assert_eq!(main.feed(Press(Next)), NOTHING);
    assert!(main.remote(RemoteAction::Play), "it is not for the music");
    go(&main);
    main.until_picture();
    assert_eq!(main.feed(Release(Next)), NOTHING);
    main.feed(Press(PlayPause));
    main.assert_told(&["KEY 3 1"]);
    main.request(AppsRequest::Close);
    assert_eq!(main.feed(Press(Previous)), NOTHING);
    assert!(main.remote(RemoteAction::Next), "it is not for the music");
    main.until_over();
    assert_eq!(main.told(), ["KEY 3 1", "KEY 3 0", "CLOSE"]);
    assert_eq!(main.effects, []);

    // One that starts in the dark may have no picture, as this never has, and
    // is there all the same.
    let mut main = Main::sound_script(&format!("exec '{}' fork", testapp().display()));
    main.player.model.screen_off = true;
    main.assert_told(&["VISIBLE 0"]);
    main.feed(Press(Next));
    main.feed(Release(Next));
    main.assert_told(&["VISIBLE 0", "KEY 4 1", "KEY 4 0", "VISIBLE 1"]);
    assert!(!main.player.ui.apps.has_frame);
}

/// The session drops a key before HELLO, and the owner would press Back for nothing.
#[test]
fn back_before_hello_closes_the_app() {
    let slow = format!(
        "while [ ! -e \"$HOME/go\" ]; do sleep 0.02; done; exec '{}' good",
        testapp().display()
    );
    let mut main = Main::sound_script(&slow);
    main.feed(Press(Back));
    assert!(!main.player.apps.running.as_ref().unwrap().closing);
    assert_eq!(main.feed(Release(Back)), NOTHING);
    // One that says HELLO after all can still save.
    fs::write(main.player.folder.0.join("state/clock/go"), "").unwrap();
    main.until_over();
    assert_eq!(main.told(), ["CLOSE"]);
    assert_eq!(main.player.model.screen, Screen::Apps);

    // Later it is the app's key, as ever.
    let mut main = Main::playing();
    main.feed(Press(Back));
    main.feed(Release(Back));
    main.assert_told(&["KEY 2 1", "KEY 2 0"]);
    assert!(!main.player.apps.running.as_ref().unwrap().closing);
}

#[test]
fn a_media_key_puts_off_the_idle_close() {
    const MINUTE: Duration = Duration::from_secs(60);
    let mut main = Main::sound();
    let start = Instant::now();
    let p = &mut main.player;
    let (mut activity, now) = (start, start + 20 * MINUTE);
    let press = Press(PlayPause);
    p.apps
        .button(&p.ui, &p.model, press, now, &mut activity, &mut || {});
    main.assert_told(&["KEY 3 1"]);
    let screen = main.player.model.screen;
    main.player.apps.tick(screen, false, start + 45 * MINUTE);
    main.feed(WheelClockwise(1));
    main.assert_told(&["KEY 3 1", "WHEEL 1"]);
}

/// What came out: frames above zero, and those below.
#[derive(Default)]
struct Heard {
    first: AtomicU64,
    second: AtomicU64,
}

/// An output that makes no sound, and can be shut.
struct Pretend {
    log: Observer,
    cache: PathBuf,
    heard: Arc<Heard>,
    shut: Arc<AtomicBool>,
    /// Someone is waiting for it to open.
    waiting: Arc<AtomicBool>,
}

struct PretendSink {
    spec: SinkSpec,
    heard: Arc<Heard>,
    shut: Arc<AtomicBool>,
    waiting: Arc<AtomicBool>,
}

/// The most frames that a sink takes at once.
const WRITE: u64 = 64;

impl AudioSink for PretendSink {
    fn parameters(&self) -> Parameters {
        Parameters {
            rate: self.spec.rate,
            format: self.spec.format,
            channels: 2,
            ..Parameters::default()
        }
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, String> {
        while self.shut.load(Ordering::Relaxed) {
            self.waiting.store(true, Ordering::Relaxed);
            sleep(Duration::from_millis(1));
        }
        let frames = pcm.as_chunks::<8>().0.iter().take(WRITE as usize);
        let taken = frames.len();
        for frame in frames {
            let sample = i32::from_le_bytes(frame[..4].try_into().unwrap());
            let count = match sample.signum() {
                1 => &self.heard.first,
                -1 => &self.heard.second,
                _ => continue,
            };
            count.fetch_add(1, Ordering::Relaxed);
        }
        Ok(taken)
    }

    fn discard(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn delay(&self) -> u64 {
        0
    }
}

impl Outlet for Pretend {
    fn playback(&self, blocks: usize) -> Result<Playback, String> {
        let (heard, shut) = (Arc::clone(&self.heard), Arc::clone(&self.shut));
        let waiting = Arc::clone(&self.waiting);
        Playback::with_queue(
            blocks,
            self.log.clone(),
            self.cache.clone(),
            Box::new(move |spec, _, _| {
                Ok(Box::new(PretendSink {
                    spec: spec.clone(),
                    heard: Arc::clone(&heard),
                    shut: Arc::clone(&shut),
                    waiting: Arc::clone(&waiting),
                }))
            }),
        )
    }

    fn plan_wired(&self) -> Result<SinkSpec, String> {
        Ok(SinkSpec {
            output: AudioOutput::Wired,
            rate: 44_100,
            format: PcmFormat::S32LE,
            physical_bits: 32,
            valid_bits: 32,
            channels: 2,
            layout: "stereo".into(),
            device: "pretend".into(),
            codec: None,
            transport_object: None,
            transport_device: None,
            transport: None,
            mode: None,
            transport_generation: 0,
            fallback: false,
            fallback_reason: String::new(),
            speaker: false,
        })
    }
}

impl Main {
    /// Passes in which the app's sound is played too.
    fn play_until(&mut self, what: &str, outlet: &Pretend, done: impl Fn() -> bool) {
        let (end, mut loaded) = (Instant::now() + LIMIT, None);
        while !done() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.pass();
            let p = &mut self.player;
            let output = Output {
                output: &AudioOutput::Wired,
                speaker: false,
                volume: 30,
                settings: &p.model.settings,
                start: p.apps.sound_waits().then_some(Ok(None)),
                loaded: &mut loaded,
                outlet,
                log: &self.log,
            };
            p.apps.play(&mut p.ui, output, Instant::now());
            assert_eq!(p.ui.notice, "");
            sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn a_key_drops_sound_that_waits() {
    /// So many frames are above zero, and after `go` as many below.
    const FRAMES: u64 = 3000;
    let bytes = |sample: i16| sample.to_le_bytes().repeat(2 * FRAMES as usize);
    // Play/Pause keeps it: it would be missing when the app goes on.
    for (control, playing, kept) in [
        (PlayPause, false, true),
        (Next, false, false),
        (Previous, false, false),
        (PlayPause, true, true),
        (Next, true, false),
        (Previous, true, false),
    ] {
        let sounds = Folder::new();
        let (first, second) = (sounds.0.join("first"), sounds.0.join("second"));
        fs::write(&first, bytes(8000)).unwrap();
        fs::write(&second, bytes(-8000)).unwrap();
        let mut main = Main::sound_script(&format!(
            "(cat '{}'; : >\"$HOME/written\"; while [ ! -e \"$HOME/go\" ]; do sleep 0.02; done; \
             cat '{}') >&5 &\nexec '{}' good",
            first.display(),
            second.display(),
            testapp().display()
        ));
        let state = main.player.folder.0.join("state/clock");
        let (written, go) = (state.join("written"), state.join("go"));
        main.until_picture();
        main.until("its sound", |_| written.exists());
        let heard = Arc::new(Heard::default());
        let outlet = Pretend {
            log: main.log.clone(),
            cache: main.player.folder.0.join("cache"),
            heard: Arc::clone(&heard),
            shut: Arc::new(AtomicBool::new(true)),
            waiting: Arc::default(),
        };
        if playing {
            // Now it waits everywhere on its way to the output.
            main.play_until("a full output", &outlet, || {
                outlet.waiting.load(Ordering::Relaxed)
            });
        }
        main.feed(Press(control));
        main.feed(Release(control));
        outlet.shut.store(false, Ordering::Relaxed);
        fs::write(go, "").unwrap();
        // The app is heard again at once, all of it.
        main.play_until("the rest", &outlet, || {
            heard.second.load(Ordering::Relaxed) == FRAMES
        });
        let first = heard.first.load(Ordering::Relaxed);
        if kept {
            assert_eq!(first, FRAMES, "{control:?} lost sound");
        } else {
            // What the output was taking already.
            let most = if playing { WRITE } else { 0 };
            assert!(first <= most, "{control:?}: {first} old frames");
        }
    }
}
