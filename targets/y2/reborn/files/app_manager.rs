//! The running app: starting it, watching it and saying how it ended (mogrix).
//!
//! The manager never touches playback. It returns `Change`s, which `apply` puts
//! on the screen.
use mogrix_apphost::spawn::User;
use reborn_core::{AppModel, Screen};
use reborn_ui::Ui;
use std::{path::PathBuf, time::Instant};

/// Something for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// The app of this name has started.
    Started(String),
    /// `AppManager::frame` holds a new picture.
    Frame,
    /// The app is over, with what to say about it.
    Ended(Option<String>),
    /// Nothing was started, and why.
    Refused(String),
}

pub(crate) fn apply(_ui: &mut Ui, _m: &mut AppModel, _change: &Change) {
    todo!()
}

/// At most one app at a time.
pub(crate) struct AppManager {}

impl AppManager {
    pub(crate) fn new(_root: PathBuf, _user: Option<User>) -> Self {
        todo!()
    }

    pub(crate) fn launch(&mut self, _id: &str, _now: Instant) -> Change {
        todo!()
    }

    pub(crate) fn close(&mut self, _now: Instant) {
        todo!()
    }

    pub(crate) fn tick(
        &mut self,
        _screen: Screen,
        _screen_off: bool,
        _now: Instant,
    ) -> Vec<Change> {
        todo!()
    }

    pub(crate) fn frame(&self) -> &[u8] {
        todo!()
    }
}

#[cfg(test)]
#[path = "app_manager_tests.rs"]
mod tests;
