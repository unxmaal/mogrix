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

use crate::card::Card;
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::Duration;

/// The most bytes of a message, either way.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// How long an app has to let go of a card that is going.
pub const RELEASE_LIMIT: Duration = Duration::from_secs(2);
/// How long an answer waits for an app that does not read. Its socket is then
/// closed.
pub const SEND_LIMIT: Duration = Duration::from_secs(2);

/// The host's side for one app. Dropping it closes the socket.
#[derive(Debug)]
pub struct Files;

impl Files {
    /// Answers what the app asks from now on. `card` is the one that is there.
    pub fn start(_socket: OwnedFd, _card: Option<Card>) -> io::Result<Files> {
        Ok(Files)
    }

    /// The card is about to be taken away in good order. Nothing on it is given
    /// from here on.
    pub fn card_going(&self) {}

    /// The card is not there any more.
    pub fn card_gone(&self) {}

    /// There is a card, after there was none.
    pub fn card_here(&self, _card: Card) {}

    /// Whether nothing of the card is open: the app has opened no file since it
    /// last said that it let go, or since its start, and no answer is being made.
    pub fn is_free(&self) -> bool {
        false
    }

    /// The app is answered no more. Its socket closes.
    pub fn close(&self) {}

    /// Whether the app is no longer answered.
    pub fn is_closed(&self) -> bool {
        false
    }

    /// Readable once a card that is going may have become free, until `hear`.
    pub fn fd(&self) -> BorrowedFd<'_> {
        todo!()
    }

    pub fn hear(&self) {}

    /// For tests: whether the card hangs.
    #[cfg(feature = "testkit")]
    pub fn hang(&self, _hangs: bool) {}
}

impl Drop for Files {
    fn drop(&mut self) {
        self.close();
    }
}
