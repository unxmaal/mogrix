//! The list of the documents that an app can be started with.
use super::*;
use crate::skin::tests::{compile_test, LIST};
use crate::tests::drawn_text;
use reborn_core::AppsRequest;
use reborn_graphics::{Quad, Tex};

const INTERNAL: &str = "Internal Storage";
const CARD: &str = "SD card";

fn app(id: &str, name: &str) -> AppRow {
    AppRow {
        id: id.into(),
        name: name.into(),
        version: "1.0".into(),
    }
}

fn file(storage: &'static str, name: &str) -> DocumentRow {
    let root = if storage == CARD { "/sd" } else { "/internal" };
    DocumentRow {
        path: PathBuf::from(root).join("Books").join(name),
        name: name.into(),
        storage,
    }
}

fn books(names: &[&str]) -> Vec<DocumentRow> {
    names.iter().map(|name| file(INTERNAL, name)).collect()
}

/// Apps opened from Home, with the reader in focus.
fn on_apps() -> (Ui, AppModel) {
    let mut ui = Ui::default();
    ui.apps.list = vec![app("chess", "Chess"), app("reader", "Reader")];
    let mut m = AppModel {
        screen: Screen::Home,
        ..Default::default()
    };
    focus(&ui, &mut m, "apps");
    ui.model_action(&mut m, Action::Select);
    assert_eq!(m.screen, Screen::Apps);
    focus(&ui, &mut m, "app:reader");
    (ui, m)
}

/// The reader's documents, not looked for yet.
fn opened() -> (Ui, AppModel) {
    let (mut ui, mut m) = on_apps();
    ui.show_documents(&mut m, "reader", "Reader", "Books");
    (ui, m)
}

fn listing(files: &[DocumentRow]) -> (Ui, AppModel) {
    let (mut ui, mut m) = opened();
    assert!(ui.set_documents(&mut m, "reader", files), "nothing changed");
    (ui, m)
}

fn rows(ui: &Ui, m: &AppModel) -> Vec<(String, String)> {
    let rows = ui.rows(m, &[]).into_iter();
    rows.map(|r| (r.label, r.secondary)).collect()
}

fn labels(ui: &Ui, m: &AppModel) -> Vec<String> {
    rows(ui, m).into_iter().map(|(label, _)| label).collect()
}

fn focus(ui: &Ui, m: &mut AppModel, key: &str) {
    let keys: Vec<_> = ui.rows(m, &[]).into_iter().map(|r| r.key).collect();
    let at = keys.iter().position(|k| k == key);
    m.navigation.focus = at.unwrap_or_else(|| panic!("no {key} in {keys:?}"));
}

/// The label of the row in focus.
fn focused(ui: &Ui, m: &AppModel) -> String {
    labels(ui, m)[m.navigation.focus].clone()
}

fn text(ui: &Ui, m: &AppModel) -> String {
    drawn_text(&ui.draw(m, &[], false))
}

fn skin() -> Option<std::rc::Rc<crate::skin::Skin>> {
    Some(std::rc::Rc::new(compile_test(LIST).unwrap()))
}

#[test]
fn a_list_has_the_apps_name_and_a_row_for_each_document() {
    let (mut ui, m) = listing(&books(&["Dune.epub", "Emma.v2.txt", "Ulysses.EPUB"]));
    assert_eq!(m.screen, Screen::Apps);
    assert_eq!(ui.apps.listed_app(&m), Some("reader"));
    assert_eq!(crate::screens::screen_title(&m), "Reader");
    let plain = |label: &str| (label.to_owned(), String::new());
    let expected = ["Dune", "Emma.v2", "Ulysses"].map(plain);
    assert_eq!(rows(&ui, &m), expected);
    for skin in [None, skin()] {
        ui.skin = skin;
        let drawn = text(&ui, &m);
        for shown in ["Dune", "Emma.v2", "Ulysses"] {
            assert!(drawn.contains(shown), "{shown} not in {drawn}");
        }
        assert!(!drawn.contains("Chess"), "{drawn}");
        assert_eq!(crate::focus_target_count(&ui.draw(&m, &[], false)), 1);
    }
}

#[test]
fn only_rows_that_read_alike_say_in_what_they_differ() {
    let (ui, m) = listing(&[
        file(INTERNAL, "Dune.epub"),
        file(INTERNAL, "Emma.epub"),
        file(CARD, "Emma.EPUB"),
        file(INTERNAL, "It.epub"),
        file(CARD, "It.epub"),
        file(CARD, "It.txt"),
        file(INTERNAL, "Ulysses.epub"),
        file(INTERNAL, "Ulysses.txt"),
    ]);
    let expected = [
        ("Dune", ""),
        ("Emma", "Internal Storage"),
        ("Emma", "SD card"),
        ("It", "epub · Internal Storage"),
        ("It", "epub · SD card"),
        ("It", "txt"),
        ("Ulysses", "epub"),
        ("Ulysses", "txt"),
    ];
    let expected = expected.map(|(l, d)| (l.to_owned(), d.to_owned()));
    assert_eq!(rows(&ui, &m), expected);
}

#[test]
fn select_starts_the_app_with_that_document() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub", "Emma.epub"]));
    m.navigation.focus = 1;
    let open = AppsRequest::Open {
        id: "reader".into(),
        document: "/internal/Books/Emma.epub".into(),
    };
    assert_eq!(
        ui.model_action(&mut m, Action::Select),
        Effect::MogrixApps(open)
    );
    // It has no menu.
    ui.model_action(&mut m, Action::ContextMenu);
    assert_eq!(m.navigation.modal, None);
}

#[test]
fn back_returns_to_the_apps_row() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub", "Emma.epub"]));
    m.navigation.focus = 1;
    // The apps are read again meanwhile, and one is new.
    let list = ["atlas", "chess", "reader"].map(|id| app(id, id));
    ui.set_apps(&mut m, list.to_vec());
    assert_eq!(focused(&ui, &m), "Emma", "the list of apps moved it");
    ui.model_action(&mut m, Action::Back);
    assert_eq!((m.screen, ui.apps.listed_app(&m)), (Screen::Apps, None));
    assert_eq!(crate::screens::screen_title(&m), "Apps");
    assert_eq!(focused(&ui, &m), "reader");
    ui.model_action(&mut m, Action::Back);
    assert_eq!(m.screen, Screen::Home);
}

#[test]
fn an_apps_end_returns_to_its_document() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub", "Emma.epub"]));
    m.navigation.focus = 1;
    ui.apps.refresh_wanted = false;
    ui.show_app(&mut m, "Reader");
    // Found while the app ran.
    let files = books(&["Atlas.epub", "Dune.epub", "Emma.epub"]);
    assert!(ui.set_documents(&mut m, "reader", &files));
    ui.leave_app(&mut m, None);
    assert_eq!(ui.apps.listed_app(&m), Some("reader"));
    assert_eq!(focused(&ui, &m), "Emma");
}

#[test]
fn the_same_document_stays_in_focus() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub", "Emma.epub", "It.epub"]));
    m.navigation.focus = 1;
    let files = books(&["Atlas.epub", "Dune.epub", "Emma.epub", "It.epub"]);
    assert!(ui.set_documents(&mut m, "reader", &files));
    assert_eq!(focused(&ui, &m), "Emma");
    assert!(!ui.set_documents(&mut m, "reader", &files), "the same");
    let select = ui.model_action(&mut m, Action::Select);
    assert_ne!(select, Effect::None, "nothing has gone");
    // It has gone: the press that was meant for it does nothing.
    let files = books(&["Atlas.epub", "Dune.epub"]);
    assert!(ui.set_documents(&mut m, "reader", &files));
    assert_eq!(focused(&ui, &m), "Dune");
    assert_eq!(ui.model_action(&mut m, Action::Select), Effect::None);
}

#[test]
fn entered_again_it_shows_what_it_had_and_asks_anew() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub", "Emma.epub"]));
    m.navigation.focus = 1;
    ui.model_action(&mut m, Action::Back);
    ui.apps.refresh_wanted = false;
    ui.show_documents(&mut m, "reader", "Reader", "Books");
    assert!(ui.apps.refresh_wanted, "it is not read again");
    assert_eq!(focused(&ui, &m), "Emma");
    // Another app's list has none of these, and takes none.
    ui.show_documents(&mut m, "chess", "Chess", "Games");
    assert!(labels(&ui, &m).is_empty());
    assert!(!ui.set_documents(&mut m, "reader", &books(&["It.epub"])));
    assert!(labels(&ui, &m).is_empty());
}

#[test]
fn until_the_first_answer_it_says_that_it_looks() {
    let (mut ui, mut m) = opened();
    for skin in [None, skin()] {
        ui.skin = skin;
        let page = pages::page(&ui, &m, &[]);
        let title = page.hero.map(|h| h.title);
        assert_eq!(title.as_deref(), Some("Looking for Files…"));
        assert!(page.rows.is_empty());
        ui.draw(&m, &[], false);
    }
    // Nothing to select yet.
    assert_eq!(ui.model_action(&mut m, Action::Select), Effect::None);
    assert_eq!(ui.apps.listed_app(&m), Some("reader"));
}

/// Whether every glyph is on the screen.
fn assert_fits(quads: &[Quad]) {
    for q in quads.iter().filter(|q| matches!(q.tex, Tex::Font(_))) {
        let inside = q.x >= 0. && q.x + q.w <= WIDTH && q.y >= 0. && q.y + q.h <= HEIGHT;
        assert!(inside, "off the screen: {q:?}");
    }
}

#[test]
fn without_documents_it_says_where_to_copy_them() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub"]));
    assert!(ui.set_documents(&mut m, "reader", &[]));
    let hero = pages::page(&ui, &m, &[]).hero.expect("no words");
    assert_eq!(hero.title, "Nothing to Open");
    let body = r#"Copy files to the "Books" folder in Internal Storage or on the SD card."#;
    assert_eq!(hero.body, body);
    let quads = ui.draw(&m, &[], false);
    let drawn = drawn_text(&quads);
    // Drawn whole, in as many lines as it takes.
    let words = |text: &str| text.split_whitespace().collect::<String>();
    assert!(words(&drawn).contains(&words(body)), "{drawn}");
    assert_fits(&quads);
}

#[test]
fn a_thousand_rows_have_words_only_where_they_can_be_seen() {
    let names: Vec<String> = (0..1000).map(|n| format!("Book {n:04}.epub")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (mut ui, mut m) = listing(&books(&names));
    assert_eq!(ui.row_count(&m, &[]), 1000);
    assert_eq!(ui.visible_rows(&m, &[], 500, 6)[5].label, "Book 0505");
    assert_eq!(ui.row_at(&m, &[], 999).unwrap().label, "Book 0999");
    for at in [0, 3, 500, 997, 999] {
        m.navigation.focus = at;
        let page = pages::page(&ui, &m, &[]);
        assert_eq!(page.rows.len(), 1000);
        let made = page.rows.iter().filter(|r| !r.label.is_empty()).count();
        assert!(made <= 40, "{made} rows made for one page");
        for skin in [None, skin()] {
            ui.skin = skin;
            let drawn = text(&ui, &m);
            assert!(drawn.contains(&format!("Book {at:04}")), "{at}: {drawn}");
        }
    }
    // As far as the wheel goes, no row on the page is empty.
    ui.skin = None;
    m.navigation.focus = 0;
    for _ in 0..30 {
        ui.model_action(&mut m, Action::NavigateDown);
        let shown = text(&ui, &m).matches("Book ").count();
        assert_eq!(shown, 6, "at {}", m.navigation.focus);
    }
}

#[test]
fn a_long_name_leaves_room_for_what_tells_it_apart() {
    let long = "W".repeat(200);
    let (mut ui, m) = listing(&[
        file(INTERNAL, &format!("{long}.epub")),
        file(CARD, &format!("{long}.epub")),
    ]);
    for skin in [None, skin()] {
        ui.skin = skin;
        let quads = ui.draw(&m, &[], false);
        let drawn = drawn_text(&quads);
        assert!(drawn.contains("WWWW"), "{drawn}");
        assert_fits(&quads);
    }
    ui.skin = None;
    let drawn = text(&ui, &m);
    assert!(drawn.contains(INTERNAL) && drawn.contains(CARD), "{drawn}");
}

#[test]
fn an_app_that_has_gone_takes_its_list_with_it() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub"]));
    ui.set_apps(&mut m, vec![app("chess", "Chess")]);
    ui.leave_documents(&mut m);
    assert_eq!((m.screen, ui.apps.listed_app(&m)), (Screen::Apps, None));
    assert_eq!(focused(&ui, &m), "Chess");
}

#[test]
fn a_new_app_file_marks_the_apps_and_not_the_documents() {
    let (mut ui, mut m) = listing(&books(&["Dune.epub", "Emma.epub"]));
    m.navigation.focus = 1;
    let new = WaitingRow {
        path: "/internal/new.run".into(),
        fit: Fit::Good,
        id: "new".into(),
        name: "New".into(),
        version: "1".into(),
        ..WaitingRow::default()
    };
    ui.set_waiting(&mut m, vec![new]);
    assert_eq!(focused(&ui, &m), "Emma");
    ui.model_action(&mut m, Action::Back);
    assert_eq!(focused(&ui, &m), "Reader");
}
