//! Buttons while an app runs, from Reborn's normalized input to what
//! `mogrix-testapp` is told, with Reborn's own router and `Ui` in between.
//! Build it first: `cargo build -p mogrix-apphost --bins`.
use super::dialog_open;
use super::tests::{starting, Folder, Player};
use reborn_core::{
    Action, AppsRequest, Effect, Modal, NormalizedInput, PhysicalControl, PlatformTask, Screen,
};
use reborn_observability::Observer;
use reborn_platform::input::{ActionRouter, InputEvent};
use reborn_ui::Alert;
use std::{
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
        let ours = self.button(input);
        let p = &mut self.player;
        self.router.set_context(p.ui.button_context(&p.model));
        let lit = !p.model.screen_off;
        let actions = ours.unwrap_or_else(|| self.router.route(&event(input), lit));
        for &action in &actions {
            let p = &mut self.player;
            match p.ui.model_action(&mut p.model, action) {
                Effect::None => {}
                Effect::Apps(request) => self.request(request),
                Effect::ScreenWake => p.model.screen_off = false,
                Effect::ScreenSleep | Effect::Platform(PlatformTask::SleepRequest) => {
                    p.model.screen_off = true;
                }
                effect => self.effects.push(effect),
            }
        }
        actions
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
    main.feed(Press(Select));
    main.feed(Press(Power));
    assert_eq!(main.feed(Release(Power)), [Action::ScreenWake]);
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
fn input_hooks_are_applied() {
    let main_loop = code(include_str!("main_loop.rs"));
    for hook in [
        // The router runs only for what is not the app's, and the actions of
        // both go on together, through `Runtime::effect`.
        "let actions = rt .app_input(event.input) \
         .unwrap_or_else(|| self.action_router.route(&event, !rt.model.screen_off)); \
         for &action in &actions {",
        "self.action_router.reset(); rt.apps.input_reset(Instant::now());",
    ] {
        assert_eq!(main_loop.matches(hook).count(), 1, "{hook}");
    }
    assert_eq!(main_loop.matches("action_router.route(").count(), 1);
}
