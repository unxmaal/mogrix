//! Where each button goes while an app has the screen (mogrix).
//!
//! A button that went down here stays ours until its Release or Cancel, so that
//! Reborn's router never sees half of a press. Custom button layouts do not apply.
use mogrix_apphost::session::Key;
use reborn_core::{Effect, NormalizedInput, PhysicalControl};
use std::collections::HashMap;

/// What one input does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Routed {
    /// A key for the app, down or up.
    Key(Key, bool),
    /// Clicks of the wheel for the app, clockwise positive.
    Wheel(i32),
    /// Something for the music.
    Music(Effect),
    /// Close the running app.
    CloseApp,
    /// Give this input to Reborn's own router.
    Reborn,
}

/// How far a button that is down has got.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Pressed: its release still acts.
    Down,
    /// Held long, or taken back by a dialog: its release does nothing.
    Done,
    /// A media button that is a key of the app's: its release is one too.
    App,
}

/// The buttons that are down and ours.
#[derive(Default)]
pub(crate) struct AppInput {
    held: HashMap<PhysicalControl, Held>,
}

impl AppInput {
    /// Where this input goes. Under a dialog or with the screen off only the
    /// media buttons are still ours to begin with. An app with `sound` gets
    /// them as keys, held as long as they are.
    pub(crate) fn route(
        &mut self,
        input: NormalizedInput,
        sound: bool,
        dialog_open: bool,
        screen_off: bool,
    ) -> Vec<Routed> {
        use NormalizedInput as Input;
        let covered = dialog_open || screen_off;
        match input {
            Input::WheelClockwise(_) | Input::WheelCounterClockwise(_) if covered => {
                vec![Routed::Reborn]
            }
            // One record is one click: the number it carries is Reborn's speeding up.
            Input::WheelClockwise(_) => vec![Routed::Wheel(1)],
            Input::WheelCounterClockwise(_) => vec![Routed::Wheel(-1)],
            Input::Press(control) => self.press(control, sound, covered),
            Input::LongPress(control) => self.long_press(control, covered),
            Input::Repeat(control) => self.repeat(control),
            Input::Release(control) => self.release(control, covered),
            Input::Cancel(control) => self.cancel(control),
        }
    }

    fn press(&mut self, control: PhysicalControl, sound: bool, covered: bool) -> Vec<Routed> {
        use PhysicalControl as Control;
        self.held.remove(&control);
        if let Some(key) = media_key(control).filter(|_| sound) {
            self.held.insert(control, Held::App);
            return vec![Routed::Key(key, true)];
        }
        let routed = match control {
            Control::Select if !covered => vec![Routed::Key(Key::Select, true)],
            Control::Back if !covered => vec![],
            Control::Previous | Control::Next | Control::PlayPause => vec![],
            _ => return vec![Routed::Reborn],
        };
        self.held.insert(control, Held::Down);
        routed
    }

    fn long_press(&mut self, control: PhysicalControl, covered: bool) -> Vec<Routed> {
        use PhysicalControl as Control;
        let Some(&held) = self.held.get(&control) else {
            return vec![Routed::Reborn];
        };
        if held == Held::App {
            return vec![];
        }
        let routed = match control {
            Control::Back if held == Held::Down && !covered => vec![Routed::CloseApp],
            Control::Previous => vec![Routed::Music(Effect::Seek(-1))],
            Control::Next => vec![Routed::Music(Effect::Seek(1))],
            _ => return vec![],
        };
        self.held.insert(control, Held::Done);
        routed
    }

    fn repeat(&mut self, control: PhysicalControl) -> Vec<Routed> {
        use PhysicalControl as Control;
        match (control, self.held.get(&control)) {
            (_, None) => vec![Routed::Reborn],
            (Control::Previous, Some(Held::Done)) => vec![Routed::Music(Effect::Seek(-1))],
            (Control::Next, Some(Held::Done)) => vec![Routed::Music(Effect::Seek(1))],
            _ => vec![],
        }
    }

    fn release(&mut self, control: PhysicalControl, covered: bool) -> Vec<Routed> {
        use PhysicalControl as Control;
        match (control, self.held.remove(&control)) {
            (_, None) => vec![Routed::Reborn],
            (_, Some(Held::Done)) => vec![],
            (_, Some(Held::App)) => key_up(control),
            // Even under a dialog: the app has the key down.
            (Control::Select, _) => vec![Routed::Key(Key::Select, false)],
            (Control::Back, _) if !covered => {
                vec![Routed::Key(Key::Back, true), Routed::Key(Key::Back, false)]
            }
            (Control::Previous, _) => vec![Routed::Music(Effect::PreviousTrack)],
            (Control::Next, _) => vec![Routed::Music(Effect::NextTrack)],
            (Control::PlayPause, _) => vec![Routed::Music(Effect::TogglePlayback)],
            _ => vec![],
        }
    }

    fn cancel(&mut self, control: PhysicalControl) -> Vec<Routed> {
        match (control, self.held.remove(&control)) {
            (_, None) => vec![Routed::Reborn],
            (PhysicalControl::Select, Some(Held::Down)) => vec![Routed::Key(Key::Select, false)],
            (_, Some(Held::App)) => key_up(control),
            _ => vec![],
        }
    }

    /// Call on every pass while a dialog is open or the screen is off: releases
    /// Select if the app still holds it. The buttons stay ours; the media
    /// buttons go on.
    pub(crate) fn blocked(&mut self) -> Vec<Routed> {
        let released = self.select_release();
        for control in [PhysicalControl::Select, PhysicalControl::Back] {
            if let Some(held) = self.held.get_mut(&control) {
                *held = Held::Done;
            }
        }
        released
    }

    /// Whether this input belongs to a button that went down here. A new press
    /// is nobody's yet.
    pub(crate) fn owns(&self, input: NormalizedInput) -> bool {
        use NormalizedInput as Input;
        match input {
            Input::LongPress(control)
            | Input::Repeat(control)
            | Input::Release(control)
            | Input::Cancel(control) => self.held.contains_key(&control),
            Input::Press(_) | Input::WheelClockwise(_) | Input::WheelCounterClockwise(_) => false,
        }
    }

    /// Forget every button, releasing what the app holds.
    pub(crate) fn reset(&mut self) -> Vec<Routed> {
        let mut released = self.select_release();
        use PhysicalControl::{Next, PlayPause, Previous};
        for control in [PlayPause, Next, Previous] {
            if self.held.get(&control) == Some(&Held::App) {
                released.extend(key_up(control));
            }
        }
        self.held.clear();
        released
    }

    fn select_release(&self) -> Vec<Routed> {
        match self.held.get(&PhysicalControl::Select) {
            Some(Held::Down) => vec![Routed::Key(Key::Select, false)],
            _ => vec![],
        }
    }
}

/// The key that a media button is for an app with sound.
fn media_key(control: PhysicalControl) -> Option<Key> {
    Some(match control {
        PhysicalControl::PlayPause => Key::PlayPause,
        PhysicalControl::Next => Key::Next,
        PhysicalControl::Previous => Key::Previous,
        _ => return None,
    })
}

fn key_up(control: PhysicalControl) -> Vec<Routed> {
    let key = media_key(control);
    key.map(|key| Routed::Key(key, false)).into_iter().collect()
}

#[cfg(test)]
#[path = "app_input_tests.rs"]
mod tests;
