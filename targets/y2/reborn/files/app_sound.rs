//! An app's sound, from its pipe to a stream the decoder reads (mogrix).
use std::{
    io::{self, PipeReader},
    sync::Arc,
    time::Instant,
};

/// Tells the time.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

struct Shared;

pub(crate) struct AppSound {
    shared: Arc<Shared>,
}

impl AppSound {
    pub(crate) fn start_with(_pipe: PipeReader, _clock: Clock) -> io::Result<AppSound> {
        todo!()
    }

    pub(crate) fn take_stream(&self) -> io::Result<Option<PipeReader>> {
        todo!()
    }

    pub(crate) fn quiet(&self) {
        todo!()
    }

    pub(crate) fn key(&self) {
        todo!()
    }

    pub(crate) fn sounding(&self, _now: Instant) -> bool {
        todo!()
    }

    pub(crate) fn finished(&self) -> bool {
        todo!()
    }

    fn wake(&self) {
        todo!()
    }
}

#[cfg(test)]
#[path = "app_sound_tests.rs"]
mod tests;
