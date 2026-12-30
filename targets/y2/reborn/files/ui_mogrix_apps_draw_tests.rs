use super::*;
use crate::skin::tests::{compile_test, LIST};
use crate::tests::drawn_text;
use reborn_core::platform::{BatteryState, ChargingState, LowBattery};
use reborn_core::PlatformTask;
use reborn_graphics::{Quad, Tex};

/// An app has the screen, started from Apps, and has sent a picture.
fn running() -> (Ui, AppModel) {
    let mut ui = Ui::default();
    ui.apps.list.push(AppRow {
        id: "lbreakouthd".into(),
        name: "LBreakoutHD".into(),
        version: "1.2.4".into(),
    });
    let mut m = AppModel {
        screen: Screen::Apps,
        ..Default::default()
    };
    ui.show_app(&mut m, "LBreakoutHD");
    ui.apps.has_frame = true;
    (ui, m)
}

fn skin() -> Option<std::rc::Rc<crate::skin::Skin>> {
    Some(std::rc::Rc::new(compile_test(LIST).unwrap()))
}

fn draw(ui: &Ui, m: &AppModel) -> Vec<Quad> {
    ui.draw(m, &[], false)
}

fn videos(quads: &[Quad]) -> usize {
    quads.iter().filter(|q| q.tex == Tex::Video).count()
}

/// The picture is drawn once, first, so everything else lies over it.
fn assert_under(quads: &[Quad], shown: &str) {
    assert_eq!(videos(quads), 1, "no Tex::Video quad is drawn");
    assert_eq!(quads[0].tex, Tex::Video, "something lies under the picture");
    assert!(quads.len() > 1, "nothing over the picture");
    let drawn = drawn_text(&quads[1..]);
    assert!(drawn.contains(shown), "{shown} not in {drawn}");
}

#[test]
fn frame_is_one_full_screen_video_quad() {
    let (ui, m) = running();
    let quads = draw(&ui, &m);
    assert_eq!(videos(&quads), 1, "no Tex::Video quad is drawn");
    let q = quads.iter().find(|q| q.tex == Tex::Video).unwrap();
    assert_eq!((q.x, q.y, q.w, q.h), (0., 0., 480., 360.));
    assert_eq!(q.color, 0xFFFF_FFFF, "the picture is not tinted");
    assert!(q.warp.is_none());
    // The film's own picture is not what says an app has one.
    assert_eq!(ui.video.width, 0);
}

/// The photo pages' decoder runs as long as such a page was the last thing drawn.
#[test]
fn an_app_ends_the_work_for_photos() {
    let (ui, m) = running();
    ui.photos.draws(&AppModel {
        screen: Screen::Videos,
        navigation: reborn_core::NavigationState {
            filter: crate::photos::PHOTOS.into(),
            ..Default::default()
        },
        ..Default::default()
    });
    assert!(ui.photos.drawn(), "a photo page is on the screen");
    draw(&ui, &m);
    assert!(!ui.photos.drawn(), "its decoder goes on beside the app");
}

#[test]
fn starting_is_shown_before_the_first_frame() {
    let (mut ui, m) = running();
    ui.apps.has_frame = false;
    for skin in [None, skin()] {
        ui.skin = skin;
        let quads = draw(&ui, &m);
        assert_eq!(videos(&quads), 0, "there is no picture yet");
        let drawn = drawn_text(&quads);
        assert!(drawn.contains("Starting"), "no line in {drawn:?}");
    }
    ui.apps.has_frame = true;
    let quads = draw(&ui, &m);
    assert_eq!(videos(&quads), 1, "no Tex::Video quad is drawn");
    assert!(!drawn_text(&quads).contains("Starting"));
}

#[test]
fn preparing_is_shown_until_the_first_frame() {
    let (mut ui, mut m) = running();
    ui.apps.has_frame = false;
    ui.apps.preparing = true;
    let drawn = drawn_text(&draw(&ui, &m));
    assert!(drawn.contains("Preparing LBreakoutHD"), "{drawn:?}");
    assert!(!drawn.contains("Starting"), "{drawn:?}");
    // The next app has a line of its own.
    ui.leave_app(&mut m, None);
    ui.show_app(&mut m, "Clock");
    assert!(drawn_text(&draw(&ui, &m)).contains("Starting"));
}

#[test]
fn no_status_bar_over_the_app() {
    let (ui, mut m) = running();
    m.platform.battery.percent = Some(72);
    m.playback = reborn_core::PlaybackState::Playing;
    let quads = draw(&ui, &m);
    assert_eq!(videos(&quads), 1, "no Tex::Video quad is drawn");
    assert_eq!(quads.len(), 1, "drawn over the app: {quads:?}");
}

#[test]
fn skins_do_not_change_it() {
    let (mut ui, mut m) = running();
    // Bare, and with a dialog and a toast over it.
    for covered in [false, true] {
        if covered {
            ui.model_action(&mut m, Action::PowerHold);
            ui.model_action(&mut m, Action::PowerHoldCancel);
            ui.flash("Saved");
        }
        ui.skin = None;
        let native = draw(&ui, &m);
        ui.skin = skin();
        let skinned = draw(&ui, &m);
        assert_eq!(videos(&skinned), 1, "no Tex::Video quad is drawn");
        assert_eq!(format!("{skinned:?}"), format!("{native:?}"));
    }
}

#[test]
fn quick_menu_is_drawn_on_top() {
    let (mut ui, mut m) = running();
    ui.model_action(&mut m, Action::PowerHold);
    ui.model_action(&mut m, Action::PowerHoldCancel);
    assert_eq!(m.navigation.modal, Some(Modal::QuickMenu));
    for skin in [None, skin()] {
        ui.skin = skin;
        assert_under(&draw(&ui, &m), "Quick Menu");
    }
}

#[test]
fn alert_toast_and_battery_banner_are_drawn_on_top() {
    for skin in [None, skin()] {
        let (mut ui, m) = running();
        ui.skin = skin.clone();
        ui.alert = Some(Alert::BluetoothFailed {
            path: "/bt/a".into(),
            name: "Buds".into(),
            operation: "connect".into(),
        });
        assert_under(&draw(&ui, &m), "Connect");

        let (mut ui, m) = running();
        ui.skin = skin.clone();
        ui.flash("Saved");
        assert_under(&draw(&ui, &m), "Saved");

        let (mut ui, mut m) = running();
        ui.skin = skin;
        m.platform.battery = BatteryState {
            percent: Some(8),
            estimated: true,
            charging: ChargingState::OnBattery,
            cable: false,
            level: LowBattery::Critical,
        };
        let banner = ui.battery_banner(&m).expect("a banner");
        assert_under(&draw(&ui, &m), &banner);
    }
}

#[test]
fn nothing_is_drawn_with_the_screen_off() {
    for skin in [None, skin()] {
        let (mut ui, mut m) = running();
        ui.skin = skin;
        ui.flash("Saved");
        m.screen_off = true;
        for has_frame in [true, false] {
            ui.apps.has_frame = has_frame;
            let quads = draw(&ui, &m);
            assert_eq!(videos(&quads), 0);
            assert_eq!(drawn_text(&quads), "");
        }
        // The update screens come before the app too.
        ui.apps.has_frame = true;
        m.screen_off = false;
        for task in [PlatformTask::UpdateApply, PlatformTask::UpdateRollback] {
            m.platform.busy = Some(task);
            assert_eq!(videos(&draw(&ui, &m)), 0);
        }
        m.platform.busy = None;
        ui.update_run = true;
        assert_eq!(videos(&draw(&ui, &m)), 0);
    }
}

#[test]
fn no_slide_into_or_out_of_the_app() {
    let (mut ui, mut m) = running();
    ui.leave_app(&mut m, None);
    ui.ui_motion = true;
    ui.apps.has_frame = false;
    m.screen = Screen::Home;
    draw(&ui, &m);
    // Home to Apps slides; the app starts while it still does.
    Ui::go(&mut m, Screen::Apps, "");
    let sliding = draw(&ui, &m).len();
    ui.show_app(&mut m, "LBreakoutHD");
    ui.apps.has_frame = true;
    let quads = draw(&ui, &m);
    assert_eq!(videos(&quads), 1, "no Tex::Video quad is drawn");
    assert_eq!(quads.len(), 1, "a slide into the app");

    ui.leave_app(&mut m, None);
    assert_eq!(m.screen, Screen::Apps);
    let after = draw(&ui, &m);
    ui.ui_motion = false;
    let still = draw(&ui, &m);
    assert!(sliding > still.len(), "the other screens still slide");
    assert_eq!(videos(&after), 0, "the app slides out");
    assert_eq!(after.len(), still.len(), "a slide out of the app");
}

/// A skin's sprite sheet leaves the time of its next picture behind. It is not on an app's screen.
#[test]
fn a_skin_s_waiting_picture_asks_for_no_redraws() {
    let (ui, m) = running();
    ui.skin_next_picture.set(Some(std::time::Instant::now()));
    draw(&ui, &m);
    assert!(
        !ui.animating(),
        "redrawn on every pass, for a picture not shown"
    );
}

#[test]
fn an_app_ends_the_slide_of_its_title_in_the_list() {
    let mut ui = Ui {
        ui_motion: true,
        ..Default::default()
    };
    let name =
        "An app with a name that is much too long for one row of the list on this small screen";
    ui.apps.list.push(AppRow {
        id: "lbreakouthd".into(),
        name: name.into(),
        version: "1.2.4".into(),
    });
    let mut m = AppModel {
        screen: Screen::Apps,
        ..Default::default()
    };
    draw(&ui, &m);
    crate::titles::later(std::time::Duration::from_millis(2300));
    draw(&ui, &m);
    assert!(ui.titles_sliding(), "the name slides in the list");
    ui.show_app(&mut m, name);
    ui.apps.has_frame = true;
    draw(&ui, &m);
    draw(&ui, &m);
    assert!(
        !ui.titles_sliding(),
        "the loop still waits for a title behind the app"
    );
}
