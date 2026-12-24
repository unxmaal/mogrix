//! Our apps as one of the parties that Reborn asks before sleep (mogrix).
use reborn_platform::party::{Answer, For, Need, Party};
use std::time::Instant;

pub(crate) struct AppParty;

impl Party for AppParty {
    fn need(&self, _now: Instant) -> Option<Need> {
        None
    }

    fn audible(&self, _now: Instant) -> bool {
        false
    }

    fn begin(&mut self, _what: For, _deadline: Instant) {}

    fn poll(&mut self) -> Answer {
        Answer::Ready
    }

    fn resume(&mut self) {}
}
