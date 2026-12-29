//! The app with sound as the guest of Reborn's one owner of the output (mogrix).
//!
//! `rt.listening.sound` owns the guest, so it is a handle on the `Desk` that `rt.apps`
//! shares. Nothing here calls into `rt.listening.sound`, and whoever borrows the desk lets
//! go before calling it, as it calls the guest back at once.
use crate::app_car::Car;
use crate::app_party::{Stage, Voice};
use crate::app_sound::AppPlayer;
use mogrix_apphost::session::Key;
use reborn_platform::sound::{Guest, Quiet};
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

/// How the refusal of music begins.
const MUSIC_OFF: &str = "Music stays paused";

/// One app's sound, from the launch until Reborn has let its guest go.
pub(crate) struct Desk {
    name: String,
    /// What Reborn said, until the app's pass takes it.
    pub(crate) answer: Option<Result<(), String>>,
    /// There while the app runs.
    pub(crate) player: Option<AppPlayer>,
    /// What Reborn's parties hear of it, while it runs.
    voice: Option<Arc<Voice>>,
    /// Its sound has been stopped, until the next key.
    pub(crate) quieted: bool,
    /// The app has been asked to exit.
    closing: bool,
    /// The app is to be told QUIET.
    untold: bool,
    /// When it last sounded, kept for Reborn once the player has gone.
    sounded: Option<Instant>,
    car: Car,
    /// Tells how much later it is in a test.
    #[cfg_attr(not(test), allow(dead_code))]
    stage: Rc<Stage>,
}

pub(crate) type Shared = Rc<RefCell<Desk>>;

impl Desk {
    pub(crate) fn shared(name: String, stage: Rc<Stage>) -> Shared {
        Rc::new(RefCell::new(Desk {
            name,
            answer: None,
            player: None,
            voice: None,
            quieted: false,
            closing: false,
            untold: false,
            sounded: None,
            car: Car::default(),
            stage,
        }))
    }

    /// The app runs. One that was stopped meanwhile stays quiet.
    pub(crate) fn start(&mut self, mut player: AppPlayer, voice: Arc<Voice>) {
        if self.quieted {
            player.quiet(Instant::now());
        }
        self.player = Some(player);
        self.voice = Some(voice);
        self.hush();
    }

    /// The app is over. Dropping what this gives frees the device.
    pub(crate) fn finish(&mut self) -> Option<AppPlayer> {
        self.sounded = self.heard();
        self.voice = None;
        self.player.take()
    }

    fn heard(&self) -> Option<Instant> {
        let now = self.player.as_ref().and_then(AppPlayer::last_sound);
        now.or(self.sounded)
    }

    /// Whether the app can be heard. One that is closing does not count: it is
    /// not to hold off what the owner does next.
    pub(crate) fn sounding(&self, now: Instant) -> bool {
        #[cfg(test)]
        let now = now + self.stage.later.get();
        let player = self.player.as_ref();
        !self.closing && !self.quieted && player.is_some_and(|player| player.sounding(now))
    }

    /// Whether the app plays, for a car. Not the same as `sounding`, which is slow to end.
    pub(crate) fn plays(&self, now: Instant) -> bool {
        #[cfg(test)]
        let now = now + self.stage.later.get();
        !self.closing && !self.quieted && self.car.plays(self.heard(), now)
    }

    /// Before `key`, with the button that the app gets.
    pub(crate) fn pressed(&mut self, key: Key, now: Instant) {
        let played = self.plays(now);
        #[cfg(test)]
        let now = now + self.stage.later.get();
        self.car.pressed(key, played, now);
    }

    /// Stops the sound at once. The app is told in its pass.
    pub(crate) fn quiet(&mut self, now: Instant) {
        if let Some(player) = self.player.as_mut() {
            player.silence(now);
        }
        // Once until the next key, however often the headphones go.
        self.untold |= !self.quieted;
        self.quieted = true;
        self.hush();
    }

    /// Whether the app is to be told QUIET now.
    pub(crate) fn take_untold(&mut self) -> bool {
        std::mem::take(&mut self.untold)
    }

    /// Before the app has a key, or the start of its answer could be lost.
    pub(crate) fn key(&mut self) {
        if let Some(player) = self.player.as_ref() {
            player.key();
        }
        self.quieted = false;
        self.hush();
    }

    pub(crate) fn close(&mut self) {
        self.closing = true;
        self.hush();
    }

    /// To follow every change of `quieted` and `closing`.
    fn hush(&self) {
        if let Some(voice) = self.voice.as_ref() {
            voice.hush(self.closing || self.quieted);
        }
    }
}

/// What `rt.listening.sound` holds of an app.
pub(crate) struct AppGuest(pub(crate) Shared);

impl Guest for AppGuest {
    fn admitted(&mut self, closed: Result<(), String>) {
        self.0.borrow_mut().answer = Some(closed);
    }

    fn refusal(&self) -> String {
        format!("{MUSIC_OFF} while {} is open", self.0.borrow().name)
    }

    fn sounding(&self, now: Instant) -> bool {
        self.0.borrow().sounding(now)
    }

    fn last_sounded(&self) -> Option<Instant> {
        let desk = self.0.borrow();
        #[cfg(test)]
        return desk.heard()?.checked_sub(desk.stage.later.get());
        #[cfg(not(test))]
        desk.heard()
    }

    fn quiet(&mut self, why: Quiet) -> bool {
        let now = Instant::now();
        let mut desk = self.0.borrow_mut();
        let sounded = desk.sounding(now);
        let news = !desk.quieted && !desk.closing;
        desk.quiet(now);
        match why {
            Quiet::SleepTimer => sounded,
            Quiet::Unplugged | Quiet::HeadphonesLost => news,
        }
    }

    /// Lets go of the output, so that what the app writes next goes to the new
    /// one. What waited for the old one is dropped, but not what has only
    /// waited, as for lost headphones: nothing of it was open.
    fn output_changed(&mut self) {
        let mut desk = self.0.borrow_mut();
        let quieted = desk.quieted;
        if let Some(player) = desk.player.as_mut().filter(|player| !player.waiting()) {
            // If it is late, the next start says so.
            let _ = player.release(Instant::now());
            if !quieted {
                player.key();
            }
        }
    }

    fn release(&mut self) -> Result<(), String> {
        let now = Instant::now();
        let mut desk = self.0.borrow_mut();
        let released = desk.player.as_mut().map(|player| player.release(now));
        desk.quiet(now);
        released.unwrap_or(Ok(()))
    }
}
