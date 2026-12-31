//! Apps on Home and the Apps screen: what Ui knows about the installed apps and the running one (mogrix).
use crate::{
    canvas::{Canvas, Moving},
    components,
    text::{self, Face},
    theme::{color, HEIGHT, WIDTH},
    *,
};
use reborn_graphics::{Quad, Tex};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// One installed app, as the Apps screen lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub version: String,
}

/// Whether a file can be installed, or why not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    Good,
    /// Not signed for this player.
    #[default]
    NotSigned,
    /// The player is not allowed to read it.
    Unreadable,
    /// It could not be checked.
    Unchecked,
    /// Signed, for a later version of the player.
    Newer,
    /// Signed, but of no use here.
    Unfit,
}

impl Fit {
    /// What its row and Select say of a file that cannot be installed.
    fn refusal(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Fit::Good => return None,
            Fit::NotSigned => ("Not signed", "This app isn't signed for this player"),
            Fit::Unreadable => (
                "Can't be read",
                "The player isn't allowed to read this file",
            ),
            Fit::Unchecked => (
                "Not checked yet",
                "Could not check this file. Go to Home and open Apps again.",
            ),
            Fit::Newer => ("Needs newer system", "This app needs a newer system"),
            Fit::Unfit => (
                "Not for this player",
                "This app doesn't work on this player",
            ),
        })
    }
}

/// A `.run` file in storage that waits to be installed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaitingRow {
    pub path: PathBuf,
    /// If not good, `name` is the file's, and `id` and `version` are empty.
    pub fit: Fit,
    pub id: String,
    pub name: String,
    pub version: String,
    /// The file's length in bytes.
    pub size: u64,
    /// What the app may do that not every app may, in a sentence, or nothing.
    pub may: String,
}

/// A file in storage that an app can be started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentRow {
    pub path: PathBuf,
    /// The file's name.
    pub name: String,
    /// The storage it is in, as the owner knows it.
    pub storage: &'static str,
}

/// The files that one app can be started with, as they were last found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Documents {
    /// The filter of the Apps screen that lists them.
    list: String,
    /// Where they are to be copied.
    folder: String,
    /// `None` until they have been looked for.
    rows: Option<Vec<Item>>,
    /// Those of `rows`, in the same order.
    paths: Vec<PathBuf>,
}

/// What the owner is being asked, on the Apps screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Question {
    Install(WaitingRow),
    Remove(AppRow),
    /// Whether what the app saved goes too.
    SavedData(AppRow),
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
    /// The running app takes long to start.
    pub preparing: bool,
    /// Home or Apps was just entered: the list should be read again.
    pub refresh_wanted: bool,
    documents: Documents,
    /// Until then Select does nothing: what it was meant for has just gone.
    pub(crate) settling: Option<Instant>,
    /// The keys of the waiting files already found: none of these is new.
    seen: Vec<String>,
    /// Apps was opened and nothing has been pressed since.
    untouched: bool,
    /// Open while the context menu is, for `QUESTION`.
    pub(crate) question: Option<Question>,
}

/// What the context menu is open for while it is a question.
const QUESTION: &str = "app_question";
/// Of the row of a waiting file, before its path.
const FILE: &str = "run:";
/// Of the row of a document, before its path.
const DOCUMENT: &str = "doc:";
/// In the filter of an app's list of documents, between its id and its name.
const NAME: char = '\u{1f}';
/// How many rows on each side of the one in focus are more than any page shows.
const NEAR: usize = 12;
/// How long Select does nothing after what it was meant for has gone: longer than it takes to
/// see that and hold back.
const SETTLE: Duration = Duration::from_millis(600);

/// Whether this version is clearly older than the installed one. Split at `.`, `-` and `+`, the
/// first part that differs is a lower number, or this one ends where a number follows. Anything
/// else is unclear, so that no real update is hidden.
fn older(version: &str, installed: &str) -> bool {
    // By length and then digits, which orders numbers of any size.
    fn number(part: &str) -> Option<(usize, &str)> {
        let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let value = part.trim_start_matches('0');
        digits.then_some((value.len(), value))
    }
    let marks = ['.', '-', '+'];
    let mut parts = version.split(marks);
    for have in installed.split(marks) {
        let Some(part) = parts.next() else {
            return number(have).is_some();
        };
        match (number(part), number(have)) {
            (Some(new), Some(old)) if new != old => return new < old,
            (Some(_), Some(_)) => {}
            _ if part == have => {}
            _ => return false,
        }
    }
    false
}

/// The Apps screen: a row for each file to install, first so that it is seen, and then for each
/// app, or a line saying there is none. With a filter it is the list of an app's documents.
pub(crate) fn page(ui: &Ui, m: &AppModel) -> pages::Page {
    if m.navigation.filter.is_empty() {
        apps_page(ui)
    } else {
        documents_page(&ui.apps, m)
    }
}

fn apps_page(ui: &Ui) -> pages::Page {
    let apps = &ui.apps;
    let mut rows: Vec<Item> = apps
        .offered()
        .map(|w| pages::row(&w.name, &file_key(w), apps.offer(w)))
        .collect();
    rows.extend(apps.list.iter().map(|a| {
        let state = if apps.removing.as_ref() == Some(&a.id) {
            "Removing…".to_owned()
        } else {
            shown_version(ui, a)
        };
        pages::row(&a.name, &format!("app:{}", a.id), state)
    }));
    if rows.is_empty() {
        return pages::Page::hero("No Apps", "Installed apps show up here.");
    }
    pages::Page::rows(rows)
}

/// The documents of the app whose list this is, or what there is instead. A list can have a
/// thousand rows, so only those that can be on the screen have their words.
fn documents_page(apps: &AppsView, m: &AppModel) -> pages::Page {
    let found = apps.of(&m.navigation.filter);
    let folder = found.map_or("", |d| &d.folder);
    let Some(rows) = found.and_then(|d| d.rows.as_ref()) else {
        let place = format!("In the \"{folder}\" folder.");
        return pages::Page::hero("Looking for Files…", place);
    };
    if rows.is_empty() {
        return pages::Page::hero(
            "Nothing to Open",
            format!("Copy files to the \"{folder}\" folder in Internal Storage or on the SD card."),
        );
    }
    let focus = m.navigation.focus.min(rows.len() - 1);
    let row = |(at, row): (usize, &Item)| {
        if at.abs_diff(focus) <= NEAR {
            row.clone()
        } else {
            Item::new("", "")
        }
    };
    pages::Page::rows(rows.iter().enumerate().map(row).collect())
}

/// The title of the Apps screen with this filter: the app's name over its documents.
pub(crate) fn title(filter: &str) -> &str {
    filter.split_once(NAME).map_or("Apps", |(_, name)| name)
}

/// A name without its ending, and the ending.
fn stem(name: &str) -> (&str, &str) {
    let end = Path::new(name).extension().map_or(0, |end| end.len() + 1);
    let (stem, end) = name.split_at(name.len() - end);
    (stem, end.trim_start_matches('.'))
}

/// A row for each file: its name without the ending. Rows that would read alike say in what
/// they differ, the ending or the storage or both.
fn document_rows(files: &[DocumentRow]) -> Vec<Item> {
    let mut alike: HashMap<&str, Vec<&DocumentRow>> = HashMap::new();
    for file in files {
        alike.entry(stem(&file.name).0).or_default().push(file);
    }
    let row = |file: &DocumentRow| {
        let (label, end) = stem(&file.name);
        let ends_so = |f: &DocumentRow| stem(&f.name).1.eq_ignore_ascii_case(end);
        let others = alike.get(label).into_iter().flatten();
        let (same, other): (Vec<&DocumentRow>, Vec<_>) = others
            .filter(|f| f.path != file.path)
            .partition(|f| ends_so(f));
        let ending = (!other.is_empty()).then_some(end);
        let storage = (!same.is_empty()).then_some(file.storage);
        let detail: Vec<&str> = ending.into_iter().chain(storage).collect();
        let key = format!("{DOCUMENT}{:?}", file.path);
        pages::row(label, &key, detail.join(" · "))
    };
    files.iter().map(row).collect()
}

/// The id of the app whose documents the Apps screen lists with this filter.
fn owner(filter: &str) -> &str {
    filter.split_once(NAME).map_or(filter, |(id, _)| id)
}

/// Names that are not UTF-8 can be shown alike, so the path is written with its bytes escaped.
fn file_key(file: &WaitingRow) -> String {
    format!("{FILE}{:?}", file.path)
}

/// The version as far as it leaves the name whole: a held Select shows all of it.
fn shown_version(ui: &Ui, app: &AppRow) -> String {
    if ui.skin.is_some() {
        // A skin gives the name far less room beside a version.
        let short = text::width(Face::S20, &app.name) <= 220.;
        return if short { &app.version } else { "" }.to_owned();
    }
    let room = WIDTH - 56. - 16. - text::width(Face::S15, &app.name);
    text::fit(Face::R11, &app.version, room.max(60.))
}

/// "3.4 MB", as upstream counts: 1000 bytes to a kB.
fn size(bytes: u64) -> String {
    if bytes < 999_500 {
        format!("{} kB", bytes.div_ceil(1000))
    } else {
        format!("{:.1} MB", bytes as f64 / 1e6)
    }
}

impl Question {
    /// The heading, the lines below the app's name, and No and Yes.
    fn copy(&self, apps: &AppsView) -> (&'static str, Vec<String>, [&'static str; 2]) {
        let version = |version: &str| format!("Version {version}");
        match self {
            Question::Install(file) => match apps.app(&file.id) {
                Some(old) => (
                    "Update This App?",
                    [
                        version(&file.version),
                        format!("Installed: {}", old.version),
                        size(file.size),
                        file.may.clone(),
                    ]
                    .into(),
                    ["Cancel", "Update"],
                ),
                None => (
                    "Install This App?",
                    vec![version(&file.version), size(file.size), file.may.clone()],
                    ["Cancel", "Install"],
                ),
            },
            Question::Remove(app) => (
                "Remove This App?",
                vec![version(&app.version)],
                ["Cancel", "Remove"],
            ),
            Question::SavedData(_) => (
                "Keep Its Saved Data?",
                vec![
                    "Scores, saved games and settings.".into(),
                    "Back cancels: the app stays.".into(),
                ],
                ["Keep Saved Data", "Delete Saved Data"],
            ),
        }
    }

    fn name(&self) -> &str {
        match self {
            Question::Install(file) => &file.name,
            Question::Remove(app) | Question::SavedData(app) => &app.name,
        }
    }
}

/// The open question, drawn as Reborn's own dialog but with room for the longest name and
/// version: a skin's dialog may have only two lines, so there it is Reborn's in the skin's
/// colours. False if no question is open.
pub(crate) fn draw_question(c: &mut Canvas, ui: &Ui, m: &AppModel) -> bool {
    let Some(question) = ui.open_question(m) else {
        return false;
    };
    let (title, facts, choices) = question.copy(&ui.apps);
    let first = c.draw.len();
    components::scrim(c, true);
    let start = c.draw.len();
    let mut lines = Vec::new();
    for line in text::wrap(Face::S15, question.name(), 300., 2) {
        lines.push((line, Face::S15, color::TEXT));
    }
    for fact in facts.iter().filter(|fact| !fact.is_empty()) {
        for line in text::wrap(Face::R13, fact, 300., 2) {
            lines.push((line, Face::R13, color::MUTED));
        }
    }
    let h = 74. + lines.len() as f32 * 19. + choices.len() as f32 * 38. + 10.;
    let (x, y, w) = (70., (HEIGHT - h) / 2., 340.);
    c.rrect(x, y, w, h, 18., color::SHEET);
    c.rrect_outline(x, y, w, h, 18., 1., color::GLASS);
    c.text_center(WIDTH / 2., y + 34., title, Face::S17, color::TEXT);
    let mut at = y + 62.;
    for (line, face, ink) in &lines {
        c.text_center(WIDTH / 2., at, line, *face, *ink);
        at += 19.;
    }
    at += 10.;
    let removes = !matches!(question, Question::Install(_));
    for (i, label) in choices.into_iter().enumerate() {
        let (x, w, focused) = (x + 24., w - 48., m.navigation.modal_focus == i);
        if focused && removes && i > 0 {
            let mark = c.draw.len();
            let (fill, ink) = (color::DANGER, color::INK);
            components::pill(c, x, at, w, 32., label, Face::S13, fill, ink);
            c.mark_focus(mark);
        } else {
            components::button(c, x, at, w, 32., label, Face::S13, focused);
        }
        at += 38.;
    }
    let end = c.draw.len();
    c.mark_moving(Moving::Dialog {
        scrim: first,
        start,
        end,
    });
    if let Some(skin) = ui.skin.as_deref() {
        crate::skin::remap(c, first, &skin.palette, ui.cover_accent());
    }
    true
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
        let name = ui.apps.running.as_deref().filter(|_| ui.apps.preparing);
        let line = name.map_or("Starting…".to_owned(), |name| {
            format!("Preparing {name}…")
        });
        c.text_mid_center(x, y, &line, Face::S13, color::MUTED);
    }
    Some(c)
}

/// A bottom tile's words under its icon while an app runs, when Close App makes the tiles
/// narrow: a smaller face, and a second line for what still does not fit.
pub(crate) fn tile_text(
    c: &mut Canvas,
    (x, y, w): (f32, f32, f32),
    (label, detail, ink): (&str, &str, u32),
) {
    let face = if w < 80. { Face::R11 } else { Face::S13 };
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
    /// Whether the Apps screen has anything to show.
    pub fn any(&self) -> bool {
        !self.list.is_empty() || !self.waiting.is_empty()
    }

    /// The documents of the list with this filter, if they are the ones at hand.
    fn of(&self, filter: &str) -> Option<&Documents> {
        Some(&self.documents).filter(|d| d.list == filter)
    }

    /// The rows of the list of documents on the screen, for who needs only some of them.
    pub(crate) fn document_rows(&self, m: &AppModel) -> Option<&[Item]> {
        let filter = &m.navigation.filter;
        let listed = m.screen == Screen::Apps && !filter.is_empty();
        listed.then(|| {
            let rows = self.of(filter).and_then(|d| d.rows.as_deref());
            rows.unwrap_or_default()
        })
    }

    /// The id of the app whose documents are on the screen.
    pub fn listed_app<'a>(&self, m: &'a AppModel) -> Option<&'a str> {
        let filter = m.navigation.filter.as_str();
        (m.screen == Screen::Apps && !filter.is_empty()).then(|| owner(filter))
    }

    fn app(&self, id: &str) -> Option<&AppRow> {
        self.list.iter().find(|a| a.id == id)
    }

    /// Something is being installed or removed.
    fn busy(&self) -> bool {
        self.installing.is_some() || self.removing.is_some()
    }

    fn busy_line(&self) -> &'static str {
        if self.installing.is_some() {
            "Wait until the app is installed"
        } else {
            "Wait until the app is removed"
        }
    }

    /// The files that are listed: not that of the installed version or of a clearly older one.
    fn offered(&self) -> impl Iterator<Item = &WaitingRow> {
        self.waiting.iter().filter(|w| {
            let stale = |a: &AppRow| a.version == w.version || older(&w.version, &a.version);
            let done = w.fit == Fit::Good && self.app(&w.id).is_some_and(stale);
            !done || self.installing.as_ref() == Some(&w.path)
        })
    }

    /// What can be done with a listed file.
    fn offer(&self, file: &WaitingRow) -> String {
        if self.installing.as_ref() == Some(&file.path) {
            return "Installing…".into();
        }
        if let Some((row, _)) = file.fit.refusal() {
            return row.into();
        }
        let update = self.app(&file.id).is_some();
        let verb = if update { "Update" } else { "Install" };
        let alike = self
            .offered()
            .filter(|w| w.fit == Fit::Good && w.id == file.id);
        if alike.count() > 1 {
            format!("{verb} {}", file.version)
        } else {
            verb.into()
        }
    }

    /// Whether what this asks about is still there, and the same.
    fn stands(&self, question: &Question) -> bool {
        match question {
            Question::Install(file) => self.offered().any(|w| w == file),
            Question::Remove(app) | Question::SavedData(app) => self.list.contains(app),
        }
    }

    /// The menu of a held Select on this row, or the open question's answers.
    pub(crate) fn menu(&self, key: Option<&str>) -> Vec<Item> {
        let key = key.unwrap_or_default();
        if key == QUESTION {
            let question = self.question.as_ref().filter(|q| self.stands(q));
            return question.map_or_else(Vec::new, |q| {
                let [no, yes] = q.copy(self).2;
                vec![Item::new(no, "app_no"), Item::new(yes, "app_yes")]
            });
        }
        let app = key.strip_prefix("app:").and_then(|id| self.app(id));
        if app.is_none() || self.busy() {
            return Vec::new();
        }
        vec![Item::new("Remove", "app_remove")]
    }

    /// The line under the menu's title: all of the name and the version.
    pub(crate) fn menu_line(&self, key: &str) -> Option<String> {
        let app = self.app(key.strip_prefix("app:")?)?;
        Some(format!("{} {}", app.name, app.version))
    }

    /// Whether this press was meant for something that has just gone.
    pub(crate) fn drops(&mut self, action: Action) -> bool {
        let dropped = matches!(action, Action::Select | Action::ContextMenu)
            && self.settling.is_some_and(|until| Instant::now() < until);
        // A dropped press was a press all the same.
        self.untouched &= !dropped;
        dropped
    }

    /// After each press. An app installed over SSH shows up on the next visit to Home or Apps.
    pub(crate) fn screen_changed(&mut self, before: Screen, after: Screen) {
        // Only from Home is it opened: Back and an app's end return to it.
        self.untouched = before == Screen::Home && after == Screen::Apps;
        if before != after && matches!(after, Screen::Home | Screen::Apps) {
            self.refresh_wanted = true;
        }
    }
}

impl Ui {
    /// The installed apps as just read. True if anything changed. The same row stays in focus.
    pub fn set_apps(&mut self, m: &mut AppModel, list: Vec<AppRow>) -> bool {
        let changed = self.apps.list != list;
        if changed {
            self.change_apps(m, |apps| apps.list = list);
        }
        changed
    }

    /// The files that wait to be installed, as just found. True if anything changed.
    pub fn set_waiting(&mut self, m: &mut AppModel, files: Vec<WaitingRow>) -> bool {
        let changed = self.apps.waiting != files;
        if changed {
            self.change_apps(m, |apps| apps.waiting = files);
        }
        changed
    }

    /// Changes what is listed, and keeps the row in focus on Home and Apps, also where they wait
    /// for Back, unless a new file takes the mark. A menu or question goes with what it is about.
    /// If either has gone, or the mark has moved, a press that was meant for it does nothing.
    fn change_apps(&mut self, m: &mut AppModel, change: impl FnOnce(&mut AppsView)) {
        let keys = |ui: &Ui, m: &AppModel| {
            let shelves = ui.home_shelves(m, &m.library.tracks);
            let home = pages::home_rows(&m.settings, shelves);
            let keys = |rows: Vec<Item>| rows.into_iter().map(|r| r.key).collect::<Vec<_>>();
            (keys(home), keys(apps_page(ui).rows))
        };
        let before = keys(self, m);
        let files: Vec<(String, String)> = self
            .apps
            .waiting
            .iter()
            .map(|w| (file_key(w), format!("app:{}", w.id)))
            .collect();
        change(&mut self.apps);
        let after = keys(self, m);
        // The row's new place, and whether it is the same row.
        let place = |screen: Screen, filter: &str, at: usize| {
            let (before, after) = match screen {
                Screen::Home => (&before.0, &after.0),
                Screen::Apps if filter.is_empty() => (&before.1, &after.1),
                _ => return (at, true),
            };
            let Some(key) = before.get(at) else {
                return (at, true);
            };
            if let Some(at) = after.iter().position(|k| k == key) {
                return (at, true);
            }
            // An installed file's row becomes the app's.
            let app = files.iter().find(|(file, _)| file == key);
            let app = app.and_then(|(_, app)| after.iter().position(|k| k == app));
            (app.unwrap_or(at.min(after.len().saturating_sub(1))), false)
        };
        let (screen, nav) = (m.screen, &mut m.navigation);
        for frame in nav.history.iter_mut().chain(&mut nav.remembered) {
            frame.focus = place(frame.screen, &frame.filter, frame.focus).0;
        }
        let (focus, same) = place(screen, &nav.filter, nav.focus);
        nav.focus = focus;
        let open = screen == Screen::Apps && nav.modal == Some(Modal::ContextMenu);
        let gone = open && self.apps.menu(nav.context_key.as_deref()).is_empty();
        if gone {
            Self::close_modal(m);
        }
        let moved = self.mark_new(m);
        if gone || !same || moved {
            self.apps.settling = Some(Instant::now() + SETTLE);
        }
    }

    /// Marks the first file not found before: where Apps will be opened, or on it while nothing
    /// has been pressed. True if the mark moved under the owner's eyes.
    fn mark_new(&mut self, m: &mut AppModel) -> bool {
        let apps = &mut self.apps;
        // The files' rows come first, so this is the row's place.
        let new = apps
            .offered()
            .position(|w| !apps.seen.contains(&file_key(w)));
        apps.seen = apps.waiting.iter().map(file_key).collect();
        let Some(at) = new else {
            return false;
        };
        let nav = &mut m.navigation;
        if m.screen != Screen::Apps || !nav.filter.is_empty() {
            let list = |f: &NavigationFrame| f.screen == Screen::Apps && f.filter.is_empty();
            nav.remembered.retain(|f| !list(f));
            nav.remembered.push(NavigationFrame {
                screen: Screen::Apps,
                focus: at,
                scroll: 0,
                filter: String::new(),
            });
        } else if apps.untouched {
            nav.scroll = 0;
            return std::mem::replace(&mut nav.focus, at) != at;
        }
        false
    }

    /// Select on a row of the Apps screen: starts the app, or asks about the file. Asked before
    /// `route`, whose names an app may share.
    pub(crate) fn select_mogrix_app(&mut self, m: &mut AppModel, key: &str) -> Option<Effect> {
        if let Some(id) = key.strip_prefix("app:") {
            let launch = reborn_core::AppsRequest::Launch(id.into());
            return Some(Effect::MogrixApps(launch));
        }
        if key.starts_with(DOCUMENT) {
            return Some(self.open_document(m, key));
        }
        if !key.starts_with(FILE) {
            return None;
        }
        let file = self.apps.offered().find(|w| file_key(w) == key).cloned();
        if let Some(file) = file {
            if let Some((_, why)) = file.fit.refusal() {
                self.flash(why);
            } else if self.apps.busy() {
                self.flash(self.apps.busy_line());
            } else {
                self.ask_about_app(m, Question::Install(file));
            }
        }
        Some(Effect::None)
    }

    fn ask_about_app(&mut self, m: &mut AppModel, question: Question) {
        self.apps.question = Some(question);
        // The first answer, No, is in focus.
        Self::open_modal(m, Modal::ContextMenu);
        m.navigation.context_target = None;
        m.navigation.context_key = Some(QUESTION.into());
    }

    fn open_question(&self, m: &AppModel) -> Option<&Question> {
        let nav = &m.navigation;
        let open = m.screen == Screen::Apps
            && nav.modal == Some(Modal::ContextMenu)
            && nav.context_key.as_deref() == Some(QUESTION);
        self.apps.question.as_ref().filter(|_| open)
    }

    /// Select in the menu of an app, or on an answer.
    pub(crate) fn app_menu_action(&mut self, m: &mut AppModel, choice: &str) -> Effect {
        use reborn_core::AppsRequest::{Install, Remove};
        let question = self.open_question(m).cloned();
        let key = m.navigation.context_key.take().unwrap_or_default();
        Self::close_modal(m);
        let yes = choice == "app_yes";
        match question {
            None if choice == "app_remove" => {
                let app = key.strip_prefix("app:").and_then(|id| self.apps.app(id));
                if let Some(app) = app.cloned() {
                    self.ask_about_app(m, Question::Remove(app));
                }
            }
            Some(Question::Remove(app)) if yes => self.ask_about_app(m, Question::SavedData(app)),
            // The manager corrects both marks if it could not begin.
            Some(Question::Install(file)) if yes && !self.apps.busy() => {
                self.apps.installing = Some(file.path.clone());
                return Effect::MogrixApps(Install(file.path));
            }
            Some(Question::SavedData(app)) if !self.apps.busy() => {
                self.apps.removing = Some(app.id.clone());
                let (id, state) = (app.id, yes);
                return Effect::MogrixApps(Remove { id, state });
            }
            _ => {}
        }
        Effect::None
    }

    /// Shows the documents that this app can be started with, and has them looked for.
    pub fn show_documents(&mut self, m: &mut AppModel, id: &str, name: &str, folder: &str) {
        let list = format!("{id}{NAME}{name}");
        let documents = &mut self.apps.documents;
        if documents.list != list || documents.folder != folder {
            *documents = Documents {
                list: list.clone(),
                folder: folder.to_owned(),
                ..Documents::default()
            };
        }
        self.apps.refresh_wanted = true;
        Self::go(m, Screen::Apps, list);
    }

    /// The documents of this app as just found. True if anything changed. The same one stays in
    /// focus. If it has gone, a press that was meant for it does nothing.
    pub fn set_documents(&mut self, m: &mut AppModel, id: &str, files: &[DocumentRow]) -> bool {
        let documents = &mut self.apps.documents;
        let rows = document_rows(files);
        if owner(&documents.list) != id || documents.rows.as_ref() == Some(&rows) {
            return false;
        }
        let before = documents.rows.take().unwrap_or_default();
        let place = |at: usize| {
            let Some(row) = before.get(at) else {
                return (at, true);
            };
            let same = rows.iter().position(|r| r.key == row.key);
            let last = rows.len().saturating_sub(1);
            (same.unwrap_or(at.min(last)), same.is_some())
        };
        let nav = &mut m.navigation;
        for frame in nav.history.iter_mut().chain(&mut nav.remembered) {
            if frame.screen == Screen::Apps && frame.filter == documents.list {
                frame.focus = place(frame.focus).0;
            }
        }
        if m.screen == Screen::Apps && nav.filter == documents.list {
            let (focus, same) = place(nav.focus);
            nav.focus = focus;
            if !same {
                self.apps.settling = Some(Instant::now() + SETTLE);
            }
        }
        documents.paths = files.iter().map(|f| f.path.clone()).collect();
        documents.rows = Some(rows);
        true
    }

    /// The app whose documents are on the screen has gone, or opens none any more.
    pub fn leave_documents(&mut self, m: &mut AppModel) {
        Self::close_modal(m);
        Self::back(m);
    }

    fn open_document(&self, m: &AppModel, key: &str) -> Effect {
        let documents = &self.apps.documents;
        let mut rows = documents.rows.iter().flatten();
        let at = rows.position(|row| row.key == key);
        let path = at.and_then(|at| documents.paths.get(at));
        match (self.apps.listed_app(m), path) {
            (Some(id), Some(path)) => Effect::MogrixApps(reborn_core::AppsRequest::Open {
                id: id.to_owned(),
                document: path.clone(),
            }),
            _ => Effect::None,
        }
    }

    /// An app takes the screen.
    pub fn show_app(&mut self, m: &mut AppModel, name: &str) {
        self.apps.running = Some(name.to_owned());
        self.apps.has_frame = false;
        self.apps.preparing = false;
        Self::go(m, Screen::AppRunning, "");
    }

    /// The app is gone: back to where it was started from, saying why if there is a reason.
    pub fn leave_app(&mut self, m: &mut AppModel, message: Option<&str>) {
        self.apps.running = None;
        self.apps.has_frame = false;
        self.apps.preparing = false;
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
#[path = "ui_mogrix_apps_documents_tests.rs"]
mod documents_tests;

#[cfg(test)]
#[path = "ui_mogrix_apps_draw_tests.rs"]
mod draw_tests;

#[cfg(test)]
#[path = "ui_mogrix_apps_quick_tests.rs"]
mod quick_tests;

#[cfg(test)]
#[path = "ui_mogrix_apps_install_tests.rs"]
mod install_tests;
