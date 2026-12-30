//! An app that can be heard keeps the player awake as music does, and a silent
//! one does not. As in `sound_life_tests`, there is one pretend sound device.
//! There is no platform to ask for sleep either, so that a request ends there.
use super::sound_life_tests::{Reborn, Who, LIMIT, SILENT, TONE, ZEROS};
use crate::*;
use reborn_core::platform::ChargingState;
use reborn_core::{Action, AppsRequest, PlatformTask, SleepChoice, LOUD_LISTENING_LIMIT_S};
use reborn_platform::avrcp::RemoteAction;

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
/// After this an app that has gone silent can be heard no more.
pub(super) const SILENCE: Duration = Duration::from_secs(31);

/// With an app that is heard.
pub(super) fn heard() -> Reborn {
    let mut reborn = Reborn::new();
    reborn.started(true, TONE);
    reborn.until_app_sounds();
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    reborn
}

/// With an app that has the device and has never made a sound.
fn zeros(mut reborn: Reborn) -> Reborn {
    reborn.started(true, ZEROS);
    reborn.until("zeros", |r| r.speaker.open() == Some(Who::App));
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    reborn
}

/// Does this as on a player that has been dark and untouched for ten minutes.
/// The screen is off already, so nothing here turns it off or on.
pub(super) fn in_the_dark(reborn: &mut Reborn, tick: fn(&mut Runtime)) {
    let rt = &mut reborn.rt;
    let long_ago = Instant::now() - 10 * MINUTE;
    rt.model.screen_off = true;
    rt.dark_since = Some(long_ago);
    rt.last_activity = long_ago;
    rt.sleep_attempt = None;
    rt.headless = false;
    tick(rt);
    rt.headless = true;
}

/// Whether Reborn has asked for sleep since the last time.
pub(super) fn asked_for_sleep(reborn: &mut Reborn) -> bool {
    reborn.rt.sleep_requested_at.take().is_some()
}

/// The app's part of a pass at another time.
fn tick_at(reborn: &mut Reborn, now: Instant) {
    let rt = &mut reborn.rt;
    rt.apps.pass(&mut rt.ui, &mut rt.model, now, None, &rt.log);
    // Or the next pass would think a picture from then too new to look again.
    if let Some(app) = reborn.rt.apps.running.as_mut() {
        app.taken = None;
    }
}

/// Nobody has pressed anything for 30 minutes.
fn idle_close(reborn: &mut Reborn, now: Instant) {
    tick_at(reborn, now + 30 * MINUTE + SECOND);
    reborn.until("CLOSE", |r| r.told("CLOSE"));
    // One that does not go by itself is killed.
    tick_at(reborn, now + 30 * MINUTE + 10 * SECOND);
    reborn.until_over();
    let events = reborn.rt.log.events(1000, None, None, None);
    let ended = events.iter().filter(|e| e.event == "app_ended");
    let ended: Vec<_> = ended.map(|e| e.fields.to_string()).collect();
    assert_eq!(ended.len(), 1, "{ended:?}");
    let why = "Clock: closed after 30 minutes without use, ";
    assert!(ended[0].contains(why), "{ended:?}");
}

#[test]
fn sounding_holds_off_sleep_and_the_idle_close() {
    let mut reborn = heard();
    in_the_dark(&mut reborn, Runtime::automatic_sleep_tick);
    assert!(!asked_for_sleep(&mut reborn), "sleep is requested");
    // The minute to sleep begins after the last sound.
    let attempt = reborn.rt.sleep_attempt.expect("no word of the app");
    assert!(attempt.elapsed() < LIMIT);
    assert_eq!(reborn.speaker.open(), Some(Who::App));

    // It is still heard 20 seconds from now: 30 minutes from then it is closed.
    let now = Instant::now();
    tick_at(&mut reborn, now + 20 * SECOND);
    tick_at(&mut reborn, now + 30 * MINUTE + 10 * SECOND);
    reborn.a_while();
    assert!(reborn.rt.apps.app_open(), "the app was closed");
    assert!(!reborn.told("CLOSE"), "the app was closed");
}

#[test]
fn silence_allows_both() {
    // One that went silent, and one that never made a sound.
    for (mut reborn, later) in [(heard(), SILENCE), (zeros(Reborn::new()), Duration::ZERO)] {
        reborn.rt.apps.set_later(later);
        let now = Instant::now();
        tick_at(&mut reborn, now + 20 * SECOND);
        // Bluetooth headphones would hold it off, as in a pause of music.
        reborn.rt.model.output = AudioOutput::Wired;
        in_the_dark(&mut reborn, Runtime::automatic_sleep_tick);
        assert!(asked_for_sleep(&mut reborn), "it keeps the player awake");
        assert_eq!(reborn.speaker.open(), None);

        reborn.pass();
        assert!(!reborn.told("CLOSE"));
        idle_close(&mut reborn, now);
    }
}

/// A player that cannot sleep any more powers off after hours without use.
/// Nothing here says that it cannot sleep, so nothing here powers off.
#[test]
fn a_sounding_app_is_use_of_the_player() {
    for (mut reborn, used) in [(heard(), true), (zeros(Reborn::new()), false)] {
        reborn.rt.model.output = AudioOutput::Wired;
        let hours_ago = Instant::now() - 180 * MINUTE;
        reborn.rt.unused.seconds(false, hours_ago);
        in_the_dark(&mut reborn, Runtime::automatic_sleep_tick);
        let unused = reborn.rt.unused.seconds(false, Instant::now());
        assert_eq!(unused < 60, used, "unused for {unused} s");
    }
}

#[test]
fn a_short_power_press_only_darkens() {
    let press = |reborn: &mut Reborn| {
        let rt = &mut reborn.rt;
        let effect = rt.ui.model_action(&mut rt.model, Action::PowerShort);
        let done = rt.effect(effect);
        // The time for a third press is over.
        if let Some(at) = rt.power_sleep_at.as_mut() {
            assert_eq!(rt.sleep_requested_at, None, "at once");
            *at = Instant::now();
        }
        rt.power_tick();
        done
    };
    // Also while the platform works, when a request would wait for its turn.
    for busy in [None, Some(PlatformTask::Refresh)] {
        let mut reborn = heard();
        reborn.rt.model.platform.busy = busy;
        assert_eq!(press(&mut reborn), Ok(()), "sleep is requested");
        assert!(reborn.rt.model.screen_off);
        assert!(!asked_for_sleep(&mut reborn), "sleep is requested");
        assert_eq!(reborn.rt.queued_platform, None);
        reborn.a_while();
        assert_eq!(reborn.speaker.open(), Some(Who::App));
        assert!(reborn.told("VISIBLE 0"));
        assert!(!reborn.told("QUIET"));
    }

    // One that is silent sleeps, and so does one that is on its way out, as it
    // is when the owner has gone to Sleep Now in the settings.
    for closing in [false, true] {
        let mut reborn = heard();
        if closing {
            reborn.rt.apps.close(Instant::now());
        } else {
            reborn.rt.apps.set_later(SILENCE);
        }
        assert_eq!(press(&mut reborn), Ok(()));
        assert!(reborn.rt.model.screen_off);
        assert!(asked_for_sleep(&mut reborn));
        assert_eq!(reborn.speaker.open(), None);
    }
}

#[test]
fn sleep_now_does_what_it_does_during_music() {
    let sleep_now = |reborn: &mut Reborn| {
        let rt = &mut reborn.rt;
        rt.model.screen = Screen::Sleep;
        rt.model.navigation.focus = 0;
        let effect = rt.ui.model_action(&mut rt.model, Action::Select);
        assert_eq!(effect, Effect::Platform(PlatformTask::SleepRequest));
        rt.effect(effect)
    };
    let mut music = Reborn::playing();
    let answer = sleep_now(&mut music);
    let mut app = heard();
    assert_eq!(sleep_now(&mut app), answer, "sleep is requested");
    let state = |r: &Reborn| (r.rt.model.platform.snapshot.sleep, r.rt.model.screen_off);
    assert_eq!(state(&app), state(&music));
    for reborn in [&mut music, &mut app] {
        assert!(!asked_for_sleep(reborn));
    }
    assert_eq!(app.speaker.open(), Some(Who::App));
}

#[test]
fn a_refused_sleep_leaves_the_app_usable() {
    type Refused = fn(&mut Runtime);
    let ways: [(&str, Refused); 3] = [
        ("the request", |rt| {
            let asked = rt.on_platform(PlatformTask::SleepRequest);
            assert!(asked.is_err(), "there is a platform");
        }),
        ("the preparation", |rt| {
            let _ = rt.on_platform(PlatformTask::SleepRequest);
            rt.model.library.scanning = true;
            assert_eq!(rt.prepare_sleep(), Err("sleep_preparation_busy".into()));
            rt.model.library.scanning = false;
        }),
        ("the sleep itself", |rt| {
            rt.prepare_sleep().unwrap();
            rt.restore_sleep(true).unwrap();
        }),
    ];
    for (what, refused) in ways {
        let mut reborn = heard();
        reborn.rt.apps.set_later(SILENCE);
        refused(&mut reborn.rt);
        asked_for_sleep(&mut reborn);
        assert_eq!(reborn.speaker.open(), None, "{what}");
        reborn.rt.apps.set_later(Duration::ZERO);

        // Play, on headphones and still in the dark.
        assert!(reborn.rt.app_remote(RemoteAction::Toggle), "{what}");
        reborn.until("the app again", |r| r.speaker.open() == Some(Who::App));
        in_the_dark(&mut reborn, Runtime::automatic_sleep_tick);
        assert!(!asked_for_sleep(&mut reborn), "{what}: sleep is requested");
    }
}

#[test]
fn wifi_stays_on() {
    // There is no Wi-Fi to switch here: that it tried is what shows.
    let tried = |rt: &Runtime| rt.wifi_idle_off || rt.wifi_idle_failed;
    let mut reborn = heard();
    reborn.rt.wifi_state.enabled = true;
    reborn.rt.model.platform.battery.charging = ChargingState::OnBattery;
    in_the_dark(&mut reborn, Runtime::wifi_idle_tick);
    assert!(!tried(&reborn.rt), "Wi-Fi goes off while the app plays");

    // One that is heard again has it back.
    reborn.rt.wifi_idle_off = true;
    in_the_dark(&mut reborn, Runtime::wifi_idle_tick);
    assert!(!reborn.rt.wifi_idle_off, "Wi-Fi stays off");

    // Silent, it does not keep it.
    reborn.rt.apps.set_later(SILENCE);
    in_the_dark(&mut reborn, Runtime::wifi_idle_tick);
    assert!(tried(&reborn.rt), "silence keeps Wi-Fi on");
    reborn.rt.wifi_idle_off = true;
    in_the_dark(&mut reborn, Runtime::wifi_idle_tick);
    assert!(reborn.rt.wifi_idle_off, "silence brings Wi-Fi back");
}

/// Reborn lets Wi-Fi go sooner after a look at the player that used no network.
#[test]
fn a_look_at_an_open_app_is_no_glance() {
    let tried = |rt: &Runtime| rt.wifi_idle_off || rt.wifi_idle_failed;
    let dark_for = |rt: &mut Runtime, time: Duration| {
        rt.dark_since = Some(Instant::now() - time);
        rt.model.screen_off = true;
        rt.headless = false;
        rt.wifi_idle_tick();
        rt.headless = true;
    };
    for app in [false, true] {
        let mut reborn = if app { heard() } else { Reborn::new() };
        reborn.rt.apps.set_later(SILENCE);
        let rt = &mut reborn.rt;
        rt.wifi_state.enabled = true;
        rt.model.platform.battery.charging = ChargingState::OnBattery;
        // Lit a moment ago.
        rt.wifi_glance = true;
        rt.dark_since = None;
        rt.woke_at = Some(Instant::now());
        rt.wifi_idle_tick();
        assert_eq!(rt.wifi_glance, !app);

        dark_for(rt, 2 * MINUTE);
        assert_eq!(tried(rt), !app, "after two minutes, app {app}");
        dark_for(rt, 6 * MINUTE);
        assert!(tried(rt), "after six minutes, app {app}");
    }
}

/// Play on the headphones, in the dark: the app may have to fetch its song first.
#[test]
fn a_button_for_an_app_is_no_glance() {
    let mut reborn = heard();
    let rt = &mut reborn.rt;
    rt.wifi_glance = true;
    rt.dark_since = Some(Instant::now() - 6 * MINUTE);
    rt.app_needs_wifi(Instant::now());
    assert!(!rt.wifi_glance);
}

#[test]
fn loud_listening_counts() {
    let mut reborn = Reborn::new();
    reborn.rt.model.output = AudioOutput::Wired;
    reborn.rt.listening.headphones = Some(true);
    let settings = &mut reborn.rt.model.settings;
    settings.loud_ok = true;
    settings.volume = 100;
    reborn.started(true, TONE);
    reborn.until_app_sounds();
    reborn.rt.loud_listening_tick(10 * SECOND);
    assert_eq!(reborn.rt.model.settings.loud_seconds, 10);

    reborn.rt.apps.set_later(SILENCE);
    reborn.rt.loud_listening_tick(10 * SECOND);
    assert_eq!(reborn.rt.model.settings.loud_seconds, 10, "in silence");

    reborn.rt.apps.set_later(Duration::ZERO);
    reborn.rt.model.settings.loud_seconds = LOUD_LISTENING_LIMIT_S - 5;
    reborn.rt.loud_listening_tick(10 * SECOND);
    let settings = &reborn.rt.model.settings;
    assert!(!settings.loud_ok);
    assert_eq!(settings.volume, settings.hp_level.safe_volume());
}

#[test]
fn the_sleep_timer_sends_quiet() {
    let mut reborn = heard();
    let full = reborn.rt.app_volume();
    assert!(full > 0);
    let set = |reborn: &mut Reborn, left: Duration| {
        reborn.rt.set_sleep_timer(SleepChoice::Minutes(15));
        let timer = reborn.rt.model.sleep_timer.as_mut().unwrap();
        timer.until = Some(Instant::now() + left);
        reborn.rt.sleep_timer_tick();
    };
    set(&mut reborn, MINUTE);
    assert_eq!(reborn.rt.app_volume(), full);
    assert!(!reborn.told("QUIET"));
    // As music, it fades over the last ten seconds.
    set(&mut reborn, 5 * SECOND);
    assert!(reborn.rt.app_volume() < full, "it does not fade");

    set(&mut reborn, Duration::ZERO);
    assert_eq!(reborn.rt.model.sleep_timer, None);
    reborn.until("QUIET", |r| r.told("QUIET"));
    reborn.until("a free device", |r| r.speaker.open().is_none());
    assert_eq!(reborn.rt.ui.notice, "Sleep timer paused playback");
    // No music was playing, and none is paused now.
    assert_eq!(reborn.rt.model.playback, PlaybackState::Stopped);
    assert!(reborn.rt.apps.app_open());
    // The player may sleep at once, until a key brings the sound back.
    // Bluetooth headphones would hold it off, as in a pause of music.
    reborn.rt.model.output = AudioOutput::Wired;
    in_the_dark(&mut reborn, Runtime::automatic_sleep_tick);
    assert!(asked_for_sleep(&mut reborn), "it keeps the player awake");
    reborn.rt.effect(Effect::ScreenWake).unwrap();
    reborn.pass();
    assert_eq!(reborn.rt.app_volume(), full);
    reborn.select();
    reborn.select();
    reborn.until("the app again", |r| r.speaker.open() == Some(Who::App));
}

#[test]
fn sleep_closes_the_output() {
    let mut reborn = heard();
    // As while music plays, the platform is told no.
    let refused = reborn.rt.prepare_sleep();
    assert_eq!(refused, Err("playback_active".into()));
    assert_eq!(reborn.speaker.open(), Some(Who::App));
    reborn.a_while();
    assert!(!reborn.told("QUIET"));

    reborn.rt.apps.set_later(SILENCE);
    reborn.rt.prepare_sleep().unwrap();
    assert_eq!(reborn.speaker.open(), None);
    reborn.rt.restore_sleep(false).unwrap();
    reborn.until("QUIET", |r| r.told("QUIET"));
    // What it writes after that is thrown away.
    reborn.rt.apps.set_later(Duration::ZERO);
    reborn.a_while();
    assert_eq!(reborn.speaker.open(), None);
    reborn.rt.prepare_sleep().unwrap();
}

#[test]
fn music_stays_paused_after_an_idle_close_or_sleep() {
    type Rest = fn(&mut Reborn);
    let ways: [(&str, Rest); 5] = [
        ("an idle close", |r| idle_close(r, Instant::now())),
        ("a request for sleep", |r| {
            let asked = r.rt.on_platform(PlatformTask::SleepRequest);
            assert!(asked.is_err(), "there is a platform");
            r.rt.effect(Effect::ScreenWake).unwrap();
            r.die();
        }),
        ("sleep", |r| {
            r.rt.prepare_sleep().unwrap();
            r.rt.restore_sleep(false).unwrap();
            r.die();
        }),
        ("an end while asleep", |r| {
            r.rt.prepare_sleep().unwrap();
            r.die();
            r.until_over();
            r.rt.restore_sleep(false).unwrap();
        }),
        ("the sleep timer", |r| {
            r.rt.set_sleep_timer(SleepChoice::Minutes(15));
            let timer = r.rt.model.sleep_timer.as_mut().unwrap();
            timer.until = Some(Instant::now());
            r.rt.sleep_timer_tick();
            r.die();
        }),
    ];
    for (what, rest) in ways {
        let mut reborn = zeros(Reborn::playing());
        assert!(reborn.rt.listening.paused_at.is_some(), "{what}");
        rest(&mut reborn);
        reborn.until_over();
        reborn.a_while();
        reborn.assert_paused(what);
        assert_eq!(reborn.speaker.open(), None, "{what}");
    }
}

#[test]
fn music_goes_on_after_the_owners_close() {
    let mut reborn = Reborn::playing();
    reborn.started(true, SILENT);
    reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    // Nearly idle, and then a button: the 30 minutes begin again.
    let now = Instant::now();
    let wheel = vec![super::Routed::Wheel(1)];
    reborn.rt.apps.act(wheel, now + 29 * MINUTE);
    tick_at(&mut reborn, now + 31 * MINUTE);
    let close = Effect::MogrixApps(AppsRequest::Close);
    reborn.rt.effect(close).unwrap();
    reborn.until_over();
    reborn.until_music();
}

/// Without the comments, and with one space for each gap.
fn code(source: &str) -> String {
    let lines = source.lines().map(|l| l.split("//").next().unwrap());
    let words = lines.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

/// The other hooks are seen at work above. For this one a whole main loop
/// would have to run, and what it tells the platform's processor clock.
#[test]
fn hooks_are_applied() {
    let source = code(include_str!("main_loop.rs"));
    // Without it no test of a party says anything of the player.
    let run = source.split("fn run()").nth(1).unwrap();
    let run = run.split(" fn ").next().unwrap();
    let party = "rt.parties.add(Box::new(rt.apps.party()));";
    assert_eq!(run.matches(party).count(), 1);
    let body = source.split("fn observations(").nth(1).unwrap();
    let body = body.split(" fn ").next().unwrap();
    let hook = "workload::playback_class( rt.audible(),";
    assert_eq!(body.matches(hook).count(), 1);
}
