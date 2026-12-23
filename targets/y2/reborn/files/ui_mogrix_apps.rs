//! Apps on Home and the Apps screen: what Ui knows about the installed apps and the running one (mogrix).
use crate::{
    canvas::Canvas,
    text::Face,
    theme::{color, HEIGHT, WIDTH},
    *,
};
use reborn_graphics::{Quad, Tex};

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

/// The Apps screen: a row for each app, or a line saying there is none.
pub(crate) fn page(apps: &AppsView) -> pages::Page {
    if apps.list.is_empty() {
        return pages::Page::hero("No Apps", "Installed apps show up here.");
    }
    let row = |a: &AppRow| pages::row(&a.name, &format!("app:{}", a.id), a.version.clone());
    pages::Page::rows(apps.list.iter().map(row).collect())
}

/// What Select asks for on an app's row. Asked before `route`, whose names an app may share.
pub(crate) fn select(key: &str) -> Option<Effect> {
    let id = key.strip_prefix("app:")?;
    Some(Effect::Apps(reborn_core::AppsRequest::Launch(id.into())))
}

/// A running app has the whole screen: its picture, or a line while none has come. The caller
/// draws the dialogs over it, as they hold the buttons. `None`: another screen, or the screen is
/// off or an update has it, which come first.
pub(crate) fn draw(ui: &Ui, m: &AppModel) -> Option<Canvas> {
    let updating = ui.update_run
        || matches!(
            m.platform.busy,
            Some(
                reborn_core::PlatformTask::UpdateApply | reborn_core::PlatformTask::UpdateRollback
            )
        );
    if m.screen != Screen::AppRunning || m.screen_off || updating {
        return None;
    }
    ui.skin_animated.set(false);
    let mut c = Canvas::new();
    if ui.apps.has_frame {
        // White leaves the app's own colours as they are.
        c.draw.push(Quad {
            tex: Tex::Video,
            ..Quad::rect(0., 0., WIDTH, HEIGHT, 0xFFFF_FFFF)
        });
    } else {
        c.rect(0., 0., WIDTH, HEIGHT, 0x0000_00FF);
        let (x, y) = (WIDTH / 2., HEIGHT / 2.);
        c.text_mid_center(x, y, "Starting…", Face::S13, color::MUTED);
    }
    Some(c)
}

impl AppsView {
    /// An app installed over SSH shows up on the next visit to Home or Apps.
    pub(crate) fn screen_changed(&mut self, before: Screen, after: Screen) {
        if before != after && matches!(after, Screen::Home | Screen::Apps) {
            self.refresh_wanted = true;
        }
    }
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
        // No way back to an ended app, also when another screen has covered it.
        let navigation = &mut m.navigation;
        navigation
            .history
            .retain(|f| f.screen != Screen::AppRunning);
        navigation.stack.retain(|s| *s != Screen::AppRunning);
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

#[cfg(test)]
#[path = "ui_mogrix_apps_draw_tests.rs"]
mod draw_tests;

#[cfg(test)]
#[path = "ui_mogrix_apps_quick_tests.rs"]
mod quick_tests;
