//! Apps on Home: what Ui knows about the installed apps and the running one (mogrix).
use crate::*;

/// One installed app, as the Apps screen lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub version: String,
}

/// The apps as the player last reported them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppsView {
    pub list: Vec<AppRow>,
    /// The running app's name.
    pub running: Option<String>,
    /// The running app has sent a picture.
    pub has_frame: bool,
}

impl Ui {
    /// An app takes the screen.
    pub fn show_app(&mut self, _m: &mut AppModel, _name: &str) {
        todo!("R4")
    }

    /// The app is gone: back to where it was started from, saying why if there is a reason.
    pub fn leave_app(&mut self, _m: &mut AppModel, _message: Option<&str>) {
        todo!("R4")
    }
}

#[cfg(test)]
#[path = "ui_mogrix_apps_tests.rs"]
mod tests;
