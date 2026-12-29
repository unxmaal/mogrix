use super::*;

fn apps() -> Ui {
    let mut ui = Ui::default();
    ui.apps.list.push(AppRow {
        id: "lbreakouthd".into(),
        name: "LBreakoutHD".into(),
        version: "1.2.4".into(),
    });
    ui
}

fn home() -> AppModel {
    AppModel {
        screen: Screen::Home,
        ..Default::default()
    }
}

fn keys(ui: &Ui, m: &AppModel) -> Vec<String> {
    ui.rows(m, &[]).into_iter().map(|r| r.key).collect()
}

/// Home's keys as upstream makes them, without apps.
fn upstream_keys(m: &AppModel) -> Vec<String> {
    pages::home_rows(&m.settings, (false, false), false)
        .into_iter()
        .map(|r| r.key)
        .collect()
}

fn place(ui: &Ui, m: &AppModel, key: &str) -> usize {
    keys(ui, m)
        .iter()
        .position(|k| k == key)
        .unwrap_or_else(|| panic!("no {key} row on Home: {:?}", keys(ui, m)))
}

fn select(ui: &mut Ui, m: &mut AppModel, key: &str) {
    m.navigation.focus = place(ui, m, key);
    ui.model_action(m, Action::Select);
}

/// Apps, opened from Home.
fn on_apps() -> (Ui, AppModel) {
    let (mut ui, mut m) = (apps(), home());
    select(&mut ui, &mut m, "apps");
    (ui, m)
}

fn app_in_history(m: &AppModel) -> bool {
    m.navigation.stack.contains(&Screen::AppRunning)
        || m.navigation
            .history
            .iter()
            .any(|f| f.screen == Screen::AppRunning)
}

/// From Home with `key` in focus: switch Music's place in Customize > Home Menu, then Back.
fn switch_music_from_home_menu(ui: &mut Ui, m: &mut AppModel, key: &str) {
    m.navigation.focus = place(ui, m, key);
    Ui::go(m, Screen::HomeMenu, "");
    m.navigation.focus = keys(ui, m)
        .iter()
        .position(|k| k == "home_show:music")
        .expect("Music's switch");
    let on = !m.settings.home_shows("music");
    let effect = ui.model_action(m, Action::Select);
    assert_eq!(effect, Effect::SetHomeShown("music".into(), on));
    m.settings.show_on_home("music", on);
    ui.model_action(m, Action::Back);
    assert_eq!(m.screen, Screen::Home);
}

#[test]
fn no_apps_leaves_home_unchanged() {
    let (mut ui, mut m) = (Ui::default(), home());
    assert_eq!(keys(&ui, &m), upstream_keys(&m));
    assert!(!keys(&ui, &m).contains(&"apps".to_owned()));
    // A Home Menu change still keeps the place Back returns to.
    for _ in 0..2 {
        switch_music_from_home_menu(&mut ui, &mut m, "settings");
        assert_eq!(m.navigation.focus, place(&ui, &m, "settings"));
    }
}

#[test]
fn apps_stands_just_before_settings() {
    let (mut ui, mut m) = (apps(), home());
    m.settings.pin_home("genres", true);
    let mut expected = upstream_keys(&m);
    expected.insert(expected.len() - 1, "apps".into());
    place(&ui, &m, "apps");
    assert_eq!(keys(&ui, &m), expected);
    assert_eq!(ui.rows(&m, &[])[expected.len() - 2].label, "Apps");
    // Back after a Home Menu change (off, then on) returns to the same row, not the same index.
    for key in ["apps", "settings"] {
        for _ in 0..2 {
            switch_music_from_home_menu(&mut ui, &mut m, key);
            assert_eq!(m.navigation.focus, place(&ui, &m, key), "{key}");
        }
    }
}

#[test]
fn selecting_it_opens_the_apps_screen() {
    let (mut ui, mut m) = on_apps();
    assert_eq!(m.screen, Screen::Apps);
    ui.model_action(&mut m, Action::Back);
    assert_eq!(m.screen, Screen::Home);
    assert_eq!(m.navigation.focus, place(&ui, &m, "apps"));
}

#[test]
fn leaving_with_the_quick_menu_open() {
    let (mut ui, mut m) = on_apps();
    ui.apps.has_frame = true;
    ui.show_app(&mut m, "LBreakoutHD");
    assert_eq!(m.screen, Screen::AppRunning);
    assert_eq!(ui.apps.running.as_deref(), Some("LBreakoutHD"));
    assert!(!ui.apps.has_frame, "a new app has sent nothing yet");
    ui.apps.has_frame = true;
    ui.model_action(&mut m, Action::PowerHold);
    assert_eq!(m.navigation.modal, Some(Modal::QuickMenu));

    ui.leave_app(&mut m, Some("LBreakoutHD stopped"));
    assert_eq!(m.screen, Screen::Apps);
    assert_eq!(m.navigation.modal, None);
    assert_eq!(ui.apps.running, None);
    assert!(!ui.apps.has_frame);
    assert_eq!(ui.notice, "LBreakoutHD stopped");
    assert!(ui.notice_until.is_some());
    assert!(!app_in_history(&m));
}

#[test]
fn leaving_from_another_screen_does_not_move() {
    let (mut ui, mut m) = on_apps();
    ui.apps.running = Some("LBreakoutHD".into());
    ui.apps.has_frame = true;
    Ui::go(&mut m, Screen::Settings, "");
    Ui::open_modal(&mut m, Modal::QuickMenu);
    let depth = m.navigation.history.len();
    m.navigation.focus = 2;

    ui.leave_app(&mut m, Some("LBreakoutHD stopped"));
    assert_eq!(m.screen, Screen::Settings);
    assert_eq!(m.navigation.focus, 2);
    assert_eq!(m.navigation.history.len(), depth);
    assert_eq!(m.navigation.modal, Some(Modal::QuickMenu));
    assert_eq!(ui.apps.running, None);
    assert!(!ui.apps.has_frame);
    assert_eq!(ui.notice, "LBreakoutHD stopped");
}

#[test]
fn back_never_returns_to_the_dead_app() {
    let (mut ui, mut m) = on_apps();
    ui.show_app(&mut m, "LBreakoutHD");
    ui.leave_app(&mut m, None);
    assert_eq!(m.screen, Screen::Apps);
    assert_eq!(ui.notice, "", "no reason, no toast");
    assert!(!app_in_history(&m));
    for expected in [Screen::Home, Screen::Home] {
        ui.model_action(&mut m, Action::Back);
        assert_eq!(m.screen, expected);
    }
}
