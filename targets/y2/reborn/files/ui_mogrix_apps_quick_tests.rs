use super::*;
use crate::maskdata as mask;
use crate::tests::drawn_text;
use crate::theme::color;
use crate::views_quick::tile;
use reborn_core::{PlatformTask, SleepChoice, SleepTimer};
use reborn_graphics::{Quad, Tex};

type Rect = (f32, f32, f32, f32);

fn ui() -> Ui {
    let mut ui = Ui::default();
    ui.wifi.available = true;
    ui.wifi.powered = true;
    ui.bluetooth.available = true;
    ui.bluetooth.powered = true;
    ui
}

/// The Quick Menu, open on Home or over a running app, with or without the Buttons tile.
fn open(app: bool, buttons: bool) -> (Ui, AppModel) {
    let mut ui = ui();
    let mut m = AppModel {
        screen: Screen::Home,
        ..Default::default()
    };
    m.platform.brightness_available = true;
    if buttons {
        m.settings.buttons.active = "own:0".into();
    }
    if app {
        ui.show_app(&mut m, "LBreakoutHD");
        ui.apps.has_frame = true;
    }
    ui.model_action(&mut m, Action::PowerHold);
    ui.model_action(&mut m, Action::PowerHoldCancel);
    assert_eq!(m.navigation.modal, Some(Modal::QuickMenu));
    (ui, m)
}

fn keys(ui: &Ui, m: &AppModel) -> Vec<String> {
    ui.quick_menu_rows(m).into_iter().map(|r| r.key).collect()
}

/// The keys of the menu as upstream makes it.
fn upstream_keys(buttons: bool) -> Vec<&'static str> {
    let mut keys = vec![
        "quick:wifi",
        "quick:bluetooth",
        "quick:brightness",
        "quick:sleep",
        "quick:lock",
        "quick:buttons",
        "quick:restart",
        "quick:power_off",
    ];
    keys.retain(|k| buttons || *k != "quick:buttons");
    keys
}

/// The bottom row over an app: no Buttons, as custom layouts do not apply in one.
fn bottom_keys() -> Vec<&'static str> {
    let mut keys = upstream_keys(false).split_off(3);
    keys.insert(0, "quick:close_app");
    keys
}

/// Every tile of the menu over an app, and where it is.
fn app_tiles(buttons: bool) -> Vec<(String, Rect)> {
    let (ui, m) = open(true, buttons);
    let keys = keys(&ui, &m);
    assert!(
        keys.contains(&"quick:close_app".to_owned()),
        "no Close App row in {keys:?}"
    );
    let rows = ui.quick_menu_rows(&m);
    keys.into_iter()
        .map(|k| {
            let at = tile(&k, &rows);
            (k, at)
        })
        .collect()
}

fn focus(ui: &Ui, m: &mut AppModel, key: &str) {
    m.navigation.modal_focus = keys(ui, m)
        .iter()
        .position(|k| k == key)
        .unwrap_or_else(|| panic!("no {key} row"));
}

#[test]
fn no_app_leaves_the_quick_menu_unchanged() {
    for buttons in [false, true] {
        let (mut ui, mut m) = open(false, buttons);
        assert_eq!(keys(&ui, &m), upstream_keys(buttons));
        assert_eq!(keys(&ui, &m)[m.navigation.modal_focus], "quick:brightness");
        let drawn = drawn_text(&ui.draw(&m, &[], false));
        assert!(!drawn.contains("Close App"), "{drawn}");
        // An app that has ended leaves no row behind.
        ui.model_action(&mut m, Action::PowerShort);
        ui.show_app(&mut m, "LBreakoutHD");
        ui.leave_app(&mut m, None);
        ui.model_action(&mut m, Action::PowerHold);
        assert_eq!(keys(&ui, &m), upstream_keys(buttons));
    }
}

#[test]
fn close_app_is_first_and_selected() {
    for buttons in [false, true] {
        let (ui, mut m) = open(true, buttons);
        let rows = ui.quick_menu_rows(&m);
        assert_eq!(rows[0].key, "quick:close_app", "no Close App row");
        assert_eq!(rows[0].label, "Close App");
        assert_eq!(m.navigation.modal_focus, 0, "not selected");
        let rest: Vec<_> = rows[1..].iter().map(|r| r.key.as_str()).collect();
        assert_eq!(rest, upstream_keys(false));
        // An app can be closed while the platform works.
        m.platform.busy = Some(PlatformTask::UpdateCheck);
        assert!(ui.quick_menu_rows(&m)[0].enabled);
    }
}

#[test]
fn select_asks_to_close_and_shuts_the_menu() {
    let (mut ui, mut m) = open(true, false);
    assert_eq!(keys(&ui, &m)[0], "quick:close_app", "no Close App row");
    let effect = ui.model_action(&mut m, Action::Select);
    assert_eq!(effect, Effect::MogrixApps(reborn_core::AppsRequest::Close));
    assert_eq!(m.navigation.modal, None);
    // The app is still there until the host says it has gone.
    assert_eq!(m.screen, Screen::AppRunning);
    assert!(ui.apps.running.is_some());
}

#[test]
fn settings_shortcuts_are_off_while_an_app_runs() {
    for key in ["quick:wifi", "quick:bluetooth", "quick:brightness"] {
        let (mut ui, mut m) = open(true, true);
        assert_eq!(keys(&ui, &m)[0], "quick:close_app", "no Close App row");
        focus(&ui, &mut m, key);
        assert_eq!(ui.model_action(&mut m, Action::ContextMenu), Effect::None);
        assert_eq!(m.screen, Screen::AppRunning, "{key} opened its page");
        assert_eq!(m.navigation.modal, Some(Modal::QuickMenu), "{key}");
    }
}

#[test]
fn every_tile_fits_on_screen() {
    for buttons in [false, true] {
        let tiles = app_tiles(buttons);
        for (key, (x, y, w, h)) in &tiles {
            // Inside the panel, with room for the focus frame.
            assert!(*x >= 44. && x + w <= 436.001, "{key}: {x} {w}");
            assert!(*y >= 82. && y + h <= 314., "{key}: {y} {h}");
        }
        // The bottom row: Close App first, all alike, sharing the width.
        let row: Vec<_> = tiles.iter().filter(|(_, r)| r.1 == 234.).collect();
        assert_eq!(row.len(), bottom_keys().len());
        let width = row[0].1 .2;
        let gap = row[1].1 .0 - row[0].1 .0 - width;
        assert!(gap >= 8., "{gap}");
        let mut at = 44.;
        for ((key, (x, _, w, h)), want) in row.iter().zip(bottom_keys()) {
            assert_eq!(key, want);
            assert!((x - at).abs() < 0.001, "{key} at {x}, not {at}");
            assert_eq!((*w, *h), (width, 80.), "{key}");
            at += width + gap;
        }
        assert!((at - gap - 436.).abs() < 0.001, "the row ends at {at}");
    }
}

#[test]
fn no_two_tiles_overlap() {
    for buttons in [false, true] {
        let tiles = app_tiles(buttons);
        for (i, (a, (ax, ay, aw, ah))) in tiles.iter().enumerate() {
            for (b, (bx, by, bw, bh)) in &tiles[i + 1..] {
                let apart = ax + aw <= *bx || bx + bw <= *ax || ay + ah <= *by || by + bh <= *ay;
                assert!(apart, "{a} and {b} overlap");
            }
        }
    }
}

fn inside(q: &Quad, (x, y, w, h): Rect) -> bool {
    let (cx, cy) = (q.x + q.w / 2., q.y + q.h / 2.);
    cx > x && cx < x + w && cy > y && cy < y + h
}

#[test]
fn close_app_is_not_drawn_as_power_off() {
    for buttons in [false, true] {
        let (ui, m) = open(true, buttons);
        assert_eq!(keys(&ui, &m)[0], "quick:close_app", "no Close App row");
        let quads = ui.draw(&m, &[], false);
        let bottom = ui.quick_menu_rows(&m);
        let close = tile("quick:close_app", &bottom);
        let icons: Vec<_> = quads
            .iter()
            .filter(|q| q.tex == Tex::Mask && inside(q, close))
            .collect();
        assert!(
            icons
                .iter()
                .any(|q| q.src == mask::CLOSE && q.color == color::TEXT),
            "no icon of its own: {icons:?}"
        );
        assert!(icons.iter().all(|q| q.src != mask::POWER));
        assert!(icons.iter().all(|q| q.color != color::DANGER));
        // Power Off keeps its red icon.
        let off = tile("quick:power_off", &bottom);
        assert!(quads
            .iter()
            .any(|q| q.src == mask::POWER && q.color == color::DANGER && inside(q, off)));
    }
}

/// Where a glyph's ink starts and ends: its cell is wider, by the padding round it.
fn ink(q: &Quad) -> (f32, f32) {
    use crate::text::Face::*;
    for face in [R11, R13, S10, S13, S15, S17] {
        let set = face.set();
        let glyph = set
            .glyphs
            .iter()
            .find(|g| q.tex == Tex::Font(set.page) && (g.1, g.2) == (q.src[0], q.src[1]));
        if let Some(g) = glyph {
            let left = q.x + f32::from(set.pad);
            return (left, left + f32::from(g.3) / 64.);
        }
    }
    panic!("a glyph of no face: {q:?}");
}

/// The strings in the bottom row of tiles: glyphs drawn one after another on a line.
fn strings(quads: &[Quad]) -> Vec<(f32, f32, String)> {
    let mut out = Vec::new();
    let glyph = |a: &Quad, b: &Quad| matches!(a.tex, Tex::Font(_)) && a.tex == b.tex && a.y == b.y;
    for run in quads.chunk_by(glyph) {
        if matches!(run[0].tex, Tex::Font(_)) && run[0].y > 234. && run[0].y < 314. {
            let left = ink(&run[0]).0;
            let right = ink(run.last().unwrap()).1;
            out.push((left, right, drawn_text(run)));
        }
    }
    out
}

#[test]
fn labels_stay_inside_their_tiles() {
    let minutes = SleepTimer {
        choice: SleepChoice::Minutes(120),
        until: Some(Instant::now() + Duration::from_secs(119 * 60)),
        item: Default::default(),
    };
    let queue = SleepTimer {
        choice: SleepChoice::EndOfQueue,
        until: None,
        item: Default::default(),
    };
    let timers = [(None, "Off"), (Some(minutes), "1 h 59 min left")];
    let timers = timers.into_iter().chain([(Some(queue), "End of Queue")]);
    for (timer, said) in timers {
        for (buttons, holding) in [(false, false), (false, true), (true, false), (true, true)] {
            let (mut ui, mut m) = open(true, buttons);
            assert_eq!(keys(&ui, &m)[0], "quick:close_app", "no Close App row");
            m.sleep_timer = timer;
            if holding {
                ui.power_hold = Some(Instant::now() - POWER_HOLD / 3);
            }
            let strings = strings(&ui.draw(&m, &[], false));
            let bottom = ui.quick_menu_rows(&m);
            for (left, right, text) in &strings {
                let fits = bottom.iter().any(|k| {
                    let (x, _, w, _) = tile(&k.key, &bottom);
                    *left >= x + 3.5 && *right <= x + w - 3.5
                });
                assert!(fits, "{text:?} leaves its tile: {left}..{right}");
                assert!(!text.contains('…'), "{text:?} is cut");
            }
            // Each is whole, on one line or two.
            let all: String = strings.iter().map(|s| s.2.as_str()).collect();
            let all = all.replace(' ', "");
            let off = if holding {
                "Hold to Turn Off"
            } else {
                "Power Off"
            };
            let wanted = ["Close App", "Sleep Timer", said, "Lock", "Restart", off];
            for label in wanted {
                assert!(
                    all.contains(&label.replace(' ', "")),
                    "{label} not in {all}"
                );
            }
        }
    }
}
