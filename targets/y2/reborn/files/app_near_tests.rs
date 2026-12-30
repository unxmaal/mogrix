//! An app that sees what is near: a whole `Runtime`, whose radios are the test. Build
//! `mogrix-testapp` first: `cargo build -p mogrix-apphost --bins`. Its mode `near` sends what it
//! is started with, and writes down what it is told.
use super::sound_life_tests::Reborn;
use crate::*;
use serde_json::Value;
use std::sync::{
    mpsc::{channel, sync_channel, Receiver},
    Arc,
};

const ASKS_WIFI: &str = r#"exec "$APP" near '{"search":"wifi"}' '{"light":true}'"#;
const ASKS_BLUETOOTH: &str = r#"exec "$APP" near '{"search":"bluetooth"}'"#;
const ON: &str = r#"{"on":true,"search":"wifi"}"#;
const ADDRESS: &str = "02:00:00:00:00:01";

struct Rig {
    reborn: Reborn,
    wifi: Receiver<wifi::Command>,
    bluetooth: Receiver<bluetooth::Command>,
}

impl Rig {
    /// Clock runs this, and may see these.
    fn new(sees: &str, body: &str) -> Rig {
        let mut reborn = Reborn::new();
        reborn.install(false, body);
        let file = reborn.folder.0.join("apps/clock/1.0-00000000/app.json");
        let manifest = fs::read_to_string(&file).unwrap();
        let sees = format!(r#"{{"near":{sees},"#);
        fs::write(file, manifest.replacen('{', &sees, 1)).unwrap();
        let (commands, wifi) = sync_channel(8);
        let (_, events) = channel();
        reborn.rt.wifi = Some(wifi::Wifi { commands, events });
        reborn.rt.wifi_state = wifi::Status {
            available: true,
            enabled: true,
            state: "COMPLETED".into(),
            ..Default::default()
        };
        let (service, bluetooth) = bluetooth::Bluetooth::detached().unwrap();
        reborn.rt.bluetooth = Some(service);
        reborn.rt.bt_state.wanted = true;
        reborn.rt.bt_state.service = "ready".into();
        reborn.rt.last_activity = Instant::now();
        Rig {
            reborn,
            wifi,
            bluetooth,
        }
    }

    fn searching() -> Rig {
        let mut rig = Rig::new(r#"["wifi"]"#, ASKS_WIFI);
        rig.reborn.launch();
        rig.until_told(ON);
        assert!(rig.reborn.rt.near_holds_light());
        rig
    }

    fn told(&self) -> String {
        let file = self.reborn.folder.0.join("apps/state/clock/near");
        fs::read_to_string(file).unwrap_or_default()
    }

    /// As the main loop does it, until the app has this line.
    fn until_told(&mut self, line: &str) {
        let file = self.reborn.folder.0.join("apps/state/clock/near");
        self.reborn.until(line, |_| {
            let told = fs::read_to_string(&file).unwrap_or_default();
            told.lines().any(|told| told == line)
        });
    }

    fn tick(&mut self) {
        self.reborn.rt.near_tick(Instant::now());
    }

    /// Whether Wi-Fi was told to listen, each time it was told anything of that.
    fn listens(&self) -> Vec<bool> {
        let hear = |command| match command {
            wifi::Command::Hear(on) => Some(on),
            _ => None,
        };
        self.wifi.try_iter().filter_map(hear).collect()
    }

    fn hears(&mut self, run: u64) {
        self.reborn.rt.wifi_state.heard = Some(Arc::new(wifi::Hearing {
            run,
            found: Ok(vec![wifi::Heard {
                address: ADDRESS.into(),
                name: "Made up".into(),
                dbm: -48,
                mhz: 2437,
            }]),
        }));
        self.tick();
    }
}

#[test]
fn an_app_is_told_what_wifi_hears_and_never_an_address() {
    let mut rig = Rig::searching();
    rig.tick();
    assert_eq!(rig.listens(), [true]);
    rig.hears(1);
    rig.until_told(
        r#"{"list":[{"age":0,"band":2,"channel":6,"dbm":-48,"id":1,"name":"Made up"}],"near":"wifi"}"#,
    );
    assert!(!rig.told().contains(ADDRESS));
    let logs = fs::read_dir(rig.reborn.folder.0.join("logs")).unwrap();
    for log in logs.flatten().filter(|log| log.path().is_file()) {
        let log = String::from_utf8_lossy(&fs::read(log.path()).unwrap()).into_owned();
        assert!(!log.contains(ADDRESS) && !log.contains("Made up"), "{log}");
    }
}

#[test]
fn an_app_is_told_what_bluetooth_hears() {
    let mut rig = Rig::new(r#"["bluetooth"]"#, ASKS_BLUETOOTH);
    rig.reborn.launch();
    rig.until_told(r#"{"on":true,"search":"bluetooth"}"#);
    let commands: Vec<_> = rig.bluetooth.try_iter().collect();
    let [bluetooth::Command::Strengths(true)] = commands.as_slice() else {
        panic!("{commands:?}");
    };
    rig.tick();
    let device = rig.reborn.rt.bt_state.devices[0].path.clone();
    rig.reborn.rt.bt_state.strengths = Some(vec![bluetooth::Strength {
        path: device,
        dbm: -61,
        boottime_s: reborn_platform::scrobble::boottime_ms() / 1000,
    }]);
    let told = |rig: &Rig| {
        let told = rig.told();
        let mut told = told
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap());
        told.find(|told| told["near"] == "bluetooth")
    };
    let end = Instant::now() + super::sound_life_tests::LIMIT;
    let list = loop {
        assert!(Instant::now() < end, "no list");
        rig.tick();
        rig.reborn.pass();
        if let Some(list) = told(&rig) {
            break list;
        }
    };
    let row = &list["list"][0];
    assert_eq!(
        (&row["name"], &row["dbm"]),
        (&"Pretend".into(), &json!(-61))
    );
    assert!(row["channel"].is_null());
}

#[test]
fn an_app_that_ends_lets_go_of_radio_and_light() {
    let mut rig = Rig::searching();
    rig.tick();
    rig.reborn
        .rt
        .apps
        .running
        .as_mut()
        .unwrap()
        .close(Instant::now());
    // At once, however long the app takes to save.
    rig.reborn.pass();
    assert_eq!(rig.listens(), [true, false]);
    assert!(!rig.reborn.rt.near_holds_light());
    assert!(rig.reborn.rt.apps.near.is_none());
    rig.reborn.until_over();
}

#[test]
fn an_app_that_crashes_lets_go_of_radio_and_light() {
    let body = format!("(while [ ! -e \"$DIE\" ]; do sleep 0.05; done; kill -9 $$) &\n{ASKS_WIFI}");
    let mut rig = Rig::new(r#"["wifi"]"#, &body);
    rig.reborn.launch();
    rig.until_told(ON);
    rig.tick();
    rig.reborn.die();
    rig.reborn.until_over();
    assert_eq!(rig.listens(), [true, false]);
    assert!(!rig.reborn.rt.near_holds_light());
}

#[test]
fn the_dark_ends_both_and_the_app_hears_of_it() {
    let mut rig = Rig::searching();
    rig.reborn.rt.model.screen_off = true;
    rig.reborn.rt.near_in_the_dark();
    assert!(!rig.reborn.rt.near_holds_light());
    rig.until_told(r#"{"on":false,"search":"wifi","why":"hidden"}"#);
    rig.until_told(r#"{"light":false,"why":"hidden"}"#);
    // It does not begin again by itself.
    rig.reborn.rt.model.screen_off = false;
    rig.reborn.a_while();
    assert_eq!(rig.told().matches(ON).count(), 1);
}

#[test]
fn a_dialog_over_the_app_ends_both() {
    let mut rig = Rig::searching();
    rig.reborn.rt.model.navigation.modal = Some(reborn_core::Modal::QuickMenu);
    rig.until_told(r#"{"on":false,"search":"wifi","why":"hidden"}"#);
    assert!(!rig.reborn.rt.near_holds_light());
}

#[test]
fn a_search_waits_while_the_player_connects() {
    let mut rig = Rig::new(r#"["wifi"]"#, ASKS_WIFI);
    rig.reborn.rt.wifi_state.scan = reborn_core::RadioScan::Scanning;
    rig.reborn.launch();
    rig.until_told(r#"{"on":false,"search":"wifi","why":"connecting"}"#);
    assert!(rig.listens().is_empty());
    rig.reborn.rt.wifi_state.scan = Default::default();
    rig.until_told(ON);
}

#[test]
fn a_radio_that_is_off_stays_off_and_one_not_asked_for_is_not_given() {
    let mut rig = Rig::new(r#"["wifi"]"#, ASKS_WIFI);
    rig.reborn.rt.wifi_state.enabled = false;
    rig.reborn.launch();
    rig.until_told(r#"{"on":false,"search":"wifi","why":"radio_off"}"#);
    assert_eq!(rig.wifi.try_iter().count(), 0);
    let mut rig = Rig::new(r#"["wifi"]"#, ASKS_BLUETOOTH);
    rig.reborn.launch();
    rig.until_told(r#"{"on":false,"search":"bluetooth","why":"not_allowed"}"#);
    assert_eq!(rig.bluetooth.try_iter().count(), 0);
}
