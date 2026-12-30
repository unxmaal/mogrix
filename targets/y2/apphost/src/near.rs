//! What an app and its host say to each other about the air: which access points and Bluetooth
//! devices are heard, and how strong. `docs/y2/app-near.md` has the messages.
//!
//! What the app sends is not trusted. What is heard is private: addresses reach neither the app
//! nor a log, and no type here that has a name or an address in it can be printed.

use crate::manifest;
use crate::sys;
use serde::Deserialize;
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

/// The most bytes of a message, either way.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// How long a message waits for an app that does not read. Its socket is then closed.
pub const SEND_LIMIT: Duration = Duration::from_secs(2);
/// The most messages read in one pass.
const MAX_READS: usize = 32;
/// The most senders in a list.
const MAX_LIST: usize = 128;
/// The most senders that are given a number in one run of an app.
const MAX_SENDERS: usize = 4096;
/// A sender that is silent for this long goes from the list.
const FORGOTTEN: Duration = Duration::from_secs(60);
/// The most bytes of a name.
const MAX_NAME: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Radio {
    Wifi,
    Bluetooth,
}

impl Radio {
    fn as_str(self) -> &'static str {
        match self {
            Radio::Wifi => "wifi",
            Radio::Bluetooth => "bluetooth",
        }
    }
}

/// One access point or device.
pub struct Sender {
    pub address: String,
    pub name: String,
    pub dbm: i32,
    /// Whole seconds since it was heard.
    pub age_s: u32,
    /// Where an access point sends.
    pub mhz: Option<u32>,
}

/// All that one radio hears.
pub type Heard = (Radio, Vec<Sender>);

/// The radios and the light, as the player lends them to the app in front. A reason is one of
/// the words of the messages; any other is told as `failed`.
pub trait Air {
    /// Why this search may not run now. Costs nothing.
    fn refusal(&self, radio: Radio) -> Option<&str>;
    /// Starts this search in place of the one that runs, or only ends that.
    fn search(&mut self, radio: Option<Radio>) -> Result<(), String>;
    /// Once, why a search ended that `search` had not ended.
    fn search_ended(&mut self) -> Option<&str>;
    /// What is new. To be asked all the time while there is a search or the light is held.
    fn heard(&mut self) -> Option<Heard>;
    fn light(&mut self, on: bool) -> Result<(), &str>;
    /// Once, why the light ended by itself.
    fn light_ended(&mut self) -> Option<&str>;
}

/// What an app sends: one of these, and nothing else in the message.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Said {
    Search(What),
    Light(bool),
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum What {
    Wifi,
    Bluetooth,
    Off,
}

/// The last of each that the app said in one pass.
#[derive(Debug, Default)]
struct Asked {
    search: Option<Option<Radio>>,
    light: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Search {
    None,
    Runs(Radio),
    /// The player connects to something, and the search goes on after that.
    Waits(Radio),
}

impl Search {
    fn radio(self) -> Option<Radio> {
        match self {
            Search::None => None,
            Search::Runs(radio) | Search::Waits(radio) => Some(radio),
        }
    }
}

struct Message {
    text: String,
    is_list: bool,
}

/// The host's side for one app. It never waits. `end` it when the app leaves: only that and
/// `pass` let go of the radios.
pub struct Near {
    /// `None` once it is closed.
    socket: Option<OwnedFd>,
    allowed: manifest::Near,
    search: Search,
    light: bool,
    senders: Senders,
    waiting: VecDeque<Message>,
    /// Since when the app has taken nothing of what waits.
    stuck: Option<Instant>,
}

impl Near {
    pub fn new(socket: OwnedFd, allowed: manifest::Near) -> Near {
        Near {
            socket: Some(socket),
            allowed,
            search: Search::None,
            light: false,
            senders: Senders::default(),
            waiting: VecDeque::new(),
            stuck: None,
        }
    }

    /// Readable when the app has said something. `None` once it is closed.
    pub fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.socket.as_ref().map(AsFd::as_fd)
    }

    pub fn is_closed(&self) -> bool {
        self.socket.is_none()
    }

    /// How long the app still has to read, if something waits for it.
    pub fn rest(&self, now: Instant) -> Option<Duration> {
        let since = now.saturating_duration_since(self.stuck?);
        Some(SEND_LIMIT.saturating_sub(since))
    }

    /// Hears the app and tells it what is new. `in_front`: it is what the owner sees.
    pub fn pass(&mut self, air: &mut impl Air, in_front: bool, now: Instant) {
        if self.is_closed() {
            return;
        }
        self.follow(air, in_front);
        let Some(asked) = self.receive() else {
            return self.end(air);
        };
        if let Some(radio) = asked.search {
            self.asked_search(air, in_front, radio);
        }
        if let Some(on) = asked.light {
            self.asked_light(air, in_front, on);
        }
        if self.search != Search::None || self.light {
            // Asked while it waits too, or the player takes the app for gone.
            if let Some((radio, heard)) = air.heard() {
                if self.search == Search::Runs(radio) {
                    self.senders.take(radio, heard, now);
                    self.tell_list(radio, now);
                }
            }
        }
        if !self.flush(now) {
            self.end(air);
        }
    }

    /// Ends search and light, and closes the socket.
    pub fn end(&mut self, air: &mut impl Air) {
        if self.search != Search::None {
            // Ending one cannot be refused.
            let _ = air.search(None);
        }
        if self.light {
            let _ = air.light(false);
        }
        self.search = Search::None;
        self.light = false;
        self.waiting.clear();
        self.stuck = None;
        self.socket = None;
    }

    /// What ended by itself, or can go on.
    fn follow(&mut self, air: &mut impl Air, in_front: bool) {
        if let Some(why) = air.search_ended().map(known) {
            if let Search::Runs(radio) = self.search {
                self.no_search(radio, why);
            }
        }
        if let Some(why) = air.light_ended().map(known) {
            if self.light {
                self.no_light(why);
            }
        }
        if !in_front {
            if let Some(radio) = self.search.radio() {
                let _ = air.search(None);
                self.no_search(radio, "hidden");
            }
            if self.light {
                let _ = air.light(false);
                self.no_light("hidden");
            }
        }
        if let Search::Waits(radio) = self.search {
            self.begin(air, radio);
        }
    }

    /// All that the app has said, or `None` if it broke the rules or has gone.
    fn receive(&self) -> Option<Asked> {
        let socket = self.socket.as_ref()?;
        let mut bytes = vec![0; MAX_MESSAGE];
        let mut asked = Asked::default();
        for _ in 0..MAX_READS {
            let length = match sys::receive_now(socket.as_fd(), &mut bytes) {
                Ok(length) => length?,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return None,
            };
            // One that is too long has been cut off.
            match serde_json::from_slice(bytes.get(..length)?).ok()? {
                Said::Search(What::Wifi) => asked.search = Some(Some(Radio::Wifi)),
                Said::Search(What::Bluetooth) => asked.search = Some(Some(Radio::Bluetooth)),
                Said::Search(What::Off) => asked.search = Some(None),
                Said::Light(on) => asked.light = Some(on),
            }
        }
        Some(asked)
    }

    fn asked_search(&mut self, air: &mut impl Air, in_front: bool, radio: Option<Radio>) {
        if self.search.radio() == radio {
            return;
        }
        if let Some(old) = self.search.radio() {
            let _ = air.search(None);
            self.no_search(old, "off");
        }
        let Some(radio) = radio else {
            return;
        };
        let allowed = match radio {
            Radio::Wifi => self.allowed.wifi,
            Radio::Bluetooth => self.allowed.bluetooth,
        };
        if !allowed {
            self.no_search(radio, "not_allowed");
        } else if !in_front {
            self.no_search(radio, "hidden");
        } else {
            self.begin(air, radio);
        }
    }

    /// Starts a search that may run. One that waits already is not told so again.
    fn begin(&mut self, air: &mut impl Air, radio: Radio) {
        let refused = air.refusal(radio).map(known);
        let why = match refused {
            Some(why) => why,
            None => match air.search(Some(radio)) {
                Ok(()) => {
                    self.search = Search::Runs(radio);
                    return self.tell(json!({"search": radio.as_str(), "on": true}));
                }
                Err(why) => known(&why),
            },
        };
        if self.search != Search::Waits(radio) || why != "connecting" {
            self.no_search(radio, why);
        }
    }

    /// Tells that this search does not run, or no longer.
    fn no_search(&mut self, radio: Radio, why: &str) {
        self.waiting.retain(|message| !message.is_list);
        self.search = match why {
            "connecting" => Search::Waits(radio),
            _ => Search::None,
        };
        self.tell(json!({"search": radio.as_str(), "on": false, "why": why}));
    }

    fn asked_light(&mut self, air: &mut impl Air, in_front: bool, on: bool) {
        if self.light == on {
            return;
        }
        if !on {
            let _ = air.light(false);
            self.no_light("off");
        } else if !in_front {
            self.no_light("hidden");
        } else {
            match air.light(true).map_err(known) {
                Ok(()) => self.light = true,
                Err(why) => self.no_light(why),
            }
        }
    }

    fn no_light(&mut self, why: &str) {
        self.light = false;
        self.tell(json!({"light": false, "why": why}));
    }

    fn tell(&mut self, message: Value) {
        self.waiting.push_back(Message {
            text: message.to_string(),
            is_list: false,
        });
    }

    fn tell_list(&mut self, radio: Radio, now: Instant) {
        // An older one that the app has not taken is of no use to it.
        self.waiting.retain(|message| !message.is_list);
        let list = self.senders.list(radio, now);
        self.waiting.push_back(Message {
            text: json!({"near": radio.as_str(), "list": list}).to_string(),
            is_list: true,
        });
    }

    /// Sends what the app has room for. Returns whether it is still to be told more.
    fn flush(&mut self, now: Instant) -> bool {
        let Some(socket) = &self.socket else {
            return false;
        };
        while let Some(message) = self.waiting.front() {
            match sys::send_now(socket.as_fd(), message.text.as_bytes()) {
                Ok(()) => {
                    self.waiting.pop_front();
                    self.stuck = None;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    let since = *self.stuck.get_or_insert(now);
                    return now.saturating_duration_since(since) < SEND_LIMIT;
                }
                Err(_) => return false,
            }
        }
        self.stuck = None;
        true
    }
}

/// The words of the messages. The text of an error could have anything in it.
fn known(why: &str) -> &'static str {
    const WORDS: [&str; 6] = [
        "radio_off",
        "bluetooth_sound",
        "connecting",
        "hidden",
        "time",
        "battery",
    ];
    let word = WORDS.into_iter().find(|word| *word == why);
    word.unwrap_or("failed")
}

/// All that was heard in this run of the app, by number.
#[derive(Default)]
struct Senders {
    /// Never taken back, so that a number stays with its sender.
    numbers: HashMap<(Radio, String), u32>,
    rows: HashMap<u32, Row>,
}

struct Row {
    radio: Radio,
    name: String,
    dbm: i32,
    heard: Instant,
    mhz: Option<u32>,
}

impl Senders {
    fn take(&mut self, radio: Radio, heard: Vec<Sender>, now: Instant) {
        for sender in heard {
            let Some(id) = self.number(radio, sender.address) else {
                continue;
            };
            let age = Duration::from_secs(sender.age_s.into());
            // One from before this computer started is as good as forgotten.
            let Some(mut heard) = now.checked_sub(age) else {
                continue;
            };
            let mut name = clean(&sender.name);
            if let Some(old) = self.rows.remove(&id) {
                heard = heard.max(old.heard);
                if name.is_empty() {
                    name = old.name;
                }
            }
            let (dbm, mhz) = (sender.dbm, sender.mhz);
            self.rows.insert(
                id,
                Row {
                    radio,
                    name,
                    dbm,
                    heard,
                    mhz,
                },
            );
        }
        self.rows
            .retain(|_, row| now.saturating_duration_since(row.heard) < FORGOTTEN);
    }

    fn number(&mut self, radio: Radio, address: String) -> Option<u32> {
        let sender = (radio, address);
        if let Some(id) = self.numbers.get(&sender) {
            return Some(*id);
        }
        let taken = self.numbers.len();
        let id = u32::try_from(taken + 1).ok()?;
        (taken < MAX_SENDERS).then(|| {
            self.numbers.insert(sender, id);
            id
        })
    }

    /// The strongest first.
    fn list(&self, radio: Radio, now: Instant) -> Vec<Value> {
        let rows = self.rows.iter().filter(|(_, row)| row.radio == radio);
        let mut rows: Vec<_> = rows.collect();
        rows.sort_by_key(|(id, row)| (Reverse(row.dbm), **id));
        rows.truncate(MAX_LIST);
        rows.into_iter()
            .map(|(id, row)| {
                let age = now.saturating_duration_since(row.heard).as_secs();
                let place = match row.mhz.and_then(place) {
                    Some((band, channel)) => json!({"band": band, "channel": channel}),
                    None => json!({}),
                };
                let row = json!({"id": id, "name": row.name, "dbm": row.dbm, "age": age});
                joined(row, place)
            })
            .collect()
    }
}

/// Two objects as one.
fn joined(one: Value, other: Value) -> Value {
    match (one, other) {
        (Value::Object(mut one), Value::Object(other)) => {
            one.extend(other);
            Value::Object(one)
        }
        (one, _) => one,
    }
}

/// The band, in GHz, and the channel of a frequency.
fn place(mhz: u32) -> Option<(u32, u32)> {
    match mhz {
        2484 => Some((2, 14)),
        2412..=2472 => Some((2, (mhz - 2407) / 5)),
        5160..=5885 => Some((5, (mhz - 5000) / 5)),
        _ => None,
    }
}

/// Without control characters, and cut between two characters.
fn clean(name: &str) -> String {
    let mut clean = String::new();
    for c in name.chars().filter(|c| !c.is_control()) {
        if clean.len() + c.len_utf8() > MAX_NAME {
            break;
        }
        clean.push(c);
    }
    clean
}
