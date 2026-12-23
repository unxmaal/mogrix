//! Where each button goes while an app has the screen (mogrix).
use mogrix_apphost::session::Key;
use reborn_core::{Effect, NormalizedInput};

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

/// Which buttons are down.
#[derive(Default)]
pub(crate) struct AppInput;

impl AppInput {
    pub(crate) fn route(
        &mut self,
        _input: NormalizedInput,
        _dialog_open: bool,
        _screen_off: bool,
    ) -> Vec<Routed> {
        todo!()
    }

    pub(crate) fn blocked(&mut self) -> Vec<Routed> {
        todo!()
    }

    pub(crate) fn owns(&self, _input: NormalizedInput) -> bool {
        todo!()
    }

    pub(crate) fn reset(&mut self) -> Vec<Routed> {
        todo!()
    }
}

#[cfg(test)]
#[path = "app_input_tests.rs"]
mod tests;
