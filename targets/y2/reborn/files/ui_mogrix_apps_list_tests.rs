use super::*;
use crate::skin::tests::{compile_test, LIST};
use crate::tests::drawn_text;
use reborn_core::AppsRequest;
use reborn_graphics::Quad;

fn app(id: &str, name: &str, version: &str) -> AppRow {
    AppRow {
        id: id.into(),
        name: name.into(),
        version: version.into(),
    }
}

fn with(list: &[AppRow]) -> Ui {
    let mut ui = Ui::default();
    ui.apps.list = list.to_vec();
    ui
}

fn two() -> Ui {
    with(&[
        app("lbreakouthd", "LBreakoutHD", "1.2.4"),
        app("chess", "Chess", "0.9"),
    ])
}

fn at(screen: Screen) -> AppModel {
    AppModel {
        screen,
        ..Default::default()
    }
}

fn keys(ui: &Ui, m: &AppModel) -> Vec<String> {
    ui.rows(m, &[]).into_iter().map(|r| r.key).collect()
}

fn focus(ui: &Ui, m: &mut AppModel, key: &str) {
    m.navigation.focus = keys(ui, m)
        .iter()
        .position(|k| k == key)
        .unwrap_or_else(|| panic!("no {key} row on {:?}: {:?}", m.screen, keys(ui, m)));
}

fn select(ui: &mut Ui, m: &mut AppModel, key: &str) -> Effect {
    focus(ui, m, key);
    ui.model_action(m, Action::Select)
}

/// Apps, opened from Home.
fn on_apps(mut ui: Ui) -> (Ui, AppModel) {
    let mut m = at(Screen::Home);
    select(&mut ui, &mut m, "apps");
    assert_eq!(m.screen, Screen::Apps);
    (ui, m)
}

fn text(ui: &Ui, m: &AppModel) -> String {
    drawn_text(&ui.draw(m, &[], false))
}

#[test]
fn lists_name_and_version() {
    let (ui, m) = on_apps(two());
    let rows: Vec<_> = ui
        .rows(&m, &[])
        .into_iter()
        .map(|r| (r.key, r.label, r.secondary))
        .collect();
    let row = |k: &str, l: &str, s: &str| (k.to_owned(), l.to_owned(), s.to_owned());
    assert_eq!(
        rows,
        [
            row("app:lbreakouthd", "LBreakoutHD", "1.2.4"),
            row("app:chess", "Chess", "0.9"),
        ],
        "the Apps screen has no rows"
    );
    let drawn = text(&ui, &m);
    for shown in ["LBreakoutHD", "1.2.4", "Chess", "0.9"] {
        assert!(drawn.contains(shown), "{shown} not in {drawn}");
    }
}

#[test]
fn select_asks_to_launch_that_app() {
    let (mut ui, mut m) = on_apps(two());
    assert_eq!(
        select(&mut ui, &mut m, "app:chess"),
        Effect::MogrixApps(AppsRequest::Launch("chess".into()))
    );
    assert_eq!(m.screen, Screen::Apps);
}

#[test]
fn back_returns_home() {
    let (mut ui, mut m) = on_apps(two());
    focus(&ui, &mut m, "app:chess");
    ui.model_action(&mut m, Action::Back);
    assert_eq!(m.screen, Screen::Home);
    assert_eq!(keys(&ui, &m)[m.navigation.focus], "apps");
}

#[test]
fn long_names_fit() {
    // 32 characters each, the most an installer accepts.
    let (ui, m) = on_apps(with(&[app("long", &"W".repeat(32), &"7".repeat(32))]));
    let quads = ui.draw(&m, &[], false);
    let glyphs = |ch: &str| -> Vec<&Quad> {
        quads
            .iter()
            .filter(|q| q.y > 30. && drawn_text(std::slice::from_ref(*q)) == ch)
            .collect()
    };
    let (name, version) = (glyphs("W"), glyphs("7"));
    assert!(name.len() > 8, "the name is not drawn: {}", name.len());
    assert!(!version.is_empty(), "the version is not drawn");
    let name_end = name.iter().map(|q| q.x + q.w).fold(0., f32::max);
    let version_start = version.iter().map(|q| q.x).fold(f32::MAX, f32::min);
    assert!(name_end <= version_start, "{name_end} over {version_start}");
    for q in name.iter().chain(&version) {
        assert!(q.x >= 0. && q.x + q.w <= 480., "off the screen: {}", q.x);
    }
}

#[test]
fn works_with_a_skin() {
    let (mut ui, m) = on_apps(two());
    let native = text(&ui, &m);
    ui.skin = Some(std::rc::Rc::new(compile_test(LIST).unwrap()));
    let drawn = text(&ui, &m);
    for name in ["LBreakoutHD", "Chess"] {
        assert!(drawn.contains(name), "{name} not in {drawn}");
    }
    assert_ne!(drawn, native, "the skin did not draw the list");
    assert_eq!(crate::focus_target_count(&ui.draw(&m, &[], false)), 1);
}

#[test]
fn no_apps_left_shows_a_line() {
    let (mut ui, mut m) = on_apps(two());
    ui.apps.list.remove(1);
    assert!(!text(&ui, &m).contains("No Apps"), "one app is still there");
    ui.apps.list.clear();
    for skin in [None, Some(std::rc::Rc::new(compile_test(LIST).unwrap()))] {
        ui.skin = skin;
        let drawn = text(&ui, &m);
        assert!(drawn.contains("No Apps"), "no line in {drawn}");
    }
    assert!(keys(&ui, &m).is_empty());
    assert_eq!(ui.model_action(&mut m, Action::Select), Effect::None);
    assert_eq!(m.screen, Screen::Apps);
}

#[test]
fn an_app_called_radio_launches() {
    let (mut ui, mut m) = on_apps(with(&[app("radio", "radio", "1")]));
    assert_eq!(
        select(&mut ui, &mut m, "app:radio"),
        Effect::MogrixApps(AppsRequest::Launch("radio".into()))
    );
    assert_eq!(m.screen, Screen::Apps);
}

#[test]
fn entering_home_or_apps_asks_for_a_refresh() {
    let (mut ui, mut m) = (two(), at(Screen::Home));
    let took = |ui: &mut Ui| std::mem::take(&mut ui.apps.refresh_wanted);
    select(&mut ui, &mut m, "apps");
    assert!(took(&mut ui), "entering Apps");
    ui.model_action(&mut m, Action::NavigateDown);
    assert!(!took(&mut ui), "staying on Apps");
    ui.model_action(&mut m, Action::Back);
    assert_eq!(m.screen, Screen::Home);
    assert!(took(&mut ui), "back to Home");
    ui.model_action(&mut m, Action::NavigateDown);
    assert!(!took(&mut ui), "staying on Home");
    select(&mut ui, &mut m, "settings");
    assert_eq!(m.screen, Screen::Settings);
    assert!(!took(&mut ui), "entering Settings");
    ui.model_action(&mut m, Action::Home);
    assert!(took(&mut ui), "the Home button");
}

#[test]
fn a_covered_app_leaves_no_way_back() {
    let (mut ui, mut m) = on_apps(two());
    ui.show_app(&mut m, "Chess");
    Ui::go(&mut m, Screen::Settings, "");
    ui.leave_app(&mut m, None);
    assert_eq!(m.screen, Screen::Settings, "the screen stays");
    assert!(!m.navigation.stack.contains(&Screen::AppRunning));
    assert!(m
        .navigation
        .history
        .iter()
        .all(|f| f.screen != Screen::AppRunning));
    assert_eq!(m.navigation.stack.len(), m.navigation.history.len());
    ui.model_action(&mut m, Action::Back);
    assert_eq!(m.screen, Screen::Apps);
}

#[test]
fn apps_and_a_running_app_never_give_way_to_now_playing() {
    let hours = std::time::Duration::from_secs(36_000);
    for (screen, leaves) in [
        (Screen::Tracks, true),
        (Screen::Apps, false),
        (Screen::AppRunning, false),
    ] {
        let mut m = crate::tests::app(screen);
        m.replace_queue(m.library.tracks.clone(), 0).unwrap();
        m.playback = reborn_core::PlaybackState::Playing;
        let mut ui = Ui::default();
        assert_eq!(ui.return_to_playing(&mut m, hours), leaves, "{screen:?}");
        assert_eq!(m.screen != screen, leaves);
    }
}
