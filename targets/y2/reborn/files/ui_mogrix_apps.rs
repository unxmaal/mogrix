//! Apps on Home and the Apps screen: what Ui knows about the installed apps and the running one (mogrix).
use crate::{
    canvas::Canvas,
    text::{self, Face},
    theme::{color, HEIGHT, WIDTH},
    *,
};
use reborn_graphics::{Quad, Tex};
use std::path::PathBuf;

/// One installed app, as the Apps screen lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub version: String,
}

/// A `.run` file in storage that waits to be installed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaitingRow {
    pub path: PathBuf,
    /// Signed for this player. If not, it cannot be installed: `name` is the file's, and `id` and
    /// `version` are empty.
    pub trusted: bool,
    pub id: String,
    pub name: String,
    pub version: String,
    /// The file's length in bytes.
    pub size: u64,
}

/// The apps as the player last reported them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppsView {
    pub list: Vec<AppRow>,
    /// The files that wait to be installed, those of installed apps too.
    pub waiting: Vec<WaitingRow>,
    /// The file that is being installed.
    pub installing: Option<PathBuf>,
    /// The id of the app that is being removed.
    pub removing: Option<String>,
    /// The running app's name.
    pub running: Option<String>,
    /// The running app has sent a picture.
    pub has_frame: bool,
    /// Home or Apps was just entered: the list should be read again.
    pub refresh_wanted: bool,
    /// Until then Select does nothing: what it was meant for has just gone.
    pub(crate) settling: Option<Instant>,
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

/// The Quick Menu's bottom row: every tile but the radios and the brightness slider, in order.
pub(crate) fn bottom_keys(rows: &[Item]) -> Vec<&str> {
    let keys = rows.iter().map(|r| r.key.as_str());
    let top = ["quick:wifi", "quick:bluetooth", "quick:brightness"];
    keys.filter(|k| !top.contains(k)).collect()
}

/// A tile of the bottom row, as wide as the others: `(x, y, w, h)`.
pub(crate) fn bottom_tile(key: &str, keys: &[&str]) -> (f32, f32, f32, f32) {
    let count = keys.len().max(1);
    let at = keys.iter().position(|k| *k == key).unwrap_or(count - 1);
    let w = (392. - 10. * (count - 1) as f32) / count as f32;
    (44. + at as f32 * (w + 10.), 234., w, 80.)
}

/// A bottom tile's words under its icon while an app runs, when Close App makes the tiles
/// narrow: a smaller face, and a second line for what still does not fit.
pub(crate) fn tile_text(
    c: &mut Canvas,
    (x, y, w): (f32, f32, f32),
    tiles: usize,
    (label, detail, ink): (&str, &str, u32),
) {
    let face = if tiles > 4 { Face::R11 } else { Face::S13 };
    let lines = |face, words: &str| {
        let (width, max) = (text::width(face, words), w - 8.);
        // Two lines of like length, not one full and a word over.
        let max = if width > max {
            max.min(width * 0.65)
        } else {
            max
        };
        text::wrap(face, words, max, 2)
    };
    let (label, detail) = (lines(face, label), lines(Face::R11, detail));
    let places: &[f32] = match (label.len(), detail.len()) {
        (1, 0) => &[60.],
        (1, 1) => &[53., 70.],
        (2, 0) => &[53., 68.],
        _ => &[51., 63., 74.],
    };
    for (i, (line, down)) in label.iter().chain(&detail).zip(places).enumerate() {
        let (face, ink) = if i < label.len() {
            (face, ink)
        } else {
            (Face::R11, color::MUTED)
        };
        c.text_center(x + w / 2., y + down + face.mid_offset(), line, face, ink);
    }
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
    /// The installed apps as just read. True if anything changed. On Home the same row stays in
    /// focus when Apps comes or goes above it.
    pub fn set_apps(&mut self, m: &mut AppModel, list: Vec<AppRow>) -> bool {
        if self.apps.list == list {
            return false;
        }
        let key = |ui: &Ui, m: &AppModel| {
            let row = ui.rows(m, &m.library.tracks);
            row.into_iter().nth(m.navigation.focus).map(|r| r.key)
        };
        let before = (m.screen == Screen::Home).then(|| key(self, m)).flatten();
        self.apps.list = list;
        if let Some(before) = before {
            let rows = self.rows(m, &m.library.tracks);
            if let Some(at) = rows.iter().position(|r| r.key == before) {
                m.navigation.focus = at;
            }
        }
        true
    }

    /// The files that wait to be installed, as just found. True if anything changed.
    pub fn set_waiting(&mut self, _m: &mut AppModel, files: Vec<WaitingRow>) -> bool {
        let changed = self.apps.waiting != files;
        self.apps.waiting = files;
        changed
    }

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

#[cfg(test)]
#[path = "ui_mogrix_apps_install_tests.rs"]
mod install_tests;
