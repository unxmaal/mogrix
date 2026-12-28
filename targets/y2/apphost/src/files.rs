//! What an app and its host say to each other about the SD card.
//!
//! Over a `SOCK_SEQPACKET` socket of its own, one JSON object to a message, of at
//! most 64 KiB. The app asks, one thing at a time, and is answered in order. What
//! it sends is not trusted.
//!
//! ```text
//! {"n":1,"ask":"card"}                                       {"n":1,"card":"ID"}
//! {"n":2,"ask":"list","card":"ID","path":"A","after":""}     {"n":2,"entries":[...],"more":false}
//! {"n":3,"ask":"open","card":"ID","path":"A/1.WAV"}          {"n":3,"open":true} and the file
//! {"tell":"card_released"}                                   {"tell":"card_going"}
//! ```
//!
//! A thread of its own makes the answers, as a card can hang. The host itself
//! never waits here: it says where the card is and asks whether it is free.

use crate::card::{Card, Entry, Kind, Trouble};
use crate::sys;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
#[cfg(feature = "testkit")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// The most bytes of a message, either way.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// What an answer with a list needs besides its entries.
const AROUND_ENTRIES: usize = 128;
/// How long an app has to let go of a card that is going.
pub const RELEASE_LIMIT: Duration = Duration::from_secs(2);
/// How long an answer waits for an app that does not read. Its socket is then
/// closed.
pub const SEND_LIMIT: Duration = Duration::from_secs(2);
/// The most messages that wait for an app: one answer, and what it was told of
/// the card meanwhile.
const MAX_WAITING: usize = 8;

/// The host's side for one app. Dropping it closes the socket.
#[derive(Debug)]
pub struct Files {
    shared: Arc<Shared>,
    /// The other end of `Shared::bell`.
    heard: UnixStream,
}

/// What the host and the thread share. Neither keeps the lock while it waits for
/// the card or the app.
#[derive(Debug)]
struct Shared {
    socket: OwnedFd,
    state: Mutex<State>,
    bell: UnixStream,
    #[cfg(feature = "testkit")]
    hangs: AtomicBool,
}

#[derive(Debug, Default)]
struct State {
    card: Option<Arc<Card>>,
    /// The host waits for the card to be free.
    going: bool,
    /// The app has been given a file, and has not said since that it let go.
    opened: bool,
    /// The card that the thread is looking at.
    looking: Option<Arc<Card>>,
    closed: bool,
    waiting: VecDeque<Message>,
}

#[derive(Debug)]
struct Message {
    /// The number of the request that it answers.
    n: u64,
    text: String,
    file: Option<File>,
}

impl State {
    fn is_free(&self) -> bool {
        !self.opened && self.looking.is_none()
    }

    /// Whether this card is still the one that is there.
    fn has(&self, card: &Arc<Card>) -> bool {
        self.card.as_ref().is_some_and(|own| Arc::ptr_eq(own, card))
    }

    /// Has no card any more. A file that is still here is closed, and not given.
    fn lose_card(&mut self, going: bool) {
        self.card = None;
        self.going = going;
        for message in &mut self.waiting {
            if message.file.is_some() {
                *message = refusal(message.n, Trouble::NoCard);
            }
        }
    }
}

impl Files {
    /// Answers what the app asks from now on. `card` is the one that is there.
    pub fn start(socket: OwnedFd, card: Option<Card>) -> io::Result<Files> {
        let (heard, bell) = UnixStream::pair()?;
        heard.set_nonblocking(true)?;
        bell.set_nonblocking(true)?;
        let state = State {
            card: card.map(Arc::new),
            ..State::default()
        };
        let shared = Arc::new(Shared {
            socket,
            state: Mutex::new(state),
            bell,
            #[cfg(feature = "testkit")]
            hangs: AtomicBool::new(false),
        });
        let theirs = Arc::clone(&shared);
        // Never waited for, as the card may not let it go.
        thread::Builder::new()
            .name("app-files".to_owned())
            .spawn(move || {
                // The music and the screen come first.
                sys::lower_thread_priority();
                theirs.serve();
                theirs.close(&mut theirs.state());
            })?;
        Ok(Files { shared, heard })
    }

    /// The card is about to be taken away in good order. Nothing on it is given
    /// from here on.
    pub fn card_going(&self) {
        let mut state = self.shared.state();
        state.lose_card(true);
        self.shared.tell(&mut state, "card_going");
    }

    /// The card is not there any more.
    pub fn card_gone(&self) {
        let mut state = self.shared.state();
        state.lose_card(false);
        self.shared.tell(&mut state, "card_gone");
    }

    /// There is a card, after there was none.
    pub fn card_here(&self, card: Card) {
        let mut state = self.shared.state();
        state.card = Some(Arc::new(card));
        state.going = false;
        self.shared.tell(&mut state, "card_here");
    }

    /// Whether nothing of the card is open: the app has opened no file since it
    /// last said that it let go, or since its start, and no answer is being made.
    pub fn is_free(&self) -> bool {
        self.shared.state().is_free()
    }

    /// The app is answered no more. Its socket closes.
    pub fn close(&self) {
        self.shared.close(&mut self.shared.state());
    }

    /// Whether the app is no longer answered.
    pub fn is_closed(&self) -> bool {
        self.shared.state().closed
    }

    /// Readable once a card that is going may have become free, until `hear`.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.heard.as_fd()
    }

    pub fn hear(&self) {
        // This end is never at its end, as `shared` has the other one.
        while matches!((&self.heard).read(&mut [0; 16]), Ok(1..)) {}
    }

    /// For tests: whether the card hangs.
    #[cfg(feature = "testkit")]
    pub fn hang(&self, hangs: bool) {
        self.shared.hangs.store(hangs, Ordering::SeqCst);
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        self.close();
    }
}

/// What an app sent.
enum Said {
    Ask(u64, Ask),
    Bad(u64),
    Released,
    /// Something of a later version.
    Unknown,
}

enum Ask {
    Card,
    List {
        card: String,
        path: String,
        after: String,
    },
    Open {
        card: String,
        path: String,
    },
}

impl Said {
    fn read(message: &[u8]) -> Said {
        let Ok(Value::Object(said)) = serde_json::from_slice(message) else {
            return Said::Bad(0);
        };
        let text = |key| Some(said.get(key)?.as_str()?.to_owned());
        let n = said.get("n").and_then(Value::as_u64);
        if let (None, Some(tell)) = (said.get("ask"), text("tell")) {
            return match tell.as_str() {
                "card_released" => Said::Released,
                _ => Said::Unknown,
            };
        }
        let ask = || match text("ask")?.as_str() {
            "card" => Some(Ask::Card),
            "list" => Some(Ask::List {
                card: text("card")?,
                path: text("path")?,
                after: match said.get("after") {
                    None => String::new(),
                    Some(_) => text("after")?,
                },
            }),
            "open" => Some(Ask::Open {
                card: text("card")?,
                path: text("path")?,
            }),
            _ => None,
        };
        match (n, ask()) {
            (Some(n), Some(ask)) => Said::Ask(n, ask),
            (n, _) => Said::Bad(n.unwrap_or_default()),
        }
    }
}

fn refusal(n: u64, trouble: Trouble) -> Message {
    let error = match trouble {
        Trouble::NoCard => "no_card",
        Trouble::OtherCard => "other_card",
        Trouble::NotFound => "not_found",
        Trouble::NotAFile => "not_a_file",
        Trouble::NotAFolder => "not_a_folder",
        Trouble::TooMany => "too_many",
        Trouble::BadRequest => "bad_request",
        Trouble::Io => "io",
    };
    Message {
        n,
        text: json!({"n": n, "error": error}).to_string(),
        file: None,
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers until the socket is closed or the app does not read.
    fn serve(&self) {
        let mut bytes = vec![0; MAX_MESSAGE];
        while sys::wait_readable(&[Some(self.socket.as_fd())], None).is_ok() {
            let said = match sys::receive_now(self.socket.as_fd(), &mut bytes) {
                // One that is too long has been cut off.
                Ok(Some(length)) => bytes.get(..length).map_or(Said::Bad(0), Said::read),
                Err(error) if error.kind() == ErrorKind::WouldBlock => continue,
                Ok(None) | Err(_) => return,
            };
            let answer = match said {
                Said::Ask(n, ask) => self.answer(n, ask),
                Said::Bad(n) => refusal(n, Trouble::BadRequest),
                Said::Released => {
                    let mut state = self.state();
                    state.opened = false;
                    self.ring_if_free(&state);
                    continue;
                }
                Said::Unknown => continue,
            };
            if !self.give(answer) {
                return;
            }
        }
    }

    fn answer(&self, n: u64, ask: Ask) -> Message {
        let (card, look): (_, &dyn Fn(&Arc<Card>) -> _) = match &ask {
            Ask::Card => {
                let state = self.state();
                let id = state.card.as_ref().map(|card| card.id.as_str());
                return Message {
                    n,
                    text: json!({"n": n, "card": id}).to_string(),
                    file: None,
                };
            }
            Ask::List { card, path, after } => (card, &|card| self.list(n, card, path, after)),
            Ask::Open { card, path } => (card, &|card| {
                let file = Some(card.open(path)?);
                let text = json!({"n": n, "open": true}).to_string();
                Ok(Message { n, text, file })
            }),
        };
        let there = {
            let mut state = self.state();
            match &state.card {
                None => return refusal(n, Trouble::NoCard),
                Some(there) if there.id != *card => return refusal(n, Trouble::OtherCard),
                Some(there) => {
                    let there = Arc::clone(there);
                    state.looking = Some(Arc::clone(&there));
                    there
                }
            }
        };
        self.wait_for_card();
        // `give` ends the looking.
        look(&there).unwrap_or_else(|trouble| refusal(n, trouble))
    }

    fn list(&self, n: u64, card: &Arc<Card>, path: &str, after: &str) -> Result<Message, Trouble> {
        let mut entries = String::new();
        let mut fits = |entry: &Entry| {
            let kind = match entry.kind {
                Kind::Folder => "dir",
                Kind::File => "file",
            };
            let text = json!({
                "name": entry.name,
                "kind": kind,
                "size": entry.size,
                "modified": entry.modified,
            })
            .to_string();
            let fits = entries.len() + text.len() < MAX_MESSAGE - AROUND_ENTRIES;
            if fits {
                if !entries.is_empty() {
                    entries.push(',');
                }
                entries.push_str(&text);
            }
            fits
        };
        let wanted = || {
            let state = self.state();
            !state.closed && state.has(card)
        };
        let page = card.list(path, after, &mut fits, &wanted)?;
        let left_out = match page.left_out {
            0 => String::new(),
            count => format!(r#","left_out":{count}"#),
        };
        let more = page.more;
        let text = format!(r#"{{"n":{n},"entries":[{entries}],"more":{more}{left_out}}}"#);
        let file = None;
        Ok(Message { n, text, file })
    }

    /// Sends an answer, waiting for the app to read others first. Returns whether
    /// it did.
    fn give(&self, mut answer: Message) -> bool {
        {
            let mut state = self.state();
            let looked_at = state.looking.take();
            if looked_at.is_some_and(|card| !state.has(&card)) {
                answer = refusal(answer.n, Trouble::NoCard);
            }
            state.waiting.push_back(answer);
            self.ring_if_free(&state);
        }
        let end = Instant::now() + SEND_LIMIT;
        loop {
            {
                let mut state = self.state();
                self.send(&mut state);
                if state.closed || state.waiting.is_empty() {
                    return !state.closed;
                }
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || sys::wait_writable(self.socket.as_fd(), left).is_err() {
                return false;
            }
        }
    }

    /// Tells the app of its card. Only if the thread is waiting for the app does
    /// this wait too, and then not here.
    fn tell(&self, state: &mut State, what: &str) {
        let text = json!({ "tell": what }).to_string();
        let (n, file) = (0, None);
        let behind = !state.waiting.is_empty();
        if state.closed {
            return;
        }
        state.waiting.push_back(Message { n, text, file });
        if !behind {
            self.send(state);
        }
        // Nobody would send it later, or there are too many.
        if (!behind && !state.waiting.is_empty()) || state.waiting.len() > MAX_WAITING {
            self.close(state);
        }
    }

    /// Sends what waits, as far as the app has room for it.
    fn send(&self, state: &mut State) {
        while let Some(Message { n, text, file }) = state.waiting.front() {
            let files: Vec<_> = file.iter().map(AsFd::as_fd).collect();
            let sent = sys::send_with_files(self.socket.as_fd(), text.as_bytes(), &files);
            match sent {
                Ok(()) => {
                    state.opened |= !files.is_empty();
                    state.waiting.pop_front();
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                // The app has yet to read so many that no more may be on the way.
                Err(error) if error.raw_os_error() == Some(libc::ETOOMANYREFS) => {
                    let refusal = refusal(*n, Trouble::TooMany);
                    state.waiting.pop_front();
                    state.waiting.push_front(refusal);
                }
                Err(_) => return self.close(state),
            }
        }
    }

    fn close(&self, state: &mut State) {
        state.closed = true;
        state.waiting.clear();
        // Fails only if the app has closed its end.
        let _ = sys::shut_down(self.socket.as_fd());
        self.ring_if_free(state);
    }

    fn ring_if_free(&self, state: &State) {
        if state.going && state.is_free() {
            // One that is full has rung already.
            let _ = (&self.bell).write(&[0]);
        }
    }

    #[cfg(not(feature = "testkit"))]
    fn wait_for_card(&self) {}

    #[cfg(feature = "testkit")]
    fn wait_for_card(&self) {
        while self.hangs.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
    }
}
