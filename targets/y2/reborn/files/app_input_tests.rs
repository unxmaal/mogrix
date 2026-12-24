use super::{AppInput, Routed};
use mogrix_apphost::session::Key;
use reborn_core::{Effect, NormalizedInput, PhysicalControl};

use NormalizedInput::{Cancel, LongPress, Press, Release, Repeat};
use NormalizedInput::{WheelClockwise, WheelCounterClockwise};
use PhysicalControl::{Back, Next, PlayPause, Power, Previous, Select, VolumeDown, VolumeUp};

/// The player as an app without sound has it: no dialog, screen on.
fn app(input: &mut AppInput, event: NormalizedInput) -> Vec<Routed> {
    input.route(event, false, false, false)
}

fn dialog(input: &mut AppInput, event: NormalizedInput) -> Vec<Routed> {
    input.route(event, false, true, false)
}

fn dark(input: &mut AppInput, event: NormalizedInput) -> Vec<Routed> {
    input.route(event, false, false, true)
}

/// The same three for an app that has sound.
fn sound_app(input: &mut AppInput, event: NormalizedInput) -> Vec<Routed> {
    input.route(event, true, false, false)
}

fn sound_dialog(input: &mut AppInput, event: NormalizedInput) -> Vec<Routed> {
    input.route(event, true, true, false)
}

fn sound_dark(input: &mut AppInput, event: NormalizedInput) -> Vec<Routed> {
    input.route(event, true, false, true)
}

fn key(key: Key, down: bool) -> Routed {
    Routed::Key(key, down)
}

fn music(effect: Effect) -> Vec<Routed> {
    vec![Routed::Music(effect)]
}

const NOTHING: Vec<Routed> = Vec::new();

fn reborn() -> Vec<Routed> {
    vec![Routed::Reborn]
}

#[test]
fn wheel_goes_to_the_app() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, WheelClockwise(1)), [Routed::Wheel(1)]);
    assert_eq!(
        app(&mut input, WheelCounterClockwise(1)),
        [Routed::Wheel(-1)]
    );
}

#[test]
fn select_goes_down_and_up() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, Press(Select)), [key(Key::Select, true)]);
    assert_eq!(app(&mut input, Repeat(Select)), NOTHING);
    assert_eq!(app(&mut input, LongPress(Select)), NOTHING);
    assert_eq!(app(&mut input, Release(Select)), [key(Key::Select, false)]);

    // A cancelled press must not stay down in the app.
    assert_eq!(app(&mut input, Press(Select)), [key(Key::Select, true)]);
    assert_eq!(app(&mut input, Cancel(Select)), [key(Key::Select, false)]);
}

#[test]
fn short_back_is_sent_on_release() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, Press(Back)), NOTHING);
    assert_eq!(app(&mut input, Repeat(Back)), NOTHING);
    assert_eq!(
        app(&mut input, Release(Back)),
        [key(Key::Back, true), key(Key::Back, false)]
    );

    assert_eq!(app(&mut input, Press(Back)), NOTHING);
    assert_eq!(app(&mut input, Cancel(Back)), NOTHING);
}

#[test]
fn held_back_closes_and_sends_no_key() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, Press(Back)), NOTHING);
    assert_eq!(app(&mut input, LongPress(Back)), [Routed::CloseApp]);
    assert_eq!(app(&mut input, Repeat(Back)), NOTHING);
    assert_eq!(app(&mut input, Release(Back)), NOTHING);
}

#[test]
fn held_power_opens_the_quick_menu() {
    let mut input = AppInput::default();
    // Reborn's router opens the menu, so it must see the whole hold.
    for event in [Press(Power), LongPress(Power), Release(Power)] {
        assert_eq!(app(&mut input, event), reborn(), "{event:?}");
        assert!(!input.owns(event), "{event:?}");
    }
}

#[test]
fn short_power_goes_to_reborn() {
    let mut input = AppInput::default();
    for event in [Press(Power), Release(Power), Press(Power), Cancel(Power)] {
        assert_eq!(app(&mut input, event), reborn(), "{event:?}");
    }
}

#[test]
fn media_buttons_control_the_music() {
    let mut input = AppInput::default();
    for (control, effect) in [
        (PlayPause, Effect::TogglePlayback),
        (Next, Effect::NextTrack),
        (Previous, Effect::PreviousTrack),
    ] {
        // Music acts on release, with a dialog or in the dark too.
        for route in [app, dialog, dark] {
            assert_eq!(route(&mut input, Press(control)), NOTHING);
            assert_eq!(route(&mut input, Release(control)), music(effect.clone()));
        }
        assert_eq!(app(&mut input, Press(control)), NOTHING);
        assert_eq!(app(&mut input, Cancel(control)), NOTHING);
    }
    // Play/Pause has nothing else to do when held, so a slow press still counts.
    assert_eq!(app(&mut input, Press(PlayPause)), NOTHING);
    assert_eq!(app(&mut input, LongPress(PlayPause)), NOTHING);
    assert_eq!(app(&mut input, Repeat(PlayPause)), NOTHING);
    assert_eq!(
        app(&mut input, Release(PlayPause)),
        music(Effect::TogglePlayback)
    );
}

#[test]
fn volume_goes_to_reborn() {
    let mut input = AppInput::default();
    for control in [VolumeUp, VolumeDown] {
        for event in [
            Press(control),
            Repeat(control),
            LongPress(control),
            Release(control),
        ] {
            assert_eq!(app(&mut input, event), reborn(), "{event:?}");
        }
    }
}

#[test]
fn any_open_dialog_sends_nothing() {
    let mut input = AppInput::default();
    for event in [
        Press(Select),
        LongPress(Select),
        Release(Select),
        Press(Back),
        LongPress(Back),
        Release(Back),
        WheelClockwise(1),
        WheelCounterClockwise(1),
    ] {
        for routed in dialog(&mut input, event) {
            assert_eq!(routed, Routed::Reborn, "{event:?}");
        }
        assert!(input.blocked().is_empty(), "{event:?}");
    }
}

#[test]
fn select_held_when_a_dialog_opens_is_released() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, Press(Select)), [key(Key::Select, true)]);
    assert_eq!(input.blocked(), [key(Key::Select, false)]);
    // Once only, though it is called on every pass.
    assert_eq!(input.blocked(), NOTHING);

    // The release can come before the first `blocked`: the app still gets it.
    assert_eq!(app(&mut input, Release(Select)), NOTHING);
    assert_eq!(app(&mut input, Press(Select)), [key(Key::Select, true)]);
    assert_eq!(
        dialog(&mut input, Release(Select)),
        [key(Key::Select, false)]
    );
    assert_eq!(input.blocked(), NOTHING);

    // So does a reset of the input, which forgets every button.
    assert_eq!(app(&mut input, Press(Select)), [key(Key::Select, true)]);
    assert_eq!(app(&mut input, Press(Next)), NOTHING);
    assert_eq!(input.reset(), [key(Key::Select, false)]);
    assert_eq!(input.reset(), NOTHING);
    assert_eq!(app(&mut input, Release(Select)), reborn());
    assert_eq!(app(&mut input, Release(Next)), reborn());
}

#[test]
fn screen_off_sends_nothing() {
    let mut input = AppInput::default();
    for event in [
        WheelClockwise(1),
        WheelCounterClockwise(1),
        Press(Select),
        LongPress(Select),
        Release(Select),
        Press(Back),
        LongPress(Back),
        Release(Back),
    ] {
        assert_eq!(dark(&mut input, event), reborn(), "{event:?}");
    }
}

#[test]
fn launch_press_does_not_reach_the_app() {
    // Select went down in Reborn's list; the app started while it was held.
    let mut input = AppInput::default();
    for event in [Repeat(Select), LongPress(Select), Release(Select)] {
        assert_eq!(app(&mut input, event), reborn(), "{event:?}");
        assert!(!input.owns(event), "{event:?}");
    }
}

#[test]
fn held_next_seeks() {
    let mut input = AppInput::default();
    for (control, step) in [(Next, 1), (Previous, -1)] {
        // In the dark too, where `blocked` runs on every pass.
        for route in [app, dark] {
            assert_eq!(route(&mut input, Press(control)), NOTHING);
            // Repeats before the hold has begun are not a seek.
            assert_eq!(route(&mut input, Repeat(control)), NOTHING);
            assert_eq!(input.blocked(), NOTHING);
            assert_eq!(
                route(&mut input, LongPress(control)),
                music(Effect::Seek(step))
            );
            assert_eq!(input.blocked(), NOTHING);
            assert_eq!(
                route(&mut input, Repeat(control)),
                music(Effect::Seek(step))
            );
            assert_eq!(route(&mut input, Release(control)), NOTHING);
        }
    }
}

#[test]
fn wheel_and_select_reach_an_open_dialog() {
    let mut input = AppInput::default();
    assert_eq!(dialog(&mut input, WheelClockwise(3)), reborn());
    assert_eq!(dialog(&mut input, WheelCounterClockwise(1)), reborn());
    assert_eq!(dialog(&mut input, Press(Select)), reborn());
    assert!(!input.owns(Release(Select)));
    assert_eq!(dialog(&mut input, Release(Select)), reborn());
    // The dialog closed while Back, pressed in it, was still down.
    assert_eq!(dialog(&mut input, Press(Back)), reborn());
    assert_eq!(app(&mut input, LongPress(Back)), reborn());
    assert_eq!(app(&mut input, Release(Back)), reborn());
}

#[test]
fn release_after_close_does_nothing() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, Press(Back)), NOTHING);
    assert_eq!(app(&mut input, LongPress(Back)), [Routed::CloseApp]);
    // Still ours once the app has ended, so Reborn's router never sees it.
    assert!(input.owns(Repeat(Back)));
    assert!(input.owns(Release(Back)));
    assert!(!input.owns(Press(Back)));
    assert_eq!(app(&mut input, Release(Back)), NOTHING);
    assert!(!input.owns(Release(Back)));
}

#[test]
fn unseen_release_is_ignored() {
    let mut input = AppInput::default();
    for control in [Select, Back, Previous, Next, PlayPause] {
        for event in [Release(control), Cancel(control)] {
            assert_eq!(app(&mut input, event), reborn(), "{event:?}");
        }
    }
}

#[test]
fn select_held_into_a_dialog_does_not_select() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, Press(Select)), [key(Key::Select, true)]);
    assert_eq!(app(&mut input, Press(Back)), NOTHING);
    assert_eq!(input.blocked(), [key(Key::Select, false)]);
    // Still ours: Reborn's router would take these releases for presses.
    for event in [LongPress(Select), Release(Select), LongPress(Back)] {
        assert!(input.owns(event), "{event:?}");
        assert_eq!(dialog(&mut input, event), NOTHING, "{event:?}");
    }
    // The dialog has closed: the Back held through it is no Back for the app.
    assert_eq!(app(&mut input, Release(Back)), NOTHING);

    // Nor when the release comes before the first `blocked`.
    assert_eq!(app(&mut input, Press(Back)), NOTHING);
    assert_eq!(dialog(&mut input, LongPress(Back)), NOTHING);
    assert_eq!(dialog(&mut input, Release(Back)), NOTHING);
}

#[test]
fn a_fast_turn_is_not_accelerated() {
    let mut input = AppInput::default();
    assert_eq!(app(&mut input, WheelClockwise(4)), [Routed::Wheel(1)]);
    assert_eq!(
        app(&mut input, WheelCounterClockwise(3)),
        [Routed::Wheel(-1)]
    );
}

#[test]
fn media_buttons_are_keys_of_a_sound_app() {
    let mut input = AppInput::default();
    for (control, media) in [
        (PlayPause, Key::PlayPause),
        (Next, Key::Next),
        (Previous, Key::Previous),
    ] {
        for route in [sound_app, sound_dialog, sound_dark] {
            assert_eq!(route(&mut input, Press(control)), [key(media, true)]);
            // Held, it is the app's to make something of: no seek, and hiding
            // the app does not release it.
            for held in [Repeat(control), LongPress(control), Repeat(control)] {
                assert_eq!(route(&mut input, held), NOTHING, "{held:?}");
                assert_eq!(input.blocked(), NOTHING, "{held:?}");
            }
            assert!(input.owns(Release(control)));
            assert_eq!(route(&mut input, Release(control)), [key(media, false)]);
            assert!(!input.owns(Release(control)));
        }
        // It cannot be taken back, so it comes up.
        assert_eq!(sound_app(&mut input, Press(control)), [key(media, true)]);
        assert_eq!(sound_app(&mut input, Cancel(control)), [key(media, false)]);
    }
}

#[test]
fn a_media_button_stays_with_whoever_saw_it_go_down() {
    // Down in an app with sound, up when another one or none is there.
    let mut input = AppInput::default();
    assert_eq!(sound_app(&mut input, Press(Next)), [key(Key::Next, true)]);
    assert_eq!(app(&mut input, LongPress(Next)), NOTHING);
    assert_eq!(app(&mut input, Release(Next)), [key(Key::Next, false)]);
    // Down for the music, up in an app with sound.
    assert_eq!(app(&mut input, Press(Next)), NOTHING);
    assert_eq!(
        sound_app(&mut input, Release(Next)),
        music(Effect::NextTrack)
    );

    // Forgotten buttons come up first, once.
    for control in [Next, PlayPause] {
        sound_app(&mut input, Press(control));
    }
    let released = [key(Key::PlayPause, false), key(Key::Next, false)];
    assert_eq!(input.reset(), released);
    assert_eq!(input.reset(), NOTHING);
    assert_eq!(sound_app(&mut input, Release(Next)), reborn());
}
