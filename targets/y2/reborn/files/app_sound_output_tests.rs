//! An app's sound when the output changes: where music would pause the app is
//! told QUIET, and where music would go on elsewhere so does the app. Then what
//! paused music gets in the dark. A whole `Runtime`, as in `sound_life_tests`,
//! with sinks that keep how loud they were. No sound card, no Bluetooth, no
//! Wi-Fi.
use super::sound_life_tests::{Reborn, LIMIT, MS, SILENT, TONE, ZEROS};
use crate::app_sound::Outlet;
use crate::outputs::LostPeer;
use crate::playback::Playback;
use crate::volume::decode;
use crate::*;
use reborn_audio::{AudioSink, Parameters, SinkSpec};
use reborn_core::platform::ChargingState;
use reborn_core::{volume_gain, Action, AppsRequest, HpLevel, PcmFormat, SleepChoice};
use reborn_core::{NormalizedInput, PhysicalControl};
use reborn_platform::avrcp::{RemoteAction, View};
use std::rc::Rc;

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
/// The peak of the test app's tone, a little generously.
const PEAK: f64 = 0.1001;
const UNPLUGGED: &str = "Headphones unplugged. Playback paused.";
const LOST: &str = "Bluetooth disconnected. Playback paused.";
const WAITING: &str = "Waiting for Pretend…";
const GAVE_UP: &str = "Bluetooth headphones didn't come back. Press Play to use the player.";

/// One sink the app had.
#[derive(Debug, Clone)]
struct Opened {
    output: AudioOutput,
    speaker: bool,
    /// The loudest sample it was ever given.
    peak: f64,
    closed: bool,
}

type Sinks = Arc<Mutex<Vec<Opened>>>;

struct Pretend {
    sinks: Sinks,
    log: Observer,
    cache: PathBuf,
}

struct PretendSink {
    sinks: Sinks,
    number: usize,
    spec: SinkSpec,
}

impl Outlet for Pretend {
    fn playback(&self, blocks: usize) -> Result<Playback, String> {
        let sinks = Arc::clone(&self.sinks);
        let open = move |spec: &SinkSpec, _: Observer, _: u64| {
            let mut all = sinks.lock().unwrap();
            if all.iter().any(|sink| !sink.closed) {
                return Err("the device is in use".to_owned());
            }
            all.push(Opened {
                output: spec.output.clone(),
                speaker: spec.speaker,
                peak: 0.0,
                closed: false,
            });
            Ok(Box::new(PretendSink {
                sinks: Arc::clone(&sinks),
                number: all.len() - 1,
                spec: spec.clone(),
            }) as Box<dyn AudioSink>)
        };
        Playback::with_queue(blocks, self.log.clone(), self.cache.clone(), Box::new(open))
    }

    fn plan_wired(&self) -> Result<SinkSpec, String> {
        Ok(SinkSpec {
            output: AudioOutput::Wired,
            rate: 44_100,
            format: PcmFormat::S32LE,
            physical_bits: 32,
            valid_bits: 32,
            channels: 2,
            layout: "stereo".into(),
            device: "pretend".into(),
            codec: None,
            transport_object: None,
            transport_device: None,
            transport: None,
            mode: None,
            transport_generation: 0,
            fallback: false,
            fallback_reason: String::new(),
            speaker: false,
        })
    }
}

impl AudioSink for PretendSink {
    fn parameters(&self) -> Parameters {
        Parameters {
            rate: self.spec.rate,
            format: self.spec.format,
            channels: 2,
            ..Parameters::default()
        }
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, String> {
        std::thread::sleep(MS);
        let format = self.spec.format;
        let taken = pcm.len().min(128 * format.bytes_per_frame());
        let full = match format {
            PcmFormat::S16LE => 32_768.0,
            PcmFormat::S24LE => 8_388_608.0,
            PcmFormat::S32LE => 2_147_483_648.0,
        };
        let samples = pcm[..taken].chunks_exact(format.bytes_per_frame() / 2);
        let loudest = samples
            .map(|bytes| (decode(bytes, format) / full).abs())
            .fold(0.0, f64::max);
        let sink = &mut self.sinks.lock().unwrap()[self.number];
        sink.peak = sink.peak.max(loudest);
        Ok(taken / format.bytes_per_frame())
    }

    fn discard(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn delay(&self) -> u64 {
        0
    }
}

impl Drop for PretendSink {
    fn drop(&mut self) {
        self.sinks.lock().unwrap()[self.number].closed = true;
    }
}

/// The owner's sleep timer runs out now.
fn sleep_timer_ends(rt: &mut Runtime) {
    rt.set_sleep_timer(SleepChoice::Minutes(15));
    rt.model.sleep_timer.as_mut().unwrap().until = Some(Instant::now());
    rt.sleep_timer_tick();
}

/// Reborn and the sinks its apps had.
struct Rig {
    reborn: Reborn,
    sinks: Sinks,
}

/// Where the sound is to come out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Bluetooth,
    Headphones,
    Speaker,
}

impl Rig {
    fn new(reborn: Reborn, at: At) -> Rig {
        let sinks = Sinks::default();
        let mut rig = Rig { reborn, sinks };
        let rt = &mut rig.reborn.rt;
        rt.apps.outlet = Some(Rc::new(Pretend {
            sinks: Arc::clone(&rig.sinks),
            log: rt.log.clone(),
            cache: rt.root.join("cache"),
        }));
        rt.model.settings.speaker = true;
        rt.listening.headphones = Some(at == At::Headphones);
        if at != At::Bluetooth {
            rt.model.output = AudioOutput::Wired;
        }
        rig
    }

    /// With an app that is heard there, and has a picture.
    fn heard(at: At) -> Rig {
        let mut rig = Rig::new(Reborn::new(), at);
        rig.reborn.started(true, TONE);
        rig.until_heard(1, at);
        rig.reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
        rig
    }

    fn sinks(&self) -> Vec<Opened> {
        self.sinks.lock().unwrap().clone()
    }

    /// Whether the app has an output now.
    fn open(&self) -> bool {
        self.sinks().iter().any(|sink| !sink.closed)
    }

    /// Until the app is heard on sink number `count`, which is this one. All
    /// the others are closed.
    fn until_heard(&mut self, count: usize, at: At) {
        let sinks = Arc::clone(&self.sinks);
        self.reborn
            .until(&format!("sound number {count}, at {at:?}"), |_| {
                let sinks = sinks.lock().unwrap();
                sinks.len() >= count && sinks.last().is_some_and(|sink| sink.peak > 0.0)
            });
        let sinks = self.sinks();
        assert_eq!(sinks.len(), count, "{sinks:?}");
        let last = sinks.last().unwrap();
        let bluetooth = matches!(last.output, AudioOutput::Bluetooth(_));
        assert_eq!(bluetooth, at == At::Bluetooth, "{sinks:?}");
        assert_eq!(last.speaker, at == At::Speaker, "{sinks:?}");
        assert!(sinks[..count - 1].iter().all(|sink| sink.closed));
    }

    /// It has no output now, and none comes by itself.
    fn assert_silent(&mut self, what: &str) {
        assert!(!self.open(), "{what}: sound goes on in the old output");
        let count = self.sinks().len();
        self.reborn.a_while();
        assert_eq!(self.sinks().len(), count, "{what}: it plays by itself");
    }

    fn quiets(&self) -> usize {
        let file = self.reborn.rt.root.join("apps/state/clock/messages");
        let messages = fs::read_to_string(file).unwrap_or_default();
        messages.lines().filter(|line| *line == "QUIET").count()
    }

    fn until_quiets(&mut self, count: usize) {
        let end = Instant::now() + LIMIT;
        while self.quiets() < count {
            assert!(Instant::now() < end, "no QUIET");
            self.reborn.pass();
            std::thread::sleep(MS);
        }
        assert_eq!(self.quiets(), count);
    }

    /// As the main loop does it.
    fn jack(&mut self, plugged: bool) {
        let rt = &mut self.reborn.rt;
        rt.with_model_action(|rt| rt.jack_changed(plugged)).unwrap();
    }

    fn switch(&mut self, output: AudioOutput) {
        let rt = &mut self.reborn.rt;
        assert_eq!(rt.with_model_action(|rt| rt.switch(output)), Ok(()));
    }

    /// The headphones drop out, and the main loop sees it. What to bring them
    /// back with.
    fn lose_peer(&mut self) -> bluetooth::Status {
        let rt = &mut self.reborn.rt;
        let before = rt.bt_state.clone();
        rt.bt_state.devices[0].connected = false;
        rt.bt_state.pcms.clear();
        rt.bluetooth_peer_lost("paused");
        before
    }

    /// Play/Pause of the headphones. The test app plays on whatever it is told.
    fn play_key(&mut self) {
        assert!(self.reborn.rt.app_remote(RemoteAction::Toggle));
    }

    /// The sleep timer has stopped it.
    fn quiet_app(&mut self) {
        sleep_timer_ends(&mut self.reborn.rt);
        let sinks = Arc::clone(&self.sinks);
        self.reborn.until("a free device", |_| {
            sinks.lock().unwrap().iter().all(|sink| sink.closed)
        });
    }

    fn notice(&self) -> &str {
        &self.reborn.rt.ui.notice
    }

    /// Everything the app was given at the jack and the speaker was within the
    /// limit, from the first sample on.
    fn assert_limit(&self) {
        let settings = &self.reborn.rt.model.settings;
        let limit = PEAK * volume_gain(settings.wired_volume_limit());
        for sink in self.sinks() {
            let wired = sink.output == AudioOutput::Wired;
            assert!(!wired || sink.peak <= limit, "over {limit}: {sink:?}");
        }
    }
}

fn peer(rt: &Runtime) -> AudioOutput {
    AudioOutput::Bluetooth(rt.bt_state.devices[0].address.clone())
}

#[test]
fn unplugging_sends_quiet_and_says_so() {
    // Also with the speaker off, when music would play on for nobody.
    for speaker in [true, false] {
        let mut rig = Rig::heard(At::Headphones);
        let settings = &mut rig.reborn.rt.model.settings;
        settings.speaker = speaker;
        settings.volume = 100;
        settings.loud_ok = false;
        rig.jack(false);
        rig.assert_silent("unplugged");
        assert_eq!(rig.notice(), UNPLUGGED);
        rig.until_quiets(1);
        assert_eq!(rig.reborn.rt.model.playback, PlaybackState::Stopped);
        // Headphones that come back start nothing either.
        rig.jack(true);
        rig.assert_silent("plugged in again");
        rig.jack(false);
        rig.assert_silent("unplugged again");
        assert_eq!(rig.quiets(), 1, "told twice");

        // The owner's press does, also out loud.
        rig.play_key();
        let at = if speaker { At::Speaker } else { At::Headphones };
        rig.until_heard(2, at);
        rig.assert_limit();
    }

    // An app between two songs would begin the next one out loud.
    let mut rig = Rig::new(Reborn::new(), At::Headphones);
    rig.reborn.started(true, SILENT);
    rig.reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    rig.jack(false);
    rig.until_quiets(1);

    // Music that made way stays paused, as it would have been by this. Also if
    // the app was quiet already, as after its sound failed.
    for (speaker, quieted) in [(true, false), (false, false), (false, true)] {
        let mut rig = Rig::new(Reborn::playing(), At::Headphones);
        rig.reborn.rt.model.settings.speaker = speaker;
        rig.reborn.started(true, ZEROS);
        rig.reborn.a_while();
        rig.reborn.rt.apps.set_quieted(quieted);
        rig.jack(false);
        rig.reborn.die();
        rig.reborn.until_over();
        rig.reborn.a_while();
        rig.reborn.assert_paused("after unplugging");
    }

    // One without sound hears nothing of it, and the music pauses as ever.
    let mut rig = Rig::new(Reborn::new(), At::Headphones);
    rig.reborn.rt.model.playback = PlaybackState::Playing;
    rig.reborn.started(false, SILENT);
    rig.jack(false);
    assert_eq!(rig.notice(), UNPLUGGED);
    rig.reborn.assert_paused("unplugged");
    rig.reborn.a_while();
    assert_eq!(rig.quiets(), 0);
}

#[test]
fn a_lost_bluetooth_peer_sends_quiet() {
    // To the speaker, and to headphones that are in the jack all along.
    for plugged in [false, true] {
        let mut rig = Rig::heard(At::Bluetooth);
        rig.reborn.rt.listening.headphones = Some(plugged);
        rig.reborn.rt.model.settings.volume = 100;
        let back = rig.lose_peer();
        rig.assert_silent("lost");
        assert_eq!(rig.notice(), LOST);
        rig.until_quiets(1);

        rig.play_key();
        if plugged {
            rig.until_heard(2, At::Headphones);
            rig.assert_limit();
            continue;
        }
        // As music, it waits for them a while.
        rig.assert_silent("waiting");
        assert_eq!(rig.notice(), WAITING);
        rig.reborn.rt.bt_state = back;
        let output = peer(&rig.reborn.rt);
        rig.switch(output);
        rig.until_heard(2, At::Bluetooth);

        // This time they do not come back.
        rig.lose_peer();
        rig.until_quiets(2);
        rig.play_key();
        rig.reborn.a_while();
        let lost = rig.reborn.rt.listening.lost_peer.as_mut().unwrap();
        let long_ago = Instant::now() - LOST_PEER_PLAY_WAIT;
        assert!(lost.play.replace(long_ago).is_some(), "it does not wait");
        lost.radio = Some(long_ago);
        rig.reborn.rt.lost_peer_tick();
        rig.assert_silent("given up");
        assert_eq!(rig.notice(), GAVE_UP);
        rig.until_quiets(3);
        rig.play_key();
        rig.until_heard(3, At::Speaker);
        rig.assert_limit();
    }

    // The owner has switched Bluetooth off: there is nothing to wait for.
    let mut rig = Rig::heard(At::Bluetooth);
    rig.reborn.rt.bluetooth_off_by_user = true;
    rig.lose_peer();
    rig.assert_silent("switched off");
    rig.play_key();
    rig.until_heard(2, At::Speaker);

    // Nobody saw them go: it shows when the app begins.
    let mut rig = Rig::new(Reborn::new(), At::Bluetooth);
    rig.reborn.rt.bt_state.devices[0].connected = false;
    rig.reborn.started(true, TONE);
    rig.until_quiets(1);
    assert_eq!(rig.reborn.rt.model.output, AudioOutput::Wired);
    assert_eq!(rig.notice(), LOST);
    rig.assert_silent("gone unseen");

    // The app ends while it waits. Their return is not for the music.
    let mut rig = Rig::new(Reborn::playing(), At::Bluetooth);
    rig.reborn.started(true, ZEROS);
    rig.reborn.a_while();
    let back = rig.lose_peer();
    rig.play_key();
    rig.assert_silent("waiting");
    assert_eq!(rig.notice(), WAITING);
    rig.reborn.die();
    rig.reborn.until_over();
    rig.reborn.rt.bt_state = back;
    let output = peer(&rig.reborn.rt);
    rig.switch(output);
    rig.reborn.a_while();
    rig.reborn.assert_paused("after their return");
}

#[test]
fn new_headphones_take_over() {
    let mut rig = Rig::heard(At::Speaker);
    let settings = &mut rig.reborn.rt.model.settings;
    settings.volume = 100;
    settings.loud_ok = false;
    // Into the jack.
    rig.jack(true);
    rig.until_heard(2, At::Headphones);
    // Bluetooth ones, by themselves or chosen.
    let output = peer(&rig.reborn.rt);
    rig.switch(output.clone());
    rig.until_heard(3, At::Bluetooth);
    // The jack is not in use then.
    rig.jack(false);
    rig.jack(true);
    rig.reborn.a_while();
    assert_eq!(rig.sinks().len(), 3);
    // The same ones with another stream, as after a change of codec.
    rig.reborn.rt.bt_state.pcms[0].transport_generation += 1;
    rig.until_heard(4, At::Bluetooth);
    // Only the owner can choose the jack: that moves it, even out loud.
    rig.switch(AudioOutput::Wired);
    rig.until_heard(5, At::Headphones);
    rig.switch(output.clone());
    rig.until_heard(6, At::Bluetooth);
    rig.jack(false);
    rig.switch(AudioOutput::Wired);
    rig.until_heard(7, At::Speaker);
    rig.assert_limit();
    assert_eq!(rig.quiets(), 0);

    // An app that was told to be quiet stays so.
    rig.quiet_app();
    rig.jack(true);
    rig.assert_silent("plugged in while quiet");
    rig.switch(output);
    rig.assert_silent("connected while quiet");
}

#[test]
fn another_volume_level_opens_again() {
    let level = |rig: &mut Rig, level: HpLevel| {
        rig.reborn.rt.effect(Effect::SetHpLevel(level)).unwrap();
    };
    for at in [At::Headphones, At::Speaker] {
        let mut rig = Rig::heard(at);
        // The one it has already.
        level(&mut rig, HpLevel::Low);
        rig.reborn.a_while();
        assert_eq!(rig.sinks().len(), 1);

        // The old one is closed before anything else is done with the volume.
        level(&mut rig, HpLevel::High);
        rig.reborn.pass();
        assert!(rig.sinks()[0].closed, "sound goes on in the old output");
        rig.until_heard(2, at);
        rig.reborn.a_while();
        let high = rig.reborn.rt.model.settings.volume;
        // Lower, the number rises. That is not for the output that is open.
        level(&mut rig, HpLevel::Low);
        let low = rig.reborn.rt.model.settings.volume;
        assert!(low > high, "nothing to test: {low} and {high}");
        rig.until_heard(3, at);
        let loudest = rig.sinks()[1].peak;
        assert!(loudest <= PEAK * volume_gain(high), "{loudest} at {high}");
        rig.assert_limit();
        assert_eq!(rig.quiets(), 0);

        rig.quiet_app();
        level(&mut rig, HpLevel::Medium);
        rig.assert_silent("another level while quiet");
    }

    // It is the jack's own.
    let mut rig = Rig::heard(At::Bluetooth);
    level(&mut rig, HpLevel::High);
    rig.reborn.a_while();
    assert_eq!(rig.sinks().len(), 1);
    assert!(rig.open());
}

/// Does this as on a player that has been dark and untouched for so long.
fn in_the_dark(reborn: &mut Reborn, tick: fn(&mut Runtime)) {
    reborn.rt.headless = false;
    tick(&mut reborn.rt);
    reborn.rt.headless = true;
}

fn darken(reborn: &mut Reborn) {
    let rt = &mut reborn.rt;
    let long_ago = Instant::now() - 10 * MINUTE;
    rt.model.screen_off = true;
    rt.dark_since = Some(long_ago);
    rt.last_activity = long_ago;
    rt.sleep_attempt = None;
}

#[test]
fn a_press_of_the_headphones_for_an_app_is_logged_and_not_reborns() {
    let mut rig = Rig::heard(At::Bluetooth);
    let file = rig.reborn.rt.root.join("apps/state/clock/messages");
    let told = |_: &Reborn| {
        let messages = fs::read_to_string(&file).unwrap_or_default();
        messages.lines().any(|line| line == "KEY 3 1")
    };
    assert!(!told(&rig.reborn));
    let rt = &mut rig.reborn.rt;
    assert_eq!(rt.remote_button(RemoteAction::Toggle), Ok(()));
    let events = rt.log.events(1000, Some("bluetooth"), None, None);
    let presses = events.iter().filter(|e| e.event == "remote_press");
    let buttons: Vec<_> = presses.map(|e| e.fields["button"].clone()).collect();
    assert_eq!(buttons, ["Toggle"]);
    rig.reborn.until("Play/Pause in the app", told);
}

#[test]
fn that_wifi_went_off_is_said_after_the_app() {
    let mut rig = Rig::heard(At::Bluetooth);
    let rt = &mut rig.reborn.rt;
    rt.ui.notice.clear();
    rt.wifi_alone_untold = true;
    // The app's picture covers what Reborn says.
    rt.wifi_alone_tick(Instant::now());
    assert_eq!(rt.ui.notice, "");
    assert!(rt.wifi_alone_untold);
    rt.apps.close(Instant::now());
    rig.reborn.until("no app", |r| !r.rt.apps.app_open());
    let rt = &mut rig.reborn.rt;
    rt.wifi_alone_tick(Instant::now());
    assert_eq!(rt.ui.notice, "Wi-Fi off: no network found");
    assert!(!rt.wifi_alone_untold);
}

#[test]
fn a_media_key_brings_wifi_back() {
    type Key = fn(&mut Runtime);
    let ways: [(&str, Key); 3] = [
        ("the button", |rt| {
            let press = NormalizedInput::Press(PhysicalControl::PlayPause);
            assert_eq!(rt.app_input(press), Some(vec![Action::ScreenWake]));
        }),
        ("the headphones", |rt| {
            assert!(rt.app_remote(RemoteAction::Next));
        }),
        ("control", |rt| assert!(rt.app_action(Action::PlayPause))),
    ];
    // Wi-Fi was on, and went off in the dark.
    let dark = |sound: bool| {
        let mut rig = if sound {
            Rig::heard(At::Bluetooth)
        } else {
            let mut rig = Rig::new(Reborn::new(), At::Bluetooth);
            rig.reborn.started(false, SILENT);
            rig.reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
            rig
        };
        // It has been silent for long.
        rig.reborn.rt.apps.set_later(2 * MINUTE);
        rig.reborn.rt.model.platform.battery.charging = ChargingState::OnBattery;
        darken(&mut rig.reborn);
        rig.reborn.rt.wifi_idle_off = true;
        rig.reborn.a_while();
        assert!(rig.reborn.rt.wifi_idle_off, "it came back by itself");
        rig
    };
    // There is no Wi-Fi here to switch: that it was tried is what shows.
    let tried = |rt: &Runtime| rt.wifi_idle_off || rt.wifi_idle_failed;
    for (what, key) in ways {
        let mut rig = dark(true);
        key(&mut rig.reborn.rt);
        rig.reborn.pass();
        let rt = &mut rig.reborn.rt;
        assert!(!rt.wifi_idle_off, "{what}: Wi-Fi stays off");
        assert!(rt.model.screen_off, "{what}: the screen lights");
        assert!(rt.dark_since.is_some(), "{what}: the screen lights");
        // The app needs a while to be heard: it does not go off meanwhile.
        rt.wifi_state.enabled = true;
        in_the_dark(&mut rig.reborn, Runtime::wifi_idle_tick);
        assert!(!tried(&rig.reborn.rt), "{what}: it goes off at once");
        // If nothing comes of it, it does after the same time as before.
        let since = rig.reborn.rt.dark_since.as_mut().unwrap();
        *since -= 6 * MINUTE;
        in_the_dark(&mut rig.reborn, Runtime::wifi_idle_tick);
        assert!(tried(&rig.reborn.rt), "{what}: it stays on for ever");
    }

    // The volume is no reason, nor is a key that is not for an app's sound.
    let mut rig = dark(true);
    let press = NormalizedInput::Press(PhysicalControl::VolumeUp);
    assert_eq!(rig.reborn.rt.app_input(press), None);
    rig.reborn.a_while();
    assert!(rig.reborn.rt.wifi_idle_off, "for the volume");
    let mut rig = dark(false);
    let since = rig.reborn.rt.dark_since;
    let press = NormalizedInput::Press(PhysicalControl::PlayPause);
    rig.reborn.rt.app_input(press).unwrap();
    rig.reborn.a_while();
    assert!(rig.reborn.rt.wifi_idle_off, "without sound");
    assert_eq!(rig.reborn.rt.dark_since, since);

    // The owner has it off: it is left alone.
    let mut rig = dark(true);
    rig.reborn.rt.wifi_idle_off = false;
    rig.reborn.rt.wifi_state.enabled = false;
    rig.play_key();
    rig.reborn.a_while();
    let log = rig.reborn.rt.log.events(100, Some("wifi"), None, None);
    assert!(log.is_empty(), "Wi-Fi was switched");
}

#[test]
fn an_app_paused_on_headphones_stays_awake_as_music_does() {
    let asks = |rig: &mut Rig, later: Duration| {
        rig.reborn.rt.apps.set_later(later);
        darken(&mut rig.reborn);
        in_the_dark(&mut rig.reborn, Runtime::automatic_sleep_tick);
        rig.reborn.rt.sleep_requested_at.take().is_some()
    };
    // Its last sound is at most a little older than this test.
    let mut rig = Rig::heard(At::Bluetooth);
    assert!(!asks(&mut rig, 31 * SECOND), "asleep in silence");
    assert!(!asks(&mut rig, 14 * MINUTE), "asleep in silence");
    assert!(asks(&mut rig, 15 * MINUTE + SECOND), "awake for ever");

    // Also one that the sleep timer has stopped, as it is with music.
    let mut rig = Rig::heard(At::Bluetooth);
    sleep_timer_ends(&mut rig.reborn.rt);
    assert!(!asks(&mut rig, 14 * MINUTE), "asleep after the timer");
    assert!(asks(&mut rig, 15 * MINUTE + SECOND), "awake after it");

    // Music that was paused for it long ago has had its own hold.
    let mut rig = Rig::new(Reborn::playing(), At::Bluetooth);
    rig.reborn.started(true, TONE);
    rig.until_heard(1, At::Bluetooth);
    let paused = Instant::now() - 60 * MINUTE;
    rig.reborn.rt.listening.paused_at = Some(paused);
    rig.reborn.rt.listening.headset_paused = Some(paused);
    assert!(!asks(&mut rig, 31 * SECOND), "the music's hold counts");
    // Reborn keeps the latest hold, and `set_later` has just gone back in time.
    rig.reborn.rt.listening.headset_paused = Some(paused);
    assert!(asks(&mut rig, 15 * MINUTE + SECOND));

    // Nobody can press Play on headphones that are not there.
    let mut rig = Rig::heard(At::Bluetooth);
    rig.reborn.rt.bt_state.devices[0].connected = false;
    assert!(asks(&mut rig, 31 * SECOND), "not connected");
    let mut rig = Rig::heard(At::Headphones);
    assert!(asks(&mut rig, 31 * SECOND), "at the jack");

    // One that never made a sound, and one that has none.
    for (sound, body) in [(true, ZEROS), (false, SILENT)] {
        let mut rig = Rig::new(Reborn::new(), At::Bluetooth);
        rig.reborn.started(sound, body);
        rig.reborn.a_while();
        assert!(asks(&mut rig, Duration::ZERO), "never a sound: {sound}");
    }
    // After the app its hold is over.
    let mut rig = Rig::heard(At::Bluetooth);
    let close = Effect::MogrixApps(AppsRequest::Close);
    rig.reborn.rt.effect(close).unwrap();
    rig.reborn.until_over();
    assert!(asks(&mut rig, 31 * SECOND), "after the app");
}

/// Without an app, Reborn's own waiting is as ever.
#[test]
fn music_still_waits_for_lost_headphones() {
    let mut reborn = Reborn::playing();
    reborn.rt.listening.headphones = Some(false);
    let output = peer(&reborn.rt);
    let back = reborn.rt.bt_state.clone();
    reborn.rt.bt_state.devices[0].connected = false;
    reborn.rt.bluetooth_peer_lost("paused");
    reborn.assert_paused("lost");
    reborn.rt.effect(Effect::TogglePlayback).unwrap();
    assert_eq!(reborn.rt.ui.notice, WAITING);
    let waits = |lost: &LostPeer| lost.play.is_some();
    assert!(reborn.rt.listening.lost_peer.as_ref().is_some_and(waits));
    reborn.a_while();
    assert!(reborn.rt.listening.lost_peer.as_ref().is_some_and(waits));
    reborn.rt.bt_state = back;
    let switched = reborn.rt.with_model_action(|rt| rt.switch(output));
    assert_eq!(switched, Ok(()));
    reborn.until_music();
}

/// Waits for `go`, then writes a short loud start and goes on softly.
const LATE: &str = "\"$APP\" good & while [ ! -e \"$HOME/go\" ]; do sleep 0.02; done
{ head -c 4096 /dev/zero | tr '\\0' '@'; tr '\\0' '\\001' </dev/zero; } >&5";

#[test]
fn what_waited_for_lost_headphones_is_heard_from_its_start() {
    let mut rig = Rig::new(Reborn::new(), At::Bluetooth);
    rig.reborn.started(true, LATE);
    rig.reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    let back = rig.lose_peer();
    rig.until_quiets(1);
    rig.play_key();
    let go = rig.reborn.rt.root.join("apps/state/clock/go");
    fs::write(go, "").unwrap();
    rig.reborn.until("the wait", |r| r.rt.ui.notice == WAITING);
    rig.reborn.a_while();
    rig.assert_silent("waiting");

    rig.reborn.rt.bt_state = back;
    let output = peer(&rig.reborn.rt);
    rig.switch(output);
    rig.until_heard(1, At::Bluetooth);
    rig.reborn.a_while();
    // The start is at half of full scale, what follows 64 times softer.
    let start = 0.25 * volume_gain(rig.reborn.rt.sink_volume());
    let peak = rig.sinks()[0].peak;
    assert!(peak > start, "the start is missing: {peak} of {start}");
}

#[test]
fn a_wait_that_the_owner_ends_begins_nothing_out_loud() {
    let mut rig = Rig::heard(At::Bluetooth);
    rig.lose_peer();
    rig.until_quiets(1);
    rig.play_key();
    rig.reborn.until("the wait", |r| r.rt.ui.notice == WAITING);
    rig.assert_silent("waiting");
    // Bluetooth is switched off. There is no platform here to do it, which is
    // found out after the wait is over.
    let _ = rig.reborn.rt.effect(Effect::BluetoothPower);
    assert!(rig.reborn.rt.listening.lost_peer.is_none(), "still waiting");
    rig.until_quiets(2);
    rig.assert_silent("switched off");
}

#[test]
fn quiet_reaches_the_app_before_a_sleep() {
    let mut rig = Rig::heard(At::Bluetooth);
    rig.reborn
        .rt
        .apps
        .set_later(super::sound_awake_tests::SILENCE);
    assert_eq!(rig.quiets(), 0);
    rig.reborn.rt.prepare_sleep().unwrap();
    // No pass follows: the player may be asleep before one would.
    let end = Instant::now() + LIMIT;
    while rig.quiets() == 0 {
        assert!(Instant::now() < end, "the app was not told");
        std::thread::sleep(MS);
    }
}

#[test]
fn quiet_comes_before_the_next_key() {
    let mut rig = Rig::heard(At::Bluetooth);
    sleep_timer_ends(&mut rig.reborn.rt);
    // Before a pass of the app's has told it.
    rig.play_key();
    rig.reborn.until("the key", |r| r.told("KEY 3 0"));
    rig.reborn.a_while();
    let file = rig.reborn.rt.root.join("apps/state/clock/messages");
    let messages = fs::read_to_string(file).unwrap();
    let told: Vec<&str> = messages
        .lines()
        .filter(|line| *line == "QUIET" || line.starts_with("KEY 3"))
        .collect();
    assert_eq!(told, ["QUIET", "KEY 3 1", "KEY 3 0"]);
}

#[test]
fn a_plug_ends_the_wait_for_lost_headphones() {
    for speaker in [true, false] {
        let mut rig = Rig::heard(At::Bluetooth);
        rig.reborn.rt.model.settings.speaker = speaker;
        rig.reborn.rt.listening.headphones = Some(false);
        let back = rig.lose_peer();
        rig.until_quiets(1);
        rig.play_key();
        rig.reborn.until("the wait", |r| r.rt.ui.notice == WAITING);
        rig.assert_silent("waiting");
        // The key that waited begins in them.
        rig.jack(true);
        rig.until_heard(2, At::Headphones);
        // Long after, the old wait does not end what plays there.
        let long_ago = Instant::now() - 2 * LOST_PEER_PLAY_WAIT;
        if let Some(lost) = rig.reborn.rt.listening.lost_peer.as_mut() {
            lost.play = lost.play.map(|_| long_ago);
            lost.radio = Some(long_ago);
        }
        rig.reborn.rt.lost_peer_tick();
        rig.reborn.a_while();
        assert_eq!(rig.quiets(), 1, "silenced in plugged headphones");
        assert_ne!(rig.notice(), GAVE_UP);
        drop(back);
    }
}

#[test]
fn bluetooth_off_by_control_ends_the_wait() {
    let mut rig = Rig::heard(At::Bluetooth);
    rig.reborn.rt.listening.headphones = Some(false);
    rig.lose_peer();
    rig.until_quiets(1);
    rig.play_key();
    rig.reborn.until("the wait", |r| r.rt.ui.notice == WAITING);
    // As the main loop does for it.
    rig.reborn.rt.bluetooth_off_by_user = true;
    rig.reborn.rt.end_lost_wait();
    rig.until_quiets(2);
    rig.assert_silent("switched off");
    assert_eq!(rig.sinks().len(), 1, "it began out loud");
}

/// The timer's tone, in an output of its own.
#[derive(Default)]
struct Tone {
    /// How many sinks the app had had when each tone began, and whether one was open.
    began: Vec<(usize, bool)>,
    /// How many when it was closed.
    ended: Vec<usize>,
}

struct ToneSink {
    tone: Arc<Mutex<Tone>>,
    sinks: Sinks,
}

impl AudioSink for ToneSink {
    fn parameters(&self) -> Parameters {
        Parameters {
            rate: 44_100,
            format: PcmFormat::S16LE,
            channels: 2,
            ..Parameters::default()
        }
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, String> {
        std::thread::sleep(MS);
        Ok(pcm.len() / 4)
    }

    /// Slow to close, as Bluetooth can be.
    fn discard(&mut self) -> Result<(), String> {
        std::thread::sleep(300 * MS);
        Ok(())
    }

    fn delay(&self) -> u64 {
        0
    }
}

impl Drop for ToneSink {
    fn drop(&mut self) {
        let count = self.sinks.lock().unwrap().len();
        self.tone.lock().unwrap().ended.push(count);
    }
}

/// What rings over an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bell {
    Timer,
    Alarm,
    /// One that is to play a song.
    SongAlarm,
}

const BELLS: [Bell; 2] = [Bell::Timer, Bell::Alarm];
/// 29 December 2026, 20:00 UTC.
const EVENING: i64 = 1_798_574_400;

impl Rig {
    /// The owner's timer ends now, and its tone has begun.
    fn timer_ends(&mut self) -> Arc<Mutex<Tone>> {
        self.rings(Bell::Timer)
    }

    /// It rings now, and its tone has begun.
    fn rings(&mut self, bell: Bell) -> Arc<Mutex<Tone>> {
        let tone = Arc::new(Mutex::new(Tone::default()));
        let (seen, sinks) = (Arc::clone(&tone), Arc::clone(&self.sinks));
        let rt = &mut self.reborn.rt;
        rt.listening.tone_open = Arc::new(move |_, _| {
            let all = sinks.lock().unwrap();
            let open = all.iter().any(|sink| !sink.closed);
            seen.lock().unwrap().began.push((all.len(), open));
            Ok(Box::new(ToneSink {
                tone: Arc::clone(&seen),
                sinks: Arc::clone(&sinks),
            }) as Box<dyn AudioSink>)
        });
        if bell == Bell::Timer {
            rt.ui.clocks.timer = Some(reborn_core::stopwatch::Timer::new(5, 0));
            rt.clocks_at(300_000);
        } else {
            rt.listening.alarm.set_chip = Arc::new(|_| Ok(()));
            rt.model.settings.time_zone = "UTC".into();
            rt.model.alarms.clock_set = true;
            let mut alarm = reborn_core::alarms::Alarm::new(20, 1);
            if bell == Bell::SongAlarm {
                let song = &rt.model.library.tracks[1];
                alarm.sound = reborn_core::alarms::Sound::Song {
                    path: song.path.to_string_lossy().into_owned(),
                    title: song.title.clone(),
                };
            }
            rt.model.alarms.put(None, alarm, EVENING);
            for now in [EVENING, EVENING + 60] {
                rt.ui.clock_fixed = Some(now);
                rt.alarms_tick();
            }
            assert!(rt.ui.alarm_rings());
        }
        assert!(rt.ui.timer_rings());
        self.ringing_until("the tone", |_| !tone.lock().unwrap().began.is_empty());
        assert_eq!(tone.lock().unwrap().began.len(), 1);
        tone
    }

    fn ringing_until(&mut self, what: &str, done: impl Fn(&Rig) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.reborn.rt.alarms_tick();
            self.reborn.rt.ring_tick();
            self.reborn.pass();
            std::thread::sleep(MS);
        }
    }

    fn until_no_ring(&mut self) {
        self.ringing_until("the end of the tone", |rig| !rig.reborn.rt.ringing());
    }

    /// A button, as the main loop handles it. `None`: the app and we get nothing of it.
    fn button(&mut self, input: NormalizedInput) -> Option<Vec<Action>> {
        let rt = &mut self.reborn.rt;
        if rt.locked_out(input) {
            return None;
        }
        rt.app_input(input)
    }

    fn keys(&self) -> Vec<String> {
        let file = self.reborn.rt.root.join("apps/state/clock/messages");
        let messages = fs::read_to_string(file).unwrap_or_default();
        let keys = messages.lines().filter(|line| line.starts_with("KEY"));
        keys.map(str::to_owned).collect()
    }
}

#[test]
fn the_timer_ends_over_an_app_that_plays() {
    for at in [At::Bluetooth, At::Headphones, At::Speaker] {
        let mut rig = Rig::heard(at);
        let tone = rig.timer_ends();
        assert_eq!(tone.lock().unwrap().began, [(1, false)], "{at:?}: both");
        rig.until_quiets(1);
        rig.assert_silent("under the tone");
        assert_eq!(rig.reborn.rt.model.screen, Screen::AppRunning);

        // Closed, it stays silent until the owner's next key.
        assert_eq!(
            rig.button(NormalizedInput::Press(PhysicalControl::Select)),
            None
        );
        assert_eq!(
            rig.button(NormalizedInput::Release(PhysicalControl::Select)),
            None
        );
        rig.until_no_ring();
        rig.assert_silent("after the tone");
        assert_eq!((rig.quiets(), rig.keys()), (1, vec![]));
        rig.play_key();
        rig.until_heard(2, at);
    }
}

#[test]
fn an_alarm_rings_over_an_app_that_plays() {
    // No song plays while an app has the sound: then it is the tone.
    for (at, bell, dark) in [
        (At::Bluetooth, Bell::Alarm, false),
        (At::Headphones, Bell::Alarm, true),
        (At::Speaker, Bell::Alarm, false),
        (At::Bluetooth, Bell::SongAlarm, true),
    ] {
        let mut rig = Rig::heard(at);
        rig.reborn.rt.model.screen_off = dark;
        let tone = rig.rings(bell);
        assert_eq!(tone.lock().unwrap().began, [(1, false)], "{at:?}: both");
        assert!(!rig.reborn.rt.model.screen_off, "{at:?}: it stays dark");
        assert_eq!(rig.notice(), "", "{bell:?}");
        rig.until_quiets(1);
        rig.assert_silent("under the alarm");
        assert_eq!(rig.reborn.rt.model.screen, Screen::AppRunning);

        // Held, Select stops it, and none of that is the app's.
        for input in [
            NormalizedInput::Press,
            NormalizedInput::LongPress,
            NormalizedInput::Release,
        ] {
            assert_eq!(rig.button(input(PhysicalControl::Select)), None);
        }
        assert!(!rig.reborn.rt.ui.alarm_rings());
        rig.until_no_ring();
        rig.assert_silent("after the alarm");
        assert_eq!((rig.quiets(), rig.keys()), (1, vec![]));
        rig.play_key();
        rig.until_heard(2, at);
    }
}

/// Else the app's picture stays and looks frozen.
#[test]
fn a_press_that_the_lock_refuses_says_so_over_an_app_that_plays() {
    let mut rig = Rig::heard(At::Speaker);
    rig.reborn.rt.ui.locked = true;
    for input in [
        NormalizedInput::Press(PhysicalControl::Select),
        NormalizedInput::WheelClockwise(1),
        NormalizedInput::Press(PhysicalControl::PlayPause),
    ] {
        rig.reborn.rt.ui.lock_page = None;
        rig.reborn.pass();
        let over =
            |rig: &Rig| crate::app_manager::dialog_open(&rig.reborn.rt.ui, &rig.reborn.rt.model);
        assert!(!over(&rig), "{input:?}");
        assert_eq!(rig.button(input), None, "{input:?}");
        assert!(
            rig.reborn.rt.ui.lock_page_shows() && over(&rig),
            "{input:?}"
        );
        rig.reborn.pass();
        assert_eq!(rig.reborn.rt.model.screen, Screen::AppRunning);
    }
    assert_eq!((rig.quiets(), rig.keys()), (0, vec![]));
}

#[test]
fn no_way_leads_a_key_to_the_app_while_it_rings() {
    type Way = fn(&mut Rig);
    const WHEEL: &str = "the wheel";
    let ways: [(&str, bool, Way); 6] = [
        ("Play/Pause", false, |rig| {
            let press = NormalizedInput::Press(PhysicalControl::PlayPause);
            assert_eq!(rig.button(press), None);
        }),
        // A turn in half sleep answers no alarm.
        (WHEEL, false, |rig| {
            assert_eq!(rig.button(NormalizedInput::WheelClockwise(1)), None);
        }),
        ("the headphones", false, |rig| {
            rig.reborn.rt.remote_button(RemoteAction::Toggle).unwrap();
        }),
        // Whoever asks us, in whatever order: it is no key, nor one for the music.
        ("our part of the headphones", true, |rig| {
            assert!(rig.reborn.rt.app_remote(RemoteAction::Next));
        }),
        ("our part of an action", true, |rig| {
            assert!(rig.reborn.rt.app_action(Action::PlayPause));
        }),
        ("our part of a song's action", true, |rig| {
            assert!(rig.reborn.rt.app_action(Action::NextTrack));
        }),
    ];
    for ((what, rings, press), bell) in ways.into_iter().flat_map(|way| BELLS.map(|b| (way, b))) {
        let mut rig = Rig::heard(At::Headphones);
        rig.rings(bell);
        press(&mut rig);
        let rings = rings || (what, bell) == (WHEEL, Bell::Alarm);
        assert_eq!(rig.reborn.rt.ui.timer_rings(), rings, "{what}, {bell:?}");
        rig.assert_silent(what);
        assert_eq!(rig.keys(), Vec::<String>::new(), "{what}, {bell:?}");
    }
}

#[test]
fn a_key_after_the_alert_waits_for_the_end_of_the_tone() {
    for bell in BELLS {
        let mut rig = Rig::heard(At::Bluetooth);
        let tone = rig.rings(bell);
        assert!(rig.reborn.rt.silence_timer());
        let notice = rig.notice().to_owned();
        assert_eq!(notice.is_empty(), bell == Bell::Timer, "{notice}");
        // The tone is still in the output, which takes a while to close.
        rig.play_key();
        rig.ringing_until("the app's sound", |rig| rig.sinks().len() > 1);
        assert_eq!(tone.lock().unwrap().ended, [1], "{bell:?}: both at once");
        rig.until_heard(2, At::Bluetooth);
        assert_eq!(rig.notice(), notice);
    }
}

#[test]
fn a_key_that_is_down_when_it_rings_comes_up() {
    for (control, key, bell) in [
        (PhysicalControl::Select, 1, Bell::Timer),
        (PhysicalControl::Select, 1, Bell::Alarm),
        (PhysicalControl::PlayPause, 3, Bell::Timer),
        (PhysicalControl::Next, 4, Bell::Alarm),
    ] {
        let mut rig = Rig::new(Reborn::new(), At::Headphones);
        rig.reborn.started(true, SILENT);
        rig.reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
        let nothing = Some(Vec::new());
        assert_eq!(rig.button(NormalizedInput::Press(control)), nothing);
        rig.rings(bell);
        assert_eq!(rig.button(NormalizedInput::Release(control)), nothing);
        assert!(rig.reborn.rt.ui.timer_rings(), "{control:?} closed it");
        let both = [format!("KEY {key} 1"), format!("KEY {key} 0")];
        rig.ringing_until("both", |rig| rig.keys().len() >= 2);
        assert_eq!(rig.keys(), both);
    }
}

#[test]
fn an_app_without_sound_stays_and_gets_its_keys_after_the_timer() {
    let mut rig = Rig::new(Reborn::new(), At::Headphones);
    rig.reborn.started(false, SILENT);
    rig.reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
    rig.timer_ends();
    for input in [NormalizedInput::Press, NormalizedInput::Release] {
        assert_eq!(rig.button(input(PhysicalControl::Back)), None);
    }
    rig.until_no_ring();
    assert!(rig.reborn.rt.apps.app_open());
    assert_eq!(rig.keys(), Vec::<String>::new());
    rig.reborn.select();
    rig.ringing_until("its keys", |rig| rig.keys() == ["KEY 1 1", "KEY 1 0"]);
}

#[test]
fn a_car_is_told_of_the_app_and_its_pause_starts_nothing() {
    let mut rig = Rig::heard(At::Bluetooth);
    let shown = |rig: &Rig| rig.reborn.rt.apps.for_car(Instant::now());
    let clock = |plays| Some(View::other("Clock", plays));
    assert_eq!(shown(&rig), clock(true));
    let press = |rig: &mut Rig, button| rig.reborn.rt.remote_button(button).unwrap();
    press(&mut rig, RemoteAction::Play);
    press(&mut rig, RemoteAction::Pause);
    assert_eq!(shown(&rig), clock(false));
    press(&mut rig, RemoteAction::Pause);
    rig.reborn.until("the key", |r| r.told("KEY 3 0"));
    rig.reborn.a_while();
    assert_eq!(rig.keys(), ["KEY 3 1", "KEY 3 0"]);
    // The test app plays on whatever it is told, and the car hears that.
    let end = Instant::now() + LIMIT;
    while shown(&rig) != clock(true) {
        assert!(Instant::now() < end, "it plays and the car is not told");
        rig.reborn.pass();
        std::thread::sleep(MS);
    }
    rig.quiet_app();
    assert_eq!(shown(&rig), clock(false));
    rig.reborn.rt.apps.close(Instant::now());
    rig.reborn.until_over();
    assert_eq!(shown(&rig), None);
}

#[test]
fn a_bluetooth_stream_that_does_not_come_back_waits_for_play() {
    let mut rig = Rig::heard(At::Bluetooth);
    rig.reborn.rt.apps.stop_output().expect("an output");
    rig.until_quiets(1);
    // As music says it: the app has no fault.
    assert_eq!(rig.notice(), "Bluetooth sound stopped. Press Play.");
    let shown = rig.reborn.rt.apps.for_car(Instant::now());
    assert_eq!(shown, Some(View::other("Clock", false)));
    rig.play_key();
    rig.until_heard(2, At::Bluetooth);
}
