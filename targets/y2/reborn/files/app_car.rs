//! What a car or headphones are told of an app with sound: whether it plays (mogrix).
//!
//! An app does not say so. What was pressed and what has been heard since tell it. A car takes
//! a short "Paused" for the end, so the gap between two songs is none.
use mogrix_apphost::session::Key;
use std::time::{Duration, Instant};

/// The longest silence between two songs.
const GAP: Duration = Duration::from_secs(5);
/// How long what was under way can still be heard after a press that pauses.
const DRAIN: Duration = Duration::from_secs(2);
/// How long a song may load after a press that is to play it.
const LOAD: Duration = Duration::from_secs(10);

/// What the last button was to do: play or pause, and when.
#[derive(Default)]
pub(crate) struct Car(Option<(bool, Instant)>);

impl Car {
    /// `heard`: when the app was last heard.
    pub(crate) fn plays(&self, heard: Option<Instant>, now: Instant) -> bool {
        let within = |at: Instant, limit| now.saturating_duration_since(at) < limit;
        let heard = heard.filter(|&at| within(at, GAP));
        match self.0 {
            Some((true, at)) if within(at, LOAD) => true,
            Some((false, at)) => heard.is_some_and(|heard| heard >= at + DRAIN),
            _ => heard.is_some(),
        }
    }

    /// The app gets this button, and played until now or not.
    pub(crate) fn pressed(&mut self, key: Key, played: bool, now: Instant) {
        match key {
            Key::PlayPause => self.0 = Some((!played, now)),
            Key::Next | Key::Previous if played => self.0 = Some((true, now)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn it_plays_while_it_is_heard_and_over_the_gap_between_two_songs() {
        let (car, start) = (Car::default(), Instant::now() + 60 * SECOND);
        assert!(!car.plays(None, start));
        assert!(car.plays(Some(start), start));
        assert!(car.plays(Some(start), start + 4 * SECOND));
        assert!(!car.plays(Some(start), start + 5 * SECOND));
    }

    #[test]
    fn a_press_that_pauses_shows_at_once_unless_it_plays_on() {
        let (mut car, start) = (Car::default(), Instant::now() + 60 * SECOND);
        car.pressed(Key::PlayPause, true, start);
        assert!(!car.plays(Some(start), start));
        // The rest of what was under way.
        assert!(!car.plays(Some(start + SECOND), start + SECOND));
        // The key was for something else.
        assert!(car.plays(Some(start + 2 * SECOND), start + 2 * SECOND));
    }

    #[test]
    fn a_song_that_loads_after_a_press_plays() {
        let (mut car, start) = (Car::default(), Instant::now() + 60 * SECOND);
        car.pressed(Key::PlayPause, false, start);
        assert!(car.plays(None, start));
        assert!(car.plays(None, start + 9 * SECOND));
        // Nothing came of it.
        assert!(!car.plays(None, start + 10 * SECOND));
        for key in [Key::Next, Key::Previous] {
            let mut car = Car::default();
            car.pressed(key, true, start);
            assert!(car.plays(Some(start), start + 9 * SECOND), "{key:?}");
            assert!(car.plays(Some(start + 9 * SECOND), start + 12 * SECOND));
        }
    }

    #[test]
    fn a_skip_while_paused_or_another_key_is_no_press_that_plays() {
        let (mut car, start) = (Car::default(), Instant::now() + 60 * SECOND);
        car.pressed(Key::PlayPause, true, start);
        car.pressed(Key::Next, false, start);
        car.pressed(Key::Select, true, start);
        assert!(!car.plays(Some(start), start + SECOND));
        // Unless the app takes it so.
        assert!(car.plays(Some(start + 3 * SECOND), start + 3 * SECOND));
    }
}
