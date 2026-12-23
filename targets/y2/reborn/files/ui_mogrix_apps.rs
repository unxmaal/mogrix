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
    /// Home or Apps was just entered: the list should be read again.
    pub refresh_wanted: bool,
}

/// Home's rows with Apps just before Settings, the last row, once anything is installed.
pub(crate) fn with_apps(mut rows: Vec<Item>, has_apps: bool) -> Vec<Item> {
    if has_apps {
        rows.insert(rows.len() - 1, pages::row("Apps", "apps", ""));
    }
    rows
}

impl Ui {
    /// An app takes the screen.
    pub fn show_app(&mut self, m: &mut AppModel, name: &str) {
        self.apps.running = Some(name.to_owned());
        self.apps.has_frame = false;
        Self::go(m, Screen::AppRunning, "");
    }

    /// The app is gone: back to where it was started from, saying why if there is a reason.
    pub fn leave_app(&mut self, m: &mut AppModel, message: Option<&str>) {
        self.apps.running = None;
        self.apps.has_frame = false;
        if m.screen == Screen::AppRunning {
            // With a dialog open, Back would only close that.
            Self::close_modal(m);
            Self::back(m);
        }
        if let Some(message) = message {
            self.flash(message);
        }
    }
}

#[cfg(test)]
#[path = "ui_mogrix_apps_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "ui_mogrix_apps_list_tests.rs"]
mod list_tests;
