//! What an app is told of the air around it, with the test as the app and as the radios.

use mogrix_apphost::manifest;
use mogrix_apphost::near::{Air, Heard, Near, Radio, Sender, MAX_MESSAGE, SEND_LIMIT};
use mogrix_apphost::sys;
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

const BOTH: manifest::Near = manifest::Near {
    wifi: true,
    bluetooth: true,
};
const SECOND: Duration = Duration::from_secs(1);

/// The player's side, as the test wants it.
#[derive(Default)]
struct Radios {
    refuses: Option<&'static str>,
    /// What `search` fails with although nothing was refused.
    fails: Option<&'static str>,
    runs: Option<Radio>,
    starts: usize,
    ended: Option<&'static str>,
    heard: Option<Heard>,
    asked: usize,
    no_light: Option<&'static str>,
    light: bool,
    light_ended: Option<&'static str>,
}

impl Air for Radios {
    fn refusal(&self, _: Radio) -> Option<&str> {
        self.refuses
    }

    fn search(&mut self, radio: Option<Radio>) -> Result<(), String> {
        self.runs = None;
        if let (Some(_), Some(why)) = (radio, self.refuses.or(self.fails)) {
            return Err(why.to_owned());
        }
        self.starts += usize::from(radio.is_some());
        self.runs = radio;
        Ok(())
    }

    fn search_ended(&mut self) -> Option<&str> {
        self.ended.take()
    }

    fn heard(&mut self) -> Option<Heard> {
        self.asked += 1;
        self.heard.take()
    }

    fn light(&mut self, on: bool) -> Result<(), &str> {
        self.light = on && self.no_light.is_none();
        match self.no_light {
            Some(why) if on => Err(why),
            _ => Ok(()),
        }
    }

    fn light_ended(&mut self) -> Option<&str> {
        self.light_ended.take()
    }
}

struct Rig {
    near: Near,
    air: Radios,
    app: OwnedFd,
    now: Instant,
    in_front: bool,
}

impl Rig {
    fn new(allowed: manifest::Near) -> Rig {
        let (host, app) = sys::socket_pair().unwrap();
        Rig {
            near: Near::new(host, allowed),
            air: Radios::default(),
            app,
            now: Instant::now(),
            in_front: true,
        }
    }

    fn send(&self, message: &[u8]) {
        sys::send_now(self.app.as_fd(), message).unwrap();
    }

    fn pass(&mut self) {
        self.near.pass(&mut self.air, self.in_front, self.now);
    }

    /// All that the app was told and has not read.
    fn told(&self) -> Vec<Value> {
        let mut bytes = vec![0; MAX_MESSAGE];
        let mut told = Vec::new();
        loop {
            match sys::receive_now(self.app.as_fd(), &mut bytes) {
                Ok(Some(length)) => told.push(serde_json::from_slice(&bytes[..length]).unwrap()),
                Ok(None) => return told,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return told,
                Err(error) => panic!("{error}"),
            }
        }
    }

    /// Says these at once, and gives what the app is told in the pass after them.
    fn ask(&mut self, messages: &[Value]) -> Vec<Value> {
        for message in messages {
            self.send(message.to_string().as_bytes());
        }
        self.pass();
        self.told()
    }

    fn searching(radio: &str) -> Rig {
        let mut rig = Rig::new(BOTH);
        let told = rig.ask(&[json!({ "search": radio })]);
        assert_eq!(told, [json!({"search": radio, "on": true})]);
        rig
    }

    /// The list the app is given once this was heard.
    fn hears(&mut self, heard: Heard) -> Vec<Value> {
        self.air.heard = Some(heard);
        self.pass();
        let told = self.told();
        let [list] = told.as_slice() else {
            panic!("not one list: {told:?}");
        };
        list["list"].as_array().unwrap().clone()
    }

    fn gone(&self) -> bool {
        sys::hung_up(self.app.as_fd()).unwrap()
    }
}

fn point(address: &str, name: &str, dbm: i32, mhz: u32) -> Sender {
    Sender {
        address: address.to_owned(),
        name: name.to_owned(),
        dbm,
        age_s: 0,
        mhz: Some(mhz),
    }
}

fn device(address: &str, dbm: i32, age_s: u32) -> Sender {
    Sender {
        address: address.to_owned(),
        name: "Speaker".to_owned(),
        dbm,
        age_s,
        mhz: None,
    }
}

fn wifi(senders: Vec<Sender>) -> Heard {
    (Radio::Wifi, senders)
}

fn bluetooth(senders: Vec<Sender>) -> Heard {
    (Radio::Bluetooth, senders)
}

fn no(radio: &str, why: &str) -> Value {
    json!({"search": radio, "on": false, "why": why})
}

#[test]
fn nothing_is_asked_of_the_radios_before_the_app_asks() {
    let mut rig = Rig::new(BOTH);
    rig.pass();
    assert_eq!(rig.told(), [] as [Value; 0]);
    assert_eq!((rig.air.asked, rig.air.starts), (0, 0));
}

#[test]
fn a_search_begins_once_and_ends_when_the_app_says_so() {
    let mut rig = Rig::searching("wifi");
    assert_eq!(rig.air.runs, Some(Radio::Wifi));
    assert!(rig.ask(&[json!({"search": "wifi"})]).is_empty());
    assert_eq!(rig.air.starts, 1);
    assert_eq!(rig.ask(&[json!({"search": "off"})]), [no("wifi", "off")]);
    assert_eq!(rig.air.runs, None);
    assert!(rig.ask(&[json!({"search": "off"})]).is_empty());
}

#[test]
fn the_other_search_ends_the_first_and_its_lists() {
    let mut rig = Rig::searching("wifi");
    let told = rig.ask(&[json!({"search": "bluetooth"})]);
    let on = json!({"search": "bluetooth", "on": true});
    assert_eq!(told, [no("wifi", "off"), on]);
    assert_eq!(rig.air.runs, Some(Radio::Bluetooth));
    // One that was on its way.
    rig.air.heard = Some(wifi(vec![point("a", "Home", -50, 2412)]));
    rig.pass();
    assert!(rig.told().is_empty());
}

/// Else an app could switch the radios to and fro as fast as it can write.
#[test]
fn of_several_messages_at_once_the_last_counts() {
    let mut rig = Rig::new(BOTH);
    let ask = |what: &str| json!({ "search": what });
    let told = rig.ask(&[ask("wifi"), ask("bluetooth"), ask("off"), ask("wifi")]);
    assert_eq!(told, [json!({"search": "wifi", "on": true})]);
    assert_eq!(rig.air.starts, 1);
}

#[test]
fn a_search_must_be_in_the_manifest() {
    for (allowed, radio) in [
        (
            manifest::Near {
                bluetooth: false,
                ..BOTH
            },
            "bluetooth",
        ),
        (
            manifest::Near {
                wifi: false,
                ..BOTH
            },
            "wifi",
        ),
    ] {
        let mut rig = Rig::new(allowed);
        let told = rig.ask(&[json!({ "search": radio })]);
        assert_eq!(told, [no(radio, "not_allowed")]);
        assert_eq!(rig.air.starts, 0);
    }
}

#[test]
fn a_refused_search_says_why_and_is_over() {
    for why in ["radio_off", "bluetooth_sound", "hidden", "failed"] {
        let mut rig = Rig::new(BOTH);
        rig.air.refuses = Some(why);
        assert_eq!(rig.ask(&[json!({"search": "wifi"})]), [no("wifi", why)]);
        // The app has to ask again.
        rig.air.refuses = None;
        rig.pass();
        assert!(rig.told().is_empty());
        assert_eq!(rig.air.starts, 0);
        assert_eq!(rig.ask(&[json!({"search": "wifi"})]).len(), 1);
    }
}

/// The text of an error may have anything in it.
#[test]
fn only_known_words_reach_the_app() {
    let mut rig = Rig::new(BOTH);
    rig.air.fails = Some("Bluetooth busy AA:BB:CC:DD:EE:FF");
    let told = rig.ask(&[json!({"search": "bluetooth"})]);
    assert_eq!(told, [no("bluetooth", "failed")]);
    let mut rig = Rig::searching("wifi");
    rig.air.ended = Some("something new");
    rig.pass();
    assert_eq!(rig.told(), [no("wifi", "failed")]);
}

#[test]
fn connecting_is_a_wait() {
    // At the start, and midway.
    let mut fresh = Rig::new(BOTH);
    fresh.air.refuses = Some("connecting");
    let told = fresh.ask(&[json!({"search": "bluetooth"})]);
    assert_eq!(told, [no("bluetooth", "connecting")]);
    let mut running = Rig::searching("bluetooth");
    running.air.refuses = Some("connecting");
    running.air.ended = Some("connecting");
    running.pass();
    assert_eq!(running.told(), [no("bluetooth", "connecting")]);
    for mut rig in [fresh, running] {
        let (starts, asked) = (rig.air.starts, rig.air.asked);
        // It is told once, and asked for again neither by the app nor in vain.
        assert!(rig.ask(&[json!({"search": "bluetooth"})]).is_empty());
        assert_eq!(rig.air.starts, starts);
        assert!(rig.air.asked > asked, "the light would be forgotten");
        rig.air.refuses = None;
        rig.pass();
        let on = json!({"search": "bluetooth", "on": true});
        assert_eq!(rig.told(), [on]);
        assert_eq!(rig.air.runs, Some(Radio::Bluetooth));
    }
}

#[test]
fn a_wait_ends_when_the_app_or_another_reason_says_so() {
    let waiting = || {
        let mut rig = Rig::new(BOTH);
        rig.air.refuses = Some("connecting");
        rig.ask(&[json!({"search": "bluetooth"})]);
        rig
    };
    let mut rig = waiting();
    let told = rig.ask(&[json!({"search": "off"})]);
    assert_eq!(told, [no("bluetooth", "off")]);
    let mut rig = waiting();
    rig.air.refuses = Some("radio_off");
    rig.pass();
    assert_eq!(rig.told(), [no("bluetooth", "radio_off")]);
    rig.air.refuses = None;
    rig.pass();
    assert!(rig.told().is_empty(), "it began again");
}

#[test]
fn an_app_that_is_not_in_front_has_neither_search_nor_light() {
    let mut rig = Rig::searching("wifi");
    assert!(rig.ask(&[json!({"light": true})]).is_empty());
    assert!(rig.air.light);
    rig.in_front = false;
    rig.pass();
    let dark = json!({"light": false, "why": "hidden"});
    assert_eq!(rig.told(), [no("wifi", "hidden"), dark.clone()]);
    assert_eq!((rig.air.runs, rig.air.light), (None, false));
    let told = rig.ask(&[json!({"search": "wifi"}), json!({"light": true})]);
    assert_eq!(told, [no("wifi", "hidden"), dark]);
    assert_eq!((rig.air.runs, rig.air.light), (None, false));
}

#[test]
fn the_light_is_held_until_somebody_ends_it() {
    let mut rig = Rig::new(BOTH);
    assert!(rig.ask(&[json!({"light": true})]).is_empty());
    assert!(rig.air.light);
    let asked = rig.air.asked;
    rig.pass();
    assert!(rig.air.asked > asked, "it would be forgotten");
    let off = |why: &str| json!({"light": false, "why": why});
    assert_eq!(rig.ask(&[json!({"light": false})]), [off("off")]);
    assert!(!rig.air.light);
    assert!(rig.ask(&[json!({"light": false})]).is_empty());

    for why in ["time", "battery", "hidden"] {
        rig.ask(&[json!({"light": true})]);
        rig.air.light_ended = Some(why);
        rig.pass();
        assert_eq!(rig.told(), [off(why)]);
        rig.air.no_light = Some(why);
        assert_eq!(rig.ask(&[json!({"light": true})]), [off(why)]);
        rig.air.no_light = None;
    }
}

#[test]
fn a_list_has_what_was_heard_the_strongest_first() {
    let mut rig = Rig::searching("wifi");
    rig.air.heard = Some(wifi(vec![
        point("a", "Far", -80, 2484),
        point("b", "Home", -50, 5180),
        point("c", "Home", -60, 2412),
        point("d", "Odd", -90, 1234),
    ]));
    rig.pass();
    let list = json!([
        {"id": 2, "name": "Home", "dbm": -50, "age": 0, "band": 5, "channel": 36},
        {"id": 3, "name": "Home", "dbm": -60, "age": 0, "band": 2, "channel": 1},
        {"id": 1, "name": "Far", "dbm": -80, "age": 0, "band": 2, "channel": 14},
        {"id": 4, "name": "Odd", "dbm": -90, "age": 0},
    ]);
    assert_eq!(rig.told(), [json!({"near": "wifi", "list": list})]);

    let mut rig = Rig::searching("bluetooth");
    let list = rig.hears(bluetooth(vec![device("a", -70, 4)]));
    let expected = json!({"id": 1, "name": "Speaker", "dbm": -70, "age": 4});
    assert_eq!(list, [expected]);
    // One that is empty is told too.
    let mut rig = Rig::searching("wifi");
    assert!(rig.hears(wifi(Vec::new())).is_empty());
}

#[test]
fn an_address_is_in_no_message() {
    let mut rig = Rig::searching("wifi");
    let list = rig.hears(wifi(vec![point("02:00:5e:10:00:01", "", -50, 2412)]));
    assert_eq!(list[0]["name"], "");
    assert!(!json!(list).to_string().contains("5e"));
}

#[test]
fn a_sender_keeps_its_number_and_ages_until_it_is_forgotten() {
    let mut rig = Rig::searching("wifi");
    let (a, b) = (|| point("a", "A", -50, 2412), || point("b", "B", -60, 2412));
    rig.hears(wifi(vec![a(), b()]));
    rig.now += 59 * SECOND;
    let list = rig.hears(wifi(vec![b()]));
    let ages: Vec<_> = list.iter().map(|row| (&row["id"], &row["age"])).collect();
    assert_eq!(json!(ages), json!([[1, 59], [2, 0]]));
    rig.now += SECOND;
    let list = rig.hears(wifi(vec![b()]));
    assert_eq!((list.len(), &list[0]["id"]), (1, &json!(2)));
    let list = rig.hears(wifi(vec![a()]));
    assert_eq!(list[0]["id"], 1);
}

#[test]
fn numbers_and_ages_outlive_the_other_search() {
    let mut rig = Rig::searching("wifi");
    rig.hears(wifi(vec![point("a", "A", -50, 2412)]));
    rig.ask(&[json!({"search": "bluetooth"})]);
    // The same address, but not the same sender.
    let list = rig.hears(bluetooth(vec![device("a", -40, 0)]));
    assert_eq!((list.len(), &list[0]["id"]), (1, &json!(2)));
    rig.now += 11 * SECOND;
    rig.ask(&[json!({"search": "wifi"})]);
    let list = rig.hears(wifi(Vec::new()));
    assert_eq!((&list[0]["id"], &list[0]["age"]), (&json!(1), &json!(11)));
}

#[test]
fn a_silent_device_ages_by_what_the_radio_says() {
    let mut rig = Rig::searching("bluetooth");
    rig.hears(bluetooth(vec![device("a", -40, 5)]));
    rig.now += 3 * SECOND;
    let list = rig.hears(bluetooth(vec![device("a", -40, 8)]));
    assert_eq!(list[0]["age"], 8);
    let list = rig.hears(bluetooth(vec![device("a", -40, 0)]));
    assert_eq!(list[0]["age"], 0);
    let list = rig.hears(bluetooth(vec![device("a", -40, 60)]));
    assert_eq!(list[0]["age"], 0, "it was heard since");
    assert!(rig.hears(bluetooth(vec![device("b", -40, 60)])).len() == 1);
}

#[test]
fn a_name_is_short_clean_and_stays() {
    let mut rig = Rig::searching("wifi");
    let long = "é".repeat(40);
    let list = rig.hears(wifi(vec![
        point("a", "A\u{1b}[2J\n\u{85}B", -50, 2412),
        point("b", &long, -60, 2412),
    ]));
    assert_eq!(list[0]["name"], "A[2JB");
    assert_eq!(list[1]["name"], "é".repeat(32));
    // A device often says its name only now and then.
    let list = rig.hears(wifi(vec![point("a", "", -50, 2412)]));
    assert_eq!(list[0]["name"], "A[2JB");
    let list = rig.hears(wifi(vec![point("a", "New", -50, 2412)]));
    assert_eq!(list[0]["name"], "New");
}

#[test]
fn a_crowd_fits_in_one_message_and_has_an_end() {
    let mut rig = Rig::searching("wifi");
    // As long as a name can become.
    let name = "\"".repeat(64);
    let crowd = |from: usize, dbm: i32| {
        let point = |n: usize| point(&n.to_string(), &name, dbm, 5180);
        wifi((from..from + 1024).map(point).collect())
    };
    assert_eq!(rig.hears(crowd(0, -90)).len(), 128);
    for from in [1024, 2048, 3072] {
        rig.hears(crowd(from, -90));
    }
    rig.now += 60 * SECOND;
    assert!(rig.hears(crowd(4096, -40)).is_empty(), "more than 4096");
    let old = rig.hears(crowd(3072, -50));
    assert_eq!((old.len(), &old[0]["id"]), (128, &json!(3073)));
}

#[test]
fn what_is_no_message_closes_the_socket_and_ends_all() {
    let long = format!(r#"{{"search":"wifi"{}}}"#, " ".repeat(MAX_MESSAGE));
    for bad in [
        "",
        "wifi",
        "{}",
        "[]",
        r#"{"search":"nfc"}"#,
        r#"{"search":true}"#,
        r#"{"search":null}"#,
        r#"{"light":1}"#,
        r#"{"search":"off","light":true}"#,
        r#"{"scan":"wifi"}"#,
        r#"{"search":"off"}{}"#,
        &long,
    ] {
        let mut rig = Rig::searching("wifi");
        rig.ask(&[json!({"light": true})]);
        rig.send(bad.as_bytes());
        // Nothing after it counts.
        let _ = sys::send_now(rig.app.as_fd(), br#"{"search":"bluetooth"}"#);
        rig.pass();
        assert!(rig.near.is_closed() && rig.gone(), "{bad:.40}");
        assert_eq!((rig.air.runs, rig.air.light), (None, false), "{bad:.40}");
        let asked = rig.air.asked;
        rig.pass();
        assert_eq!((rig.air.asked, rig.air.starts), (asked, 1));
    }
}

#[test]
fn an_app_that_closes_its_end_ends_all() {
    let mut rig = Rig::searching("wifi");
    rig.ask(&[json!({"light": true})]);
    let (other, _host) = sys::socket_pair().unwrap();
    rig.app = other;
    rig.pass();
    assert!(rig.near.is_closed());
    assert_eq!((rig.air.runs, rig.air.light), (None, false));
}

#[test]
fn an_app_that_leaves_ends_all() {
    let mut rig = Rig::searching("wifi");
    rig.ask(&[json!({"light": true})]);
    rig.near.end(&mut rig.air);
    assert!(rig.near.is_closed() && rig.gone());
    assert_eq!((rig.air.runs, rig.air.light), (None, false));
}

#[test]
fn an_app_that_does_not_read_is_waited_for_and_then_given_up() {
    let mut rig = Rig::searching("wifi");
    assert_eq!(rig.near.rest(rig.now), None);
    let fill = |rig: &mut Rig| {
        for dbm in 0..10_000 {
            if rig.near.rest(rig.now).is_some() {
                return dbm;
            }
            rig.air.heard = Some(wifi(vec![point("a", "A", -dbm, 2412)]));
            rig.pass();
        }
        panic!("it is never full");
    };
    let last = fill(&mut rig);
    assert_eq!(rig.near.rest(rig.now), Some(SEND_LIMIT));
    // Of the lists that wait, only the newest is of use.
    for dbm in [201, 202, 203] {
        rig.air.heard = Some(wifi(vec![point("a", "A", -dbm, 2412)]));
        rig.pass();
    }
    rig.now += SEND_LIMIT / 2;
    let before = rig.told();
    assert_eq!(before.len(), last as usize - 1);
    rig.pass();
    let after = rig.told();
    assert_eq!(
        (after.len(), &after[0]["list"][0]["dbm"]),
        (1, &json!(-203))
    );
    assert_eq!(rig.near.rest(rig.now), None);

    // A list that waits is not told after the end of its search.
    fill(&mut rig);
    rig.send(br#"{"search":"off"}"#);
    rig.pass();
    rig.told();
    rig.pass();
    assert_eq!(rig.told(), [no("wifi", "off")]);

    rig.ask(&[json!({"search": "wifi"})]);
    fill(&mut rig);
    rig.now += SEND_LIMIT;
    rig.pass();
    assert!(rig.near.is_closed());
    assert_eq!(rig.air.runs, None);
}
