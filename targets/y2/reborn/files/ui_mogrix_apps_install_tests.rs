//! Installing, updating and removing apps with only the wheel, Select, a held Select and Back.
use super::*;
use crate::skin::tests::{compile_test, LIST};
use crate::tests::drawn_text;
use reborn_core::AppsRequest;
use reborn_graphics::Quad;

const NOT_SIGNED: &str = "This app isn't signed for this player";
/// 32 characters each, the most an app may have.
const LONG_NAME: &str = "Nonograms and Number Puzzles Pro";
const LONG_VERSION: &str = "2026.12.23-beta.10+nightly.build";

fn app(id: &str, name: &str, version: &str) -> AppRow {
    AppRow {
        id: id.into(),
        name: name.into(),
        version: version.into(),
    }
}

fn file(id: &str, name: &str, version: &str) -> WaitingRow {
    WaitingRow {
        path: format!("/media/sd/Apps/{id}-{version}.run").into(),
        fit: Fit::Good,
        id: id.into(),
        name: name.into(),
        version: version.into(),
        size: 3_400_000,
        may: String::new(),
    }
}

fn untrusted() -> WaitingRow {
    WaitingRow {
        path: "/media/sd/Apps/odd.run".into(),
        name: "odd.run".into(),
        size: 9_000,
        ..WaitingRow::default()
    }
}

fn breakout() -> AppRow {
    app("lbreakouthd", "LBreakoutHD", "1.2.4")
}

/// The Apps screen, opened from Home, with these apps and files.
fn on_apps(list: &[AppRow], waiting: &[WaitingRow]) -> (Ui, AppModel) {
    let (mut ui, mut m) = on_home();
    ui.set_apps(&mut m, list.to_vec());
    ui.set_waiting(&mut m, waiting.to_vec());
    focus(&mut ui, &mut m, "Apps");
    press(&mut ui, &mut m);
    assert_eq!(m.screen, Screen::Apps);
    (ui, m)
}

fn on_home() -> (Ui, AppModel) {
    let m = AppModel {
        screen: Screen::Home,
        ..Default::default()
    };
    (Ui::default(), m)
}

/// What the screen's rows say: `label | secondary`.
fn rows(ui: &Ui, m: &AppModel) -> Vec<String> {
    let rows = ui.rows(m, &[]).into_iter();
    rows.map(|r| format!("{} | {}", r.label, r.secondary))
        .collect()
}

/// The same for the open menu or question.
fn choices(ui: &Ui, m: &AppModel) -> Vec<String> {
    let rows = ui.modal_rows(m, &[]).into_iter();
    rows.map(|r| r.label).collect()
}

fn focused(ui: &Ui, m: &AppModel) -> String {
    let rows = ui.rows(m, &[]);
    rows.get(m.navigation.focus)
        .map(|r| format!("{} | {}", r.label, r.secondary))
        .unwrap_or_default()
}

/// Turns the wheel to the row that starts with this.
fn focus(ui: &mut Ui, m: &mut AppModel, row: &str) {
    let all = rows(ui, m);
    let at = all.iter().position(|r| r.starts_with(row));
    let at = at.unwrap_or_else(|| panic!("no row {row}: {all:?}"));
    while m.navigation.focus < at {
        turn(ui, m);
    }
    while m.navigation.focus > at {
        ui.model_action(m, Action::WheelCounterClockwise(1));
    }
}

fn turn(ui: &mut Ui, m: &mut AppModel) {
    assert_eq!(
        ui.model_action(m, Action::WheelClockwise(1)),
        Effect::None,
        "the wheel only moves"
    );
}

fn press(ui: &mut Ui, m: &mut AppModel) -> Effect {
    ui.model_action(m, Action::Select)
}

fn hold(ui: &mut Ui, m: &mut AppModel) {
    assert_eq!(ui.model_action(m, Action::ContextMenu), Effect::None);
}

fn back(ui: &mut Ui, m: &mut AppModel) {
    assert_eq!(ui.model_action(m, Action::Back), Effect::None);
}

/// Without spaces, as the drawn text has none between its lines.
fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn drawn(ui: &Ui, m: &AppModel) -> String {
    squeeze(&drawn_text(&ui.draw(m, &[], false)))
}

/// All of these are drawn. What follows a heading is looked for after it, not in the list below.
fn assert_drawn(ui: &Ui, m: &AppModel, words: &[&str]) {
    let mut drawn = drawn(ui, m);
    for words in words {
        let at = drawn.find(&squeeze(words));
        let at = at.unwrap_or_else(|| panic!("{words} not in {drawn}"));
        if words.ends_with('?') || *words == "Options" {
            drawn.drain(..at);
        }
    }
}

fn skins() -> [Option<std::rc::Rc<crate::skin::Skin>>; 2] {
    [None, Some(std::rc::Rc::new(compile_test(LIST).unwrap()))]
}

fn install(file: &WaitingRow) -> Effect {
    Effect::MogrixApps(AppsRequest::Install(file.path.clone()))
}

fn remove(id: &str, state: bool) -> Effect {
    let id = id.into();
    Effect::MogrixApps(AppsRequest::Remove { id, state })
}

/// Opens the question about removing LBreakoutHD.
fn ask_to_remove(ui: &mut Ui, m: &mut AppModel) {
    focus(ui, m, "LBreakoutHD");
    hold(ui, m);
    assert_eq!(choices(ui, m), ["Remove"]);
    assert_eq!(press(ui, m), Effect::None, "it asks first");
}

#[test]
fn waiting_file_is_listed_as_install_or_update() {
    let new = file("chess", "Chess", "0.9");
    let newer = file("lbreakouthd", "LBreakoutHD", "1.3");
    let (mut ui, mut m) = on_apps(&[breakout()], &[new.clone(), newer.clone(), untrusted()]);
    let expected = [
        "Chess | Install",
        "LBreakoutHD | Update",
        "odd.run | Not signed",
        "LBreakoutHD | 1.2.4",
    ];
    assert_eq!(rows(&ui, &m), expected);
    for skin in skins() {
        ui.skin = skin;
        assert_drawn(&ui, &m, &["Chess", "odd.run"]);
    }
    // Where two rows would say the same, the version tells them apart.
    let newest = file("lbreakouthd", "LBreakoutHD", "1.4");
    ui.set_waiting(&mut m, vec![newer, newest]);
    let expected = [
        "LBreakoutHD | Update 1.3",
        "LBreakoutHD | Update 1.4",
        "LBreakoutHD | 1.2.4",
    ];
    assert_eq!(rows(&ui, &m), expected);
}

#[test]
fn confirmation_shows_what_the_app_may_do() {
    let may = "Can use the network, read the SD card and open files in Books.";
    let asks = |id: &str, name: &str| WaitingRow {
        may: may.into(),
        ..file(id, name, "1.3")
    };
    let waiting = [asks("chess", "Chess"), asks("lbreakouthd", "LBreakoutHD")];
    for (name, title) in [
        ("Chess", "Install This App?"),
        ("LBreakoutHD", "Update This App?"),
    ] {
        let (mut ui, mut m) = on_apps(&[breakout()], &waiting);
        focus(&mut ui, &mut m, name);
        assert_eq!(press(&mut ui, &mut m), Effect::None);
        for skin in skins() {
            ui.skin = skin;
            assert_drawn(&ui, &m, &[title, name, "Can use the network", "Books."]);
        }
    }
}

#[test]
fn confirmation_shows_name_version_and_size() {
    let new = file("chess", "Chess", "0.9");
    let newer = file("lbreakouthd", "LBreakoutHD", "1.3");
    let (mut ui, mut m) = on_apps(&[breakout()], &[new, newer]);
    focus(&mut ui, &mut m, "Chess");
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(m.screen, Screen::Apps);
    let shown = [
        "Install This App?",
        "Chess",
        "Version 0.9",
        "3.4 MB",
        "Cancel",
        "Install",
    ];
    for skin in skins() {
        ui.skin = skin;
        assert_drawn(&ui, &m, &shown);
        assert_eq!(crate::focus_target_count(&ui.draw(&m, &[], false)), 1);
    }
    back(&mut ui, &mut m);
    assert!(!drawn(&ui, &m).contains("InstallThisApp?"));
    focus(&mut ui, &mut m, "LBreakoutHD | Update");
    press(&mut ui, &mut m);
    let shown = [
        "Update This App?",
        "LBreakoutHD",
        "Version 1.3",
        "Installed: 1.2.4",
        "3.4 MB",
        "Update",
    ];
    assert_drawn(&ui, &m, &shown);
}

#[test]
fn cancel_is_the_default() {
    let new = file("chess", "Chess", "0.9");
    let (mut ui, mut m) = on_apps(&[], &[new]);
    // Also after Install was in focus the last time.
    for _ in 0..2 {
        press(&mut ui, &mut m);
        assert_eq!(choices(&ui, &m), ["Cancel", "Install"]);
        assert_eq!(m.navigation.modal_focus, 0);
        assert_eq!(press(&mut ui, &mut m), Effect::None);
        assert_eq!(m.navigation.modal, None);
        press(&mut ui, &mut m);
        turn(&mut ui, &mut m);
        assert_eq!(m.navigation.modal_focus, 1);
        back(&mut ui, &mut m);
        assert_eq!((m.screen, &m.navigation.modal), (Screen::Apps, &None));
    }
    assert_eq!(ui.apps.installing, None);
}

#[test]
fn confirming_sends_install() {
    let new = file("chess", "Chess", "0.9");
    let newer = file("lbreakouthd", "LBreakoutHD", "1.3");
    for (row, file) in [("Chess", &new), ("LBreakoutHD | Update", &newer)] {
        let (mut ui, mut m) = on_apps(&[breakout()], &[new.clone(), newer.clone()]);
        focus(&mut ui, &mut m, row);
        press(&mut ui, &mut m);
        turn(&mut ui, &mut m);
        assert_eq!(press(&mut ui, &mut m), install(file));
        assert_eq!((m.screen, &m.navigation.modal), (Screen::Apps, &None));
        assert!(focused(&ui, &m).ends_with("Installing…"));
        assert_eq!(press(&mut ui, &mut m), Effect::None, "only once");
    }
}

#[test]
fn untrusted_cannot_be_installed() {
    let (mut ui, mut m) = on_apps(&[], &[untrusted()]);
    assert_eq!(rows(&ui, &m), ["odd.run | Not signed"]);
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(m.navigation.modal, None, "there is nothing to confirm");
    assert_eq!(ui.notice, NOT_SIGNED);
    hold(&mut ui, &mut m);
    assert_eq!(m.navigation.modal, None);
}

#[test]
fn a_file_that_cannot_be_installed_says_why() {
    for (fit, row, told) in [
        (
            Fit::Newer,
            "odd.run | Needs newer system",
            "This app needs a newer system",
        ),
        (
            Fit::Unfit,
            "odd.run | Not for this player",
            "This app doesn't work on this player",
        ),
        (
            Fit::Unreadable,
            "odd.run | Can't be read",
            "The player isn't allowed to read this file",
        ),
    ] {
        let file = WaitingRow { fit, ..untrusted() };
        let (mut ui, mut m) = on_apps(&[], &[file]);
        assert_eq!(rows(&ui, &m), [row]);
        for skin in skins() {
            ui.skin = skin;
            assert_drawn(&ui, &m, &["odd.run"]);
        }
        let named = WaitingRow {
            name: "quartz-0.1.0-12ab34cd.run".into(),
            fit,
            ..untrusted()
        };
        ui.set_waiting(&mut m, vec![named]);
        let (_, whole) = row.split_once(" | ").unwrap();
        ui.skin = None; // The test skin has no such column.
        assert_drawn(&ui, &m, &["quartz-0.1.0-12ab34cd.run", whole]);
        assert_eq!(press(&mut ui, &mut m), Effect::None);
        assert_eq!(m.navigation.modal, None, "there is nothing to confirm");
        assert_eq!(ui.notice, told);
    }
}

#[test]
fn hold_select_offers_remove() {
    let (mut ui, mut m) = on_apps(&[breakout()], &[file("chess", "Chess", "0.9")]);
    focus(&mut ui, &mut m, "LBreakoutHD");
    hold(&mut ui, &mut m);
    assert_eq!(m.navigation.modal, Some(Modal::ContextMenu));
    assert_eq!(choices(&ui, &m), ["Remove"]);
    for skin in skins() {
        ui.skin = skin;
        assert_drawn(&ui, &m, &["Options", "LBreakoutHD 1.2.4", "Remove"]);
    }
    back(&mut ui, &mut m);
    // A file is not an app yet.
    focus(&mut ui, &mut m, "Chess");
    hold(&mut ui, &mut m);
    assert_eq!(m.navigation.modal, None);
}

#[test]
fn remove_asks_about_saved_data() {
    let (mut ui, mut m) = on_apps(&[breakout()], &[]);
    // No is the default, and Back is No as well.
    ask_to_remove(&mut ui, &mut m);
    assert_eq!(choices(&ui, &m), ["Cancel", "Remove"]);
    assert_eq!(m.navigation.modal_focus, 0);
    let shown = ["Remove This App?", "LBreakoutHD", "Version 1.2.4"];
    assert_drawn(&ui, &m, &shown);
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(m.navigation.modal, None);
    for state in [false, true] {
        ask_to_remove(&mut ui, &mut m);
        turn(&mut ui, &mut m);
        assert_eq!(press(&mut ui, &mut m), Effect::None, "one more question");
        assert_eq!(choices(&ui, &m), ["Keep Saved Data", "Delete Saved Data"]);
        assert_eq!(m.navigation.modal_focus, 0);
        for skin in skins() {
            ui.skin = skin;
            let shown = ["Keep Its Saved Data?", "LBreakoutHD", "Back cancels"];
            assert_drawn(&ui, &m, &shown);
        }
        ui.skin = None;
        // Back removes nothing.
        back(&mut ui, &mut m);
        assert_eq!((m.screen, &m.navigation.modal), (Screen::Apps, &None));
        ask_to_remove(&mut ui, &mut m);
        turn(&mut ui, &mut m);
        press(&mut ui, &mut m);
        if state {
            turn(&mut ui, &mut m);
        }
        assert_eq!(press(&mut ui, &mut m), remove("lbreakouthd", state));
        assert_eq!(m.navigation.modal, None);
        assert_eq!(rows(&ui, &m), ["LBreakoutHD | Removing…"]);
        ui.apps.removing = None;
    }
}

#[test]
fn apps_row_shows_on_home_when_a_file_is_waiting() {
    for waiting in [file("chess", "Chess", "0.9"), untrusted()] {
        let (mut ui, mut m) = on_home();
        let before = rows(&ui, &m);
        assert!(!before.contains(&"Apps | ".to_owned()));
        focus(&mut ui, &mut m, "Settings");
        assert!(ui.set_waiting(&mut m, vec![waiting]));
        let mut expected = before.clone();
        // Before Search and Settings, in the place Home has for it.
        expected.insert(before.len() - 2, "Apps | ".into());
        assert_eq!(rows(&ui, &m), expected);
        assert_eq!(focused(&ui, &m), "Settings | ", "the same row in focus");
        ui.set_waiting(&mut m, vec![]);
        assert_eq!(rows(&ui, &m), before);
        assert_eq!(focused(&ui, &m), "Settings | ");
    }
}

#[test]
fn home_and_apps_keep_their_row_while_covered() {
    // From Settings and from another list, Back finds the row that was left.
    let (mut ui, mut m) = on_home();
    focus(&mut ui, &mut m, "Settings");
    press(&mut ui, &mut m);
    assert_eq!(m.screen, Screen::Settings);
    ui.set_waiting(&mut m, vec![file("chess", "Chess", "0.9")]);
    back(&mut ui, &mut m);
    assert_eq!(focused(&ui, &m), "Settings | ");

    let (mut ui, mut m) = on_apps(&[breakout()], &[]);
    ui.model_action(&mut m, Action::ShowNowPlaying);
    assert_eq!(m.screen, Screen::NowPlaying);
    ui.set_apps(&mut m, vec![app("chess", "Chess", "0.9"), breakout()]);
    back(&mut ui, &mut m);
    assert_eq!(focused(&ui, &m), "LBreakoutHD | 1.2.4");
    // Also when Apps is left and opened again.
    back(&mut ui, &mut m);
    ui.set_apps(&mut m, vec![breakout()]);
    press(&mut ui, &mut m);
    assert_eq!(focused(&ui, &m), "LBreakoutHD | 1.2.4");
}

#[test]
fn an_installed_file_is_not_offered_again() {
    let same = file("lbreakouthd", "LBreakoutHD", "1.2.4");
    let (mut ui, mut m) = on_apps(&[], std::slice::from_ref(&same));
    assert_eq!(rows(&ui, &m), ["LBreakoutHD | Install"]);
    ui.set_apps(&mut m, vec![breakout()]);
    assert_eq!(rows(&ui, &m), ["LBreakoutHD | 1.2.4"]);
    // It is there for another install once the app is gone.
    ui.set_apps(&mut m, vec![]);
    assert_eq!(rows(&ui, &m), ["LBreakoutHD | Install"]);
}

#[test]
fn nothing_more_is_offered_while_installing() {
    let new = file("chess", "Chess", "0.9");
    let other = file("go", "Go", "2");
    let (mut ui, mut m) = on_apps(&[breakout()], &[new.clone(), other]);
    ui.apps.installing = Some(new.path.clone());
    let expected = ["Chess | Installing…", "Go | Install", "LBreakoutHD | 1.2.4"];
    assert_eq!(rows(&ui, &m), expected);
    for row in ["Chess", "Go"] {
        focus(&mut ui, &mut m, row);
        ui.notice.clear();
        assert_eq!(press(&mut ui, &mut m), Effect::None);
        assert_eq!(m.navigation.modal, None, "no question for {row}");
        assert_ne!(ui.notice, "", "it says why");
    }
    focus(&mut ui, &mut m, "LBreakoutHD");
    hold(&mut ui, &mut m);
    assert_eq!(m.navigation.modal, None, "nothing is removed meanwhile");
    // Other apps can be played.
    let launch = Effect::MogrixApps(AppsRequest::Launch("lbreakouthd".into()));
    assert_eq!(press(&mut ui, &mut m), launch);
    // The same while an app is being removed.
    ui.apps.installing = None;
    ui.apps.removing = Some("lbreakouthd".into());
    focus(&mut ui, &mut m, "Go");
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(m.navigation.modal, None);
    ui.apps.removing = None;
    press(&mut ui, &mut m);
    assert_eq!(choices(&ui, &m), ["Cancel", "Install"]);
}

#[test]
fn a_question_goes_with_what_it_is_about() {
    let new = file("chess", "Chess", "0.9");
    let gone: [fn(&mut Ui, &mut AppModel); 3] = [
        |ui, m| _ = ui.set_waiting(m, vec![]),
        // Another version has taken the file's name.
        |ui, m| {
            let mut other = file("chess", "Chess", "0.9");
            other.version = "1.0".into();
            ui.set_waiting(m, vec![other]);
        },
        |ui, m| _ = ui.set_apps(m, vec![app("chess", "Chess", "0.9"), breakout()]),
    ];
    for change in gone {
        let (mut ui, mut m) = on_apps(&[breakout()], std::slice::from_ref(&new));
        focus(&mut ui, &mut m, "Chess");
        press(&mut ui, &mut m);
        turn(&mut ui, &mut m);
        change(&mut ui, &mut m);
        assert_eq!(m.navigation.modal, None);
        // A press that was on its way does nothing, neither here nor there.
        assert_eq!(press(&mut ui, &mut m), Effect::None);
        assert_eq!((m.screen, &m.navigation.modal), (Screen::Apps, &None));
    }
    // The menu and both questions about an app that goes away.
    for step in 0..3 {
        let (mut ui, mut m) = on_apps(&[breakout(), app("chess", "Chess", "0.9")], &[]);
        hold(&mut ui, &mut m);
        for _ in 0..step {
            press(&mut ui, &mut m);
            turn(&mut ui, &mut m);
        }
        assert!(m.navigation.modal.is_some());
        ui.set_apps(&mut m, vec![app("chess", "Chess", "0.9")]);
        assert_eq!(m.navigation.modal, None, "step {step}");
        assert_eq!(press(&mut ui, &mut m), Effect::None, "step {step}");
        // After a moment the row in focus takes a press again.
        ui.apps.settling = None;
        let launch = Effect::MogrixApps(AppsRequest::Launch("chess".into()));
        assert_eq!(press(&mut ui, &mut m), launch);
    }
    // What does not concern the question leaves it open.
    let (mut ui, mut m) = on_apps(&[breakout()], std::slice::from_ref(&new));
    focus(&mut ui, &mut m, "Chess");
    press(&mut ui, &mut m);
    turn(&mut ui, &mut m);
    ui.set_waiting(
        &mut m,
        vec![file("asteroids", "Asteroids", "1"), new.clone()],
    );
    ui.set_apps(&mut m, vec![]);
    assert_eq!(press(&mut ui, &mut m), install(&new));
}

#[test]
fn a_press_never_lands_on_another_row() {
    let (chess, go) = (app("chess", "Chess", "1"), app("go", "Go", "1"));
    let launch = |id: &str| Effect::MogrixApps(AppsRequest::Launch(id.into()));
    let (mut ui, mut m) = on_apps(&[chess.clone(), go.clone()], &[]);
    focus(&mut ui, &mut m, "Go");
    // One comes in above it, and one goes.
    ui.set_apps(&mut m, vec![breakout(), chess.clone(), go.clone()]);
    assert_eq!(press(&mut ui, &mut m), launch("go"));
    ui.set_apps(&mut m, vec![go.clone()]);
    assert_eq!(press(&mut ui, &mut m), launch("go"));
    // Its own row goes: a press, short or held, does nothing for a moment.
    ui.set_apps(&mut m, vec![chess.clone()]);
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    hold(&mut ui, &mut m);
    assert_eq!(m.navigation.modal, None);
    let moment = ui.apps.settling.expect("a moment that ends");
    assert!(moment <= Instant::now() + Duration::from_secs(1));
    ui.apps.settling = Some(Instant::now());
    assert_eq!(press(&mut ui, &mut m), launch("chess"));

    // An installed file's row becomes the app's, wherever that is.
    let new = file("lbreakouthd", "LBreakoutHD", "1.2.4");
    let (mut ui, mut m) = on_apps(std::slice::from_ref(&chess), std::slice::from_ref(&new));
    focus(&mut ui, &mut m, "LBreakoutHD");
    ui.set_apps(&mut m, vec![breakout(), chess]);
    assert_eq!(focused(&ui, &m), "LBreakoutHD | 1.2.4");
    assert_eq!(press(&mut ui, &mut m), Effect::None);
}

#[test]
fn the_longest_words_are_whole() {
    let new = file("long", LONG_NAME, LONG_VERSION);
    let old = app("long", LONG_NAME, "2025.01.02-beta.10+nightly.build");
    let version = format!("Version {LONG_VERSION}");
    let inside = |ui: &Ui, m: &AppModel| {
        let quads: Vec<Quad> = ui.draw(m, &[], false);
        let glyph = |q: &&Quad| !drawn_text(std::slice::from_ref(*q)).is_empty();
        for q in quads.iter().filter(glyph) {
            assert!(q.y >= 0. && q.y + q.h <= 360. && q.x >= 0. && q.x + q.w <= 480.);
        }
    };
    let (mut ui, mut m) = on_apps(std::slice::from_ref(&old), std::slice::from_ref(&new));
    assert_drawn(&ui, &m, &[LONG_NAME, "Update"]);
    for skin in skins() {
        ui.skin = skin;
        focus(&mut ui, &mut m, &format!("{LONG_NAME} | Update"));
        press(&mut ui, &mut m);
        let installed = format!("Installed: {}", old.version);
        assert_drawn(
            &ui,
            &m,
            &[
                "Update This App?",
                LONG_NAME,
                &version,
                &installed,
                "3.4 MB",
            ],
        );
        inside(&ui, &m);
        back(&mut ui, &mut m);
        // The file's row has the same name, so the app's is found by its key.
        let rows = ui.rows(&m, &[]);
        let at = rows.iter().position(|r| r.key == "app:long").unwrap();
        while m.navigation.focus < at {
            turn(&mut ui, &mut m);
        }
        while m.navigation.focus > at {
            ui.model_action(&mut m, Action::WheelCounterClockwise(1));
        }
        hold(&mut ui, &mut m);
        if ui.skin.is_none() {
            assert_drawn(&ui, &m, &["Options", LONG_NAME, "Remove"]);
        }
        press(&mut ui, &mut m);
        assert_drawn(&ui, &m, &["Remove This App?", LONG_NAME, &old.version]);
        inside(&ui, &m);
        turn(&mut ui, &mut m);
        press(&mut ui, &mut m);
        assert_drawn(&ui, &m, &["Keep Its Saved Data?", LONG_NAME]);
        inside(&ui, &m);
        back(&mut ui, &mut m);
    }
}

#[test]
fn a_question_gives_way_to_reborns_own() {
    let (mut ui, mut m) = on_apps(&[], &[file("chess", "Chess", "0.9")]);
    press(&mut ui, &mut m);
    turn(&mut ui, &mut m);
    // The Quick Menu takes its place, and closing that does not bring it back.
    ui.model_action(&mut m, Action::PowerHold);
    ui.model_action(&mut m, Action::PowerHoldCancel);
    assert_eq!(m.navigation.modal, Some(Modal::QuickMenu));
    assert!(!drawn(&ui, &m).contains("InstallThisApp?"));
    back(&mut ui, &mut m);
    assert_eq!((m.screen, &m.navigation.modal), (Screen::Apps, &None));
    // In the dark nothing is confirmed.
    press(&mut ui, &mut m);
    turn(&mut ui, &mut m);
    m.screen_off = true;
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(ui.apps.installing, None);
}

/// What the Apps screen lists with this version installed and a file of that one waiting.
fn listed(installed: &str, waiting: &str) -> Vec<String> {
    let installed = app("chess", "Chess", installed);
    let (ui, m) = on_apps(&[installed], &[file("chess", "Chess", waiting)]);
    rows(&ui, &m)
}

fn assert_offered(installed: &str, waiting: &str) {
    let expected = ["Chess | Update".into(), format!("Chess | {installed}")];
    assert_eq!(listed(installed, waiting), expected, "{waiting:?} waits");
}

fn assert_hidden(installed: &str, waiting: &str) {
    let expected = [format!("Chess | {installed}")];
    assert_eq!(listed(installed, waiting), expected, "{waiting:?} waits");
}

#[test]
fn an_older_file_is_not_offered() {
    for (newer, older) in [
        ("1.10", "1.9"),
        ("1.2.4", "1.2.3"),
        ("1.2.1", "1.2"),
        ("2.0-1", "1.9+7"),
        // A part that only differs in its zeros, or is empty on both sides, decides nothing.
        ("1.2.5", "1.02.1"),
        ("1.2.1", "1.02"),
        ("1..3", "1..2"),
    ] {
        assert_hidden(newer, older);
        assert_offered(older, newer);
    }
    // It does not count when rows are told apart by version.
    let (old, new) = (file("chess", "Chess", "1.2"), file("chess", "Chess", "1.4"));
    let (mut ui, mut m) = on_apps(&[app("chess", "Chess", "1.3")], &[old.clone(), new]);
    assert_eq!(rows(&ui, &m), ["Chess | Update", "Chess | 1.3"]);
    // One that is being installed stays.
    ui.apps.installing = Some(old.path.clone());
    let shown = rows(&ui, &m);
    assert_eq!(shown[0], "Chess | Installing…", "{shown:?}");
    // With only an older file, Home's Apps row still leads to the app.
    ui.apps.installing = None;
    // Off the file's row, which goes: a press would rest.
    focus(&mut ui, &mut m, "Chess | 1.3");
    ui.set_waiting(&mut m, vec![old]);
    back(&mut ui, &mut m);
    focus(&mut ui, &mut m, "Apps");
    press(&mut ui, &mut m);
    assert_eq!(rows(&ui, &m), ["Chess | 1.3"]);
}

#[test]
fn an_unclear_order_is_offered() {
    for (one, other) in [
        ("1.0-beta", "1.0"),
        ("a", "b"),
        ("1.x", "1.2"),
        ("1.02", "1.2"),
        ("1.2", "1-2"),
        ("1..2", "1.2"),
        ("1.", "1"),
    ] {
        assert_offered(one, other);
        assert_offered(other, one);
    }
}

#[test]
fn an_older_file_is_offered_once_the_app_is_removed() {
    let (mut ui, mut m) = on_apps(
        &[app("chess", "Chess", "1.10")],
        &[file("chess", "Chess", "1.9")],
    );
    assert_eq!(rows(&ui, &m), ["Chess | 1.10"]);
    ui.set_apps(&mut m, Vec::new());
    assert_eq!(rows(&ui, &m), ["Chess | Install"]);
}

#[test]
fn huge_numbers_do_not_overflow() {
    // 32 digits, the most a version may have, and either side of what 64 bits hold.
    for (newer, older) in [
        (
            "99999999999999999999999999999999",
            "99999999999999999999999999999998",
        ),
        ("10000000000000000000000000000000", "9"),
        ("18446744073709551616", "18446744073709551615"),
        ("1.00000000000000000000000000000002", "1.1"),
    ] {
        assert_hidden(newer, older);
        assert_offered(older, newer);
    }
    // Nothing a version may hold stops the list.
    let odd = [
        ".",
        "..",
        "+-.+-.",
        "0",
        "00.00",
        "1..2",
        "Z+9-a.0",
        "00000000000000000000000000000000",
        "................................",
    ];
    for installed in odd {
        for waiting in odd {
            assert!(!listed(installed, waiting).is_empty());
        }
    }
}

/// As many as the owner's player had: a row after them was off the screen.
#[test]
fn files_to_install_come_before_the_apps() {
    let apps: Vec<AppRow> = (1..=9)
        .map(|n| app(&format!("app{n}"), &format!("App {n}"), "1"))
        .collect();
    let update = file("app9", "App 9", "2");
    let new = file("chess", "Chess", "0.9");
    let (ui, m) = on_apps(&apps, &[update, new]);
    let mut expected = vec!["App 9 | Update".to_owned(), "Chess | Install".to_owned()];
    expected.extend((1..=9).map(|n| format!("App {n} | 1")));
    assert_eq!(rows(&ui, &m), expected);
}

#[test]
fn the_marked_row_stays_marked_when_a_file_appears() {
    let apps = [app("chess", "Chess", "1"), app("go", "Go", "1")];
    let new = file("new", "New", "1");
    // The first row, where the file's comes in, and the last.
    for (id, row) in [("chess", "Chess | 1"), ("go", "Go | 1")] {
        let (mut ui, mut m) = on_apps(&apps, &[]);
        // Away and back: with nothing pressed since Apps opened, the new file would be marked.
        turn(&mut ui, &mut m);
        ui.model_action(&mut m, Action::WheelCounterClockwise(1));
        focus(&mut ui, &mut m, row);
        assert!(ui.set_waiting(&mut m, vec![new.clone()]));
        assert_eq!(rows(&ui, &m), ["New | Install", "Chess | 1", "Go | 1"]);
        assert_eq!(focused(&ui, &m), row);
        let launch = Effect::MogrixApps(AppsRequest::Launch(id.into()));
        assert_eq!(press(&mut ui, &mut m), launch, "at once, on what is marked");
    }
}

#[test]
fn an_unchecked_file_says_so() {
    const SAID: &str = "Could not check this file. Go to Home and open Apps again.";
    let new = file("chess", "Chess", "0.9");
    let unchecked = WaitingRow {
        path: new.path.clone(),
        name: "chess-0.9.run".into(),
        fit: Fit::Unchecked,
        size: new.size,
        ..WaitingRow::default()
    };
    let (mut ui, mut m) = on_apps(&[], std::slice::from_ref(&unchecked));
    assert_eq!(rows(&ui, &m), ["chess-0.9.run | Not checked yet"]);
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(m.navigation.modal, None, "there is nothing to confirm");
    assert_eq!(ui.notice, SAID);
    hold(&mut ui, &mut m);
    assert_eq!(m.navigation.modal, None);

    // A question that is open when the check fails goes, and installs nothing.
    let (mut ui, mut m) = on_apps(&[], std::slice::from_ref(&new));
    press(&mut ui, &mut m);
    turn(&mut ui, &mut m);
    assert_eq!(choices(&ui, &m), ["Cancel", "Install"]);
    ui.set_waiting(&mut m, vec![unchecked]);
    assert_eq!(m.navigation.modal, None);
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(ui.apps.installing, None);
}

/// Nine apps, Apps left with the ninth marked: Home.
fn left_on_the_ninth(waiting: &[WaitingRow]) -> (Ui, AppModel) {
    let apps: Vec<AppRow> = (1..=9)
        .map(|n| app(&format!("app{n}"), &format!("App {n}"), "1"))
        .collect();
    let (mut ui, mut m) = on_apps(&apps, waiting);
    focus(&mut ui, &mut m, "App 9");
    back(&mut ui, &mut m);
    assert_eq!(m.screen, Screen::Home);
    (ui, m)
}

fn open_apps(ui: &mut Ui, m: &mut AppModel) {
    focus(ui, m, "Apps");
    press(ui, m);
    assert_eq!(m.screen, Screen::Apps);
}

/// The marked row, and the first row on the screen.
fn mark(ui: &Ui, m: &AppModel) -> (String, usize) {
    let first = crate::components::list_window(
        m,
        m.navigation.focus,
        crate::screens::visible_rows_for(Screen::Apps),
    );
    (focused(ui, m), first)
}

fn top(row: &str) -> (String, usize) {
    (row.into(), 0)
}

#[test]
fn a_new_file_is_marked_when_apps_opens() {
    let chess = file("chess", "Chess", "0.9");
    // One that cannot be installed has arrived too, and says why when selected.
    for (new, row) in [
        (chess.clone(), "Chess | Install"),
        (untrusted(), "odd.run | Not signed"),
    ] {
        let (mut ui, mut m) = left_on_the_ninth(&[]);
        ui.set_waiting(&mut m, vec![new]);
        open_apps(&mut ui, &mut m);
        assert_eq!(mark(&ui, &m), top(row));
    }
    // The first new one, which need not be the first row. The list was scrolled.
    let (mut ui, mut m) = left_on_the_ninth(std::slice::from_ref(&chess));
    for frame in &mut m.navigation.remembered {
        frame.scroll = 5;
    }
    let go = file("go", "Go", "2");
    ui.set_waiting(&mut m, vec![chess, go]);
    open_apps(&mut ui, &mut m);
    assert_eq!(mark(&ui, &m), top("Go | Install"));
    assert_eq!(m.navigation.scroll, 0);
}

#[test]
fn a_file_found_just_after_opening_is_marked() {
    let (mut ui, mut m) = left_on_the_ninth(&[]);
    open_apps(&mut ui, &mut m);
    assert!(focused(&ui, &m).starts_with("App 9"));
    ui.set_waiting(&mut m, vec![file("chess", "Chess", "0.9")]);
    assert_eq!(mark(&ui, &m), top("Chess | Install"));
    assert_eq!(m.navigation.scroll, 0);
    // A Select on its way was meant for the app.
    assert_eq!(press(&mut ui, &mut m), Effect::None);
    assert_eq!(m.navigation.modal, None);
    // That was a press: what comes later moves nothing.
    let (chess, go) = (file("chess", "Chess", "0.9"), file("go", "Go", "2"));
    ui.set_waiting(&mut m, vec![go, chess]);
    assert_eq!(focused(&ui, &m), "Chess | Install");
}

#[test]
fn a_file_found_after_a_press_moves_nothing() {
    let apps = [app("chess", "Chess", "1"), app("go", "Go", "1")];
    let new = file("new", "New", "1");
    let launch = Effect::MogrixApps(AppsRequest::Launch("go".into()));
    // One turn of the wheel.
    let (mut ui, mut m) = on_apps(&apps, &[]);
    turn(&mut ui, &mut m);
    ui.set_waiting(&mut m, vec![new.clone()]);
    assert_eq!(focused(&ui, &m), "Go | 1");
    assert_eq!(press(&mut ui, &mut m), launch);
    // A menu open on another row stays.
    let (mut ui, mut m) = on_apps(&apps, &[]);
    hold(&mut ui, &mut m);
    ui.set_waiting(&mut m, vec![new.clone()]);
    assert_eq!(choices(&ui, &m), ["Remove"]);
    assert_eq!(focused(&ui, &m), "Chess | 1");
    // Coming back from another screen, or from a game, is not opening.
    for game in [false, true] {
        let (mut ui, mut m) = on_apps(&apps, &[]);
        focus(&mut ui, &mut m, "Go");
        if game {
            assert_eq!(press(&mut ui, &mut m), launch);
            ui.show_app(&mut m, "Go");
            ui.leave_app(&mut m, None);
        } else {
            ui.model_action(&mut m, Action::ShowNowPlaying);
            back(&mut ui, &mut m);
        }
        assert_eq!(m.screen, Screen::Apps);
        ui.set_waiting(&mut m, vec![new.clone()]);
        assert_eq!(focused(&ui, &m), "Go | 1", "game: {game}");
    }
}

#[test]
fn a_file_seen_before_is_not_marked_again() {
    let new = file("chess", "Chess", "0.9");
    let unchecked = WaitingRow {
        path: new.path.clone(),
        name: "chess-0.9.run".into(),
        fit: Fit::Unchecked,
        ..WaitingRow::default()
    };
    // Also once it has been checked and its row says something else.
    let (mut ui, mut m) = left_on_the_ninth(std::slice::from_ref(&unchecked));
    ui.set_waiting(&mut m, vec![new.clone()]);
    open_apps(&mut ui, &mut m);
    assert_eq!(focused(&ui, &m), "App 9 | 1");
    // Gone, and copied there again, it is new.
    back(&mut ui, &mut m);
    ui.set_waiting(&mut m, vec![]);
    ui.set_waiting(&mut m, vec![new]);
    open_apps(&mut ui, &mut m);
    assert_eq!(mark(&ui, &m), top("Chess | Install"));
}

/// Asks for the second of two files whose names are these bytes.
fn install_the_second(first: &[u8], second: &[u8]) {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};
    let at = |name| Path::new("/media/sd/Apps").join(OsStr::from_bytes(name));
    let chess = WaitingRow {
        path: at(first),
        ..file("chess", "Chess", "0.9")
    };
    let go = WaitingRow {
        path: at(second),
        ..file("go", "Go", "1")
    };
    let (mut ui, mut m) = on_apps(&[], &[chess, go.clone()]);
    focus(&mut ui, &mut m, "Go");
    assert_eq!(press(&mut ui, &mut m), Effect::None, "it asks first");
    turn(&mut ui, &mut m);
    assert_eq!(press(&mut ui, &mut m), install(&go));
}

#[test]
fn files_whose_names_look_alike_are_told_apart() {
    // Not UTF-8: both are shown with the same sign.
    install_the_second(b"caf\xe8.run", b"caf\xe9.run");
    install_the_second("caf\u{fffd}.run".as_bytes(), b"caf\xe9.run");
    // The second holds a backslash, an x, an E and a 9.
    install_the_second(b"caf\xe9.run", b"caf\\xE9.run");
    install_the_second(b"a\\.run", b"a\\\\.run");
    install_the_second(b"a\n.run", b"a\\n.run");
}
