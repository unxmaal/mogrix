//! Our apps as one of the parties that Reborn asks before sleep (mogrix).
//!
//! Nothing here is a copy that a pass of the main loop brings up to date: in the
//! dark a pass may be seconds away, and the installer's news wait for the light.
//! The sound is asked itself, and the installer's thread says when it is done.
use crate::app_sound::Ear;
use reborn_platform::party::{Answer, For, Need, Party};
use reborn_platform::power::AwakeReason;
#[cfg(test)]
use std::{cell::Cell, time::Duration};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Weak,
    },
    time::Instant,
};

/// What of one app can be heard. It goes with the app.
pub(crate) struct Voice {
    ear: Option<Ear>,
    /// The app is closing, or its sound has been stopped.
    hushed: AtomicBool,
}

impl Voice {
    pub(crate) fn new(ear: Option<Ear>) -> Arc<Voice> {
        let hushed = AtomicBool::new(false);
        Arc::new(Voice { ear, hushed })
    }

    pub(crate) fn hush(&self, hushed: bool) {
        self.hushed.store(hushed, Ordering::Relaxed);
    }

    fn sounding(&self, now: Instant) -> bool {
        let ear = self.ear.as_ref();
        !self.hushed.load(Ordering::Relaxed) && ear.is_some_and(|ear| ear.sounding(now))
    }
}

/// Where the manager puts the voice of the app that it starts.
#[derive(Default)]
pub(crate) struct Stage {
    pub(crate) voice: RefCell<Weak<Voice>>,
    /// How much later it is in a test, for whether an app can be heard.
    #[cfg(test)]
    pub(crate) later: Cell<Duration>,
}

pub(crate) struct AppParty {
    stage: Rc<Stage>,
    /// The installer installs or removes.
    installing: Arc<AtomicBool>,
}

impl AppParty {
    pub(crate) fn new(stage: Rc<Stage>, installing: Arc<AtomicBool>) -> AppParty {
        AppParty { stage, installing }
    }
}

impl Party for AppParty {
    fn need(&self, now: Instant) -> Option<Need> {
        if self.audible(now) {
            return Some(Need {
                keep_wifi: true,
                ..Need::open(AwakeReason::Playing)
            });
        }
        let installing = self.installing.load(Ordering::Relaxed);
        installing.then(|| Need::open(AwakeReason::Busy))
    }

    fn audible(&self, now: Instant) -> bool {
        #[cfg(test)]
        let now = now + self.stage.later.get();
        let voice = self.stage.voice.borrow().upgrade();
        voice.is_some_and(|voice| voice.sounding(now))
    }

    fn begin(&mut self, _what: For, _deadline: Instant) {}

    fn poll(&mut self) -> Answer {
        Answer::Ready
    }

    fn resume(&mut self) {}
}
