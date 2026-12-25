//! Reborn's music and an app that has sound: one lets go before the other
//! starts. A whole `Runtime` runs here, without a screen, on one pretend sound
//! device that can be open only once, as the player's. Build `mogrix-testapp`
//! first: `cargo build -p mogrix-apphost --bins`.
//!
//! The output is a pretend Bluetooth one, for which no sound card is looked at.
use super::tests::{starting, testapp, Folder};
use super::AppManager;
use crate::app_sound::{AppPlayer, AppSound, Outlet};
use crate::outputs::LostPeer;
use crate::playback::{Playback, PlaybackEvent};
use crate::*;
use mogrix_apphost::sys::sized_pipe;
use reborn_audio::{AudioSink, Parameters, SinkSpec};
use reborn_core::{
    AppsRequest, BluetoothPcm, NormalizedInput, PcmFormat, PhysicalControl, PlatformTask,
    RadioRequest,
};
use std::{
    os::unix::fs::{symlink, PermissionsExt},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    thread::sleep,
};

/// The longest that anything that is not timed may take.
pub(super) const LIMIT: Duration = Duration::from_secs(20);
pub(super) const MS: Duration = Duration::from_millis(1);
const PEER: &str = "01:02:03:04:05:06";
const OFF: &str = "Music stays paused while Clock is open";

/// As `playback` has it.
type SinkFactory = Box<dyn Fn(&SinkSpec, Observer, u64) -> Opened + Send>;
type Opened = Result<Box<dyn AudioSink>, String>;

/// Who has the sound device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Who {
    Music,
    App,
}

#[derive(Default)]
struct State {
    open: Option<Who>,
    /// Everyone who opened it, in order.
    opened: Vec<Who>,
    /// Who made a sound, each time another did.
    heard: Vec<Who>,
    /// Someone wanted it while it was open.
    clashed: bool,
}

/// The one sound device.
#[derive(Default)]
pub(super) struct Speaker {
    state: Mutex<State>,
    /// What is written to it is never taken.
    stuck: AtomicBool,
    /// Someone is waiting for that.
    waiting: AtomicBool,
    /// Made once it has been closed, which takes a while then.
    freed: Mutex<Option<PathBuf>>,
}

impl Speaker {
    fn sinks(self: &Arc<Self>, who: Who) -> SinkFactory {
        let speaker = Arc::clone(self);
        Box::new(move |spec, _, _| {
            let mut state = speaker.state.lock().unwrap();
            if state.open.is_some() {
                state.clashed = true;
                return Err("the device is in use".into());
            }
            state.open = Some(who);
            state.opened.push(who);
            Ok(Box::new(Sink {
                speaker: Arc::clone(&speaker),
                who,
                spec: spec.clone(),
            }))
        })
    }

    pub(super) fn open(&self) -> Option<Who> {
        self.state.lock().unwrap().open
    }

    fn opened(&self) -> Vec<Who> {
        self.state.lock().unwrap().opened.clone()
    }

    fn heard(&self) -> Vec<Who> {
        self.state.lock().unwrap().heard.clone()
    }
}

struct Sink {
    speaker: Arc<Speaker>,
    who: Who,
    spec: SinkSpec,
}

impl AudioSink for Sink {
    fn parameters(&self) -> Parameters {
        Parameters {
            rate: self.spec.rate,
            format: self.spec.format,
            channels: 2,
            ..Parameters::default()
        }
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, String> {
        while self.speaker.stuck.load(Ordering::Relaxed) {
            self.speaker.waiting.store(true, Ordering::Relaxed);
            sleep(MS);
        }
        sleep(MS);
        let size = self.spec.format.bytes_per_frame();
        let taken = pcm.len().min(128 * size);
        if pcm[..taken].iter().any(|byte| *byte != 0) {
            let heard = &mut self.speaker.state.lock().unwrap().heard;
            if heard.last() != Some(&self.who) {
                heard.push(self.who);
            }
        }
        Ok(taken / size)
    }

    fn discard(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn delay(&self) -> u64 {
        0
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        let freed = self.speaker.freed.lock().unwrap().clone();
        if let Some(path) = freed {
            sleep(300 * MS);
            fs::write(path, "").unwrap();
        }
        self.speaker.state.lock().unwrap().open = None;
    }
}

/// The app's way to that device.
struct AppOutlet {
    speaker: Arc<Speaker>,
    log: Observer,
    cache: PathBuf,
}

impl Outlet for AppOutlet {
    fn playback(&self, blocks: usize) -> Result<Playback, String> {
        let sinks = self.speaker.sinks(Who::App);
        Playback::with_queue(blocks, self.log.clone(), self.cache.clone(), sinks)
    }

    fn plan_wired(&self) -> Result<SinkSpec, String> {
        Ok(wired_spec())
    }
}

fn wired_spec() -> SinkSpec {
    SinkSpec {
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
    }
}

/// Headphones that are connected.
fn headphones() -> bluetooth::Status {
    let path = "/org/bluez/hci0/dev_01_02_03_04_05_06";
    bluetooth::Status {
        available: true,
        powered: true,
        bluealsa: true,
        devices: vec![bluetooth::Device {
            path: path.into(),
            name: "Pretend".into(),
            address: PEER.into(),
            connected: true,
            audio: true,
            ..Default::default()
        }],
        pcms: vec![BluetoothPcm {
            object: "/org/bluealsa/hci0/dev_01_02_03_04_05_06/a2dp".into(),
            device: path.into(),
            transport: "A2DP-source".into(),
            mode: "sink".into(),
            codec: Some("SBC".into()),
            format: Some(0x8210),
            rate: Some(48_000),
            channels: Some(2),
            transport_generation: 7,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// Two minutes that are never silent: 8000 Hz, one channel, 8 bits.
fn song(path: &Path) {
    let length = 120 * 8000u32;
    let fields: [&[u8]; 13] = [
        b"RIFF",
        &(36 + length).to_le_bytes(),
        b"WAVE",
        b"fmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &1u16.to_le_bytes(),
        &8000u32.to_le_bytes(),
        &8000u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &8u16.to_le_bytes(),
        b"data",
        &length.to_le_bytes(),
    ];
    let mut bytes = fields.concat();
    bytes.extend((0..length).map(|n| if n / 16 % 2 == 0 { 100 } else { 156 }));
    fs::write(path, bytes).unwrap();
}

/// Reborn with three songs, on its Apps screen.
pub(super) struct Reborn {
    // First, so that the app is killed before its folder is removed.
    pub(super) rt: Runtime,
    pub(super) speaker: Arc<Speaker>,
    folder: Folder,
}

impl Reborn {
    pub(super) fn new() -> Reborn {
        let folder = Folder::new();
        let root = folder.0.clone();
        let music = root.join("music");
        for name in ["state", "cache", "logs", "music", "apps"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let log = Observer::new(&root.join("logs")).unwrap();
        let speaker = Arc::new(Speaker::default());
        let track = |n: i64| {
            let path = music.join(format!("{n}.wav"));
            song(&path);
            Track {
                id: n,
                source_id: "internal".into(),
                path,
                title: format!("Song {n}"),
                duration_ms: 120_000,
                online: true,
                ..Track::default()
            }
        };
        let mut model = AppModel {
            screen: Screen::Apps,
            output: AudioOutput::Bluetooth(PEER.into()),
            ..AppModel::default()
        };
        model.settings.music_directory = music.clone();
        model.library.tracks = (1..=3).map(track).collect();
        let sinks = speaker.sinks(Who::Music);
        let playback = Playback::with_sink(log.clone(), root.join("cache"), sinks).unwrap();
        let mut apps = AppManager::for_reborn(&root, true);
        apps.outlet = Some(Rc::new(AppOutlet {
            speaker: Arc::clone(&speaker),
            log: log.clone(),
            cache: root.join("cache"),
        }));
        let mut rt = runtime(root, log, model, playback, apps);
        // As `main_loop::run` does.
        rt.parties.add(Box::new(rt.apps.party()));
        Reborn {
            rt,
            speaker,
            folder,
        }
    }

    /// The same, playing the first song.
    pub(super) fn playing() -> Reborn {
        let mut reborn = Reborn::new();
        reborn.rt.effect(Effect::Play(0)).unwrap();
        reborn.until_music();
        reborn
    }

    pub(super) fn until_music(&mut self) {
        let from = self.rt.model.position_ms;
        self.until("music", |r| {
            r.rt.model.playback == PlaybackState::Playing
                && r.rt.model.position_ms > from
                && r.speaker.open() == Some(Who::Music)
        });
    }

    /// Clock is this shell script. `$APP` is the test app. Once `die` has been
    /// called, `$DIE` is there.
    fn install(&self, sound: bool, body: &str) {
        let release = self.folder.0.join("apps/clock/1.0-00000000");
        fs::create_dir_all(release.join("bin")).unwrap();
        let mut manifest = json!({
            "schema": 1, "id": "clock", "name": "Clock", "version": "1.0",
            "build": "00000000", "abi": 1, "arch": std::env::consts::ARCH,
            "exec": "bin/run", "payload_size": 1,
            "payload_sha256": "0".repeat(64),
        });
        if sound {
            manifest["sound"] = json!(true);
        }
        fs::write(release.join("app.json"), manifest.to_string()).unwrap();
        let program = release.join("bin/run");
        let (app, die) = (testapp(), self.folder.0.join("die"));
        let script = format!(
            "#!/bin/sh\nAPP='{}'\nDIE='{}'\n{body}\n",
            app.display(),
            die.display()
        );
        {
            let _starting = starting();
            fs::write(&program, script).unwrap();
        }
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        symlink("1.0-00000000", self.folder.0.join("apps/clock/current")).unwrap();
    }

    /// As the owner launches it, and then the passes until it has started or
    /// been refused.
    fn launch(&mut self) {
        let _starting = starting();
        let launch = Effect::Apps(AppsRequest::Launch("clock".into()));
        self.rt.effect(launch).unwrap();
        let end = Instant::now() + LIMIT;
        while self.rt.apps.waiting.is_some() {
            assert!(Instant::now() < end, "it is never answered");
            self.pass();
        }
    }

    /// Clock runs this, and has just been started.
    pub(super) fn started(&mut self, sound: bool, body: &str) {
        self.install(sound, body);
        self.launch();
        assert!(self.rt.apps.app_open(), "{}", self.rt.ui.notice);
    }

    pub(super) fn die(&self) {
        fs::write(self.folder.0.join("die"), "").unwrap();
    }

    /// The parts of a pass of the main loop that music and apps have.
    pub(super) fn pass(&mut self) {
        // First, as `workers` in the main loop has it.
        self.rt.sound_tick();
        self.rt.poll_pending_reconfiguration();
        self.rt.apply_seek();
        for event in self.rt.playback.take_events() {
            if let PlaybackEvent::Core(event) = event {
                self.rt.model.apply(event);
            }
        }
        self.rt.apps_pass();
    }

    pub(super) fn until(&mut self, what: &str, mut done: impl FnMut(&Reborn) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.pass();
            sleep(MS);
        }
    }

    /// Long enough for whatever is under way to show.
    pub(super) fn a_while(&mut self) {
        for _ in 0..100 {
            self.pass();
            sleep(2 * MS);
        }
    }

    /// Until the app is over and Reborn has let its guest go.
    pub(super) fn until_over(&mut self) {
        self.until("the end", |r| !r.rt.apps.app_open() && !r.rt.sound.taken());
    }

    pub(super) fn until_app_sounds(&mut self) {
        self.until("the app's sound", |r| {
            r.speaker.heard().last() == Some(&Who::App)
        });
    }

    /// Where the music is: its queue, the place in it and in the song.
    fn place(&self) -> (Vec<i64>, usize, u64) {
        let m = &self.rt.model;
        let queue = m.queue.iter().map(|track| track.id).collect();
        (queue, m.queue_position, m.position_ms)
    }

    /// Where the session file says it is.
    fn saved(&self) -> (Vec<i64>, usize, u64) {
        let file = self.folder.0.join("state/session.json");
        let m = AppModel::restore(&file).unwrap();
        let queue = m.queue.iter().map(|track| track.id).collect();
        (queue, m.queue_position, m.position_ms)
    }

    pub(super) fn assert_paused(&self, what: &str) {
        let playback = self.rt.model.playback;
        assert_eq!(playback, PlaybackState::Paused, "{what}: music still plays");
    }

    pub(super) fn told(&self, line: &str) -> bool {
        let file = self.folder.0.join("apps/state/clock/messages");
        let messages = fs::read_to_string(file).unwrap_or_default();
        messages.lines().any(|l| l == line)
    }

    pub(super) fn select(&mut self) {
        for input in [NormalizedInput::Press, NormalizedInput::Release] {
            let ours = self.rt.app_input(input(PhysicalControl::Select));
            assert_eq!(ours, Some(Vec::new()));
        }
    }
}

/// As `main_loop::run` makes it, headless and without its workers.
fn runtime(
    root: PathBuf,
    log: Observer,
    model: AppModel,
    playback: Playback,
    apps: AppManager,
) -> Runtime {
    let db = Database::spawn(root.join("library.db"), log.clone()).unwrap();
    let scanner = Scanner::spawn(db.clone(), log.clone()).unwrap();
    let background = background::Gate::new(&model.settings.music_directory, &model.sources);
    Runtime {
        queued_platform: None,
        update_idle_since: None,
        zone_lookup_again: false,
        chapter_reader: None,
        chapters_asked: HashSet::new(),
        shelf_written: Default::default(),
        progress: Default::default(),
        paused_at: None,
        scan_asked: false,
        sleep_fading: false,
        sleep_minutes_shown: None,
        headphones: None,
        click_spec: None,
        jack_pending: None,
        lost_peer: None,
        bluetooth_off_by_user: false,
        playback_hints: Default::default(),
        interaction_hints: Default::default(),
        model,
        ui: Ui::default(),
        platform: None,
        platform_refresh_pending: false,
        platform_observed: false,
        announced_setup: false,
        asked_reports: false,
        boot_fade: 0,
        thumbs: None,
        playback,
        db,
        scanner,
        wifi: None,
        bluetooth: None,
        wifi_state: Default::default(),
        bt_state: headphones(),
        bt_volume: BtVolume::default(),
        graphics: None,
        apps,
        graphics_recovery: Default::default(),
        woke_at: None,
        power: Value::Null,
        kernel_events: Default::default(),
        background,
        lyrics: Default::default(),
        art: false,
        art_square: Vec::new(),
        history_seen: None,
        history_track: None,
        dirty: DirtyState::default(),
        radio_favorites: Vec::new(),
        radio_current: None,
        radio_sequence: 0,
        whats_new_reply: None,
        whats_new_asked: false,
        radio_replies: std::sync::mpsc::channel(),
        radio_directory: Default::default(),
        radio_live: None,
        radio_list: Vec::new(),
        scrobbles: Default::default(),
        scrobbles_unstamped: Vec::new(),
        scrobble_queue: reborn_platform::scrobble::Queue::new(root.join("state/scrobbles.jsonl")),
        clock_trusted: None,
        lastfm: scrobbling::LastFm::load(&root),
        radio_logos: None,
        radio_art: None,
        radio_art_pending: None,
        resume_art: None,
        art_owner: None,
        art_held: None,
        playlist_worker: None,
        headless: true,
        last_activity: Instant::now(),
        query: None,
        action_depth: 0,
        action_before: None,
        action_dirty_before: None,
        pending_reconfiguration: None,
        held_since: None,
        loaded_dsp: None,
        seek_until: None,
        seek_run: None,
        went_on_to: None,
        reconfiguration_attempted: false,
        sink_release_started: false,
        transition_generation: None,
        active_transport_generation: None,
        input_resume: false,
        sleep_prepared: false,
        sleep_prepared_since: None,
        dark_since: None,
        sleep_attempt: None,
        sleep_refusals: 0,
        sleep_try_prepared: false,
        sleep_block_told: false,
        sleepless_off_asked: false,
        unused: Default::default(),
        sleep_refused_for_charger: false,
        sleep_requested_at: None,
        headset_paused: None,
        wifi_idle_off: false,
        wifi_idle_failed: false,
        bt_idle_off: false,
        awake_published: None,
        parties: Default::default(),
        sound: Default::default(),
        log,
        root,
    }
}

/// Never writes a sound.
pub(super) const SILENT: &str = "exec \"$APP\" good";
pub(super) const TONE: &str = "exec \"$APP\" sound";
/// Plays zeros until it dies.
pub(super) const ZEROS: &str = "\"$APP\" good & cat /dev/zero >&5 &
while [ ! -e \"$DIE\" ]; do sleep 0.02; done; kill -s SEGV $$";
/// Plays a tone until it dies.
const DOOMED: &str = "\"$APP\" sound &
while [ ! -e \"$DIE\" ]; do sleep 0.02; done; kill -s SEGV $$";

#[test]
fn music_pauses_and_lets_go_before_the_start() {
    // Music that plays, and music that is paused and still has the device.
    for paused in [false, true] {
        let mut reborn = Reborn::playing();
        if paused {
            reborn.rt.pause();
        }
        let (queue, at, position) = reborn.place();
        let freed = reborn.folder.0.join("freed");
        *reborn.speaker.freed.lock().unwrap() = Some(freed.clone());
        let look = format!(
            "[ -e '{}' ] && echo yes >\"$HOME/free\"\n{SILENT}",
            freed.display()
        );
        reborn.started(true, &look);
        reborn.assert_paused("at the start");
        assert_eq!(reborn.speaker.open(), None);
        reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
        let seen = reborn.folder.0.join("apps/state/clock/free");
        assert!(seen.exists(), "the app came before the device was free");

        // The place is kept, and saved, as in any pause.
        let place = reborn.place();
        assert_eq!((place.0.clone(), place.1), (queue, at));
        assert!(place.2 >= position, "{place:?} was {position}");
        assert_eq!(reborn.saved(), place);
    }
}

#[test]
fn a_starting_song_pauses_too() {
    let mut reborn = Reborn::playing();
    reborn.rt.effect(Effect::Play(1)).unwrap();
    assert!(reborn.rt.pending_reconfiguration.is_some());
    reborn.started(true, SILENT);
    reborn.assert_paused("at the start");
    assert_eq!(reborn.speaker.open(), None);
    assert_eq!(reborn.rt.model.current().unwrap().id, 2);
    assert_eq!(reborn.rt.ui.notice, "Music paused for Clock");
    reborn.a_while();
    reborn.assert_paused("later");
}

#[test]
fn it_says_that_music_is_paused() {
    let mut reborn = Reborn::playing();
    reborn.started(true, SILENT);
    assert_eq!(reborn.rt.ui.notice, "Music paused for Clock");

    // Not if none was playing.
    let mut reborn = Reborn::playing();
    reborn.rt.pause();
    reborn.started(true, SILENT);
    assert_eq!(reborn.rt.ui.notice, "");
}

#[test]
fn no_start_while_the_device_is_not_free() {
    let mut reborn = Reborn::playing();
    reborn.install(true, TONE);
    reborn.speaker.stuck.store(true, Ordering::Relaxed);
    reborn.until("a stuck device", |r| {
        r.speaker.waiting.load(Ordering::Relaxed)
    });
    let start = Instant::now();
    reborn.launch();
    let took = start.elapsed();
    assert!(!reborn.rt.apps.app_open(), "the app was started");
    assert_eq!(
        reborn.rt.ui.notice,
        "Clock did not start. The sound output is still in use."
    );
    // One wait of 2 seconds, not two.
    assert!(took < Duration::from_millis(3800), "{took:?}");
    reborn.assert_paused("after it");

    // Both work again once it is free.
    reborn.speaker.stuck.store(false, Ordering::Relaxed);
    reborn.until("a free device", |r| r.speaker.open().is_none());
    reborn.rt.effect(Effect::TogglePlayback).unwrap();
    reborn.until_music();
    reborn.launch();
    reborn.until_app_sounds();
}

#[test]
fn music_stays_paused_after_an_app_that_sounded() {
    let mut reborn = Reborn::playing();
    reborn.started(true, TONE);
    let place = reborn.place();
    reborn.until_app_sounds();
    let close = Effect::Apps(AppsRequest::Close);
    reborn.rt.effect(close).unwrap();
    reborn.until_over();
    reborn.a_while();
    reborn.assert_paused("after the app");
    assert_eq!(reborn.place(), place);
    assert_eq!(reborn.speaker.open(), None);
    assert_eq!(reborn.speaker.heard(), [Who::Music, Who::App]);

    // The owner starts it again.
    reborn.rt.effect(Effect::TogglePlayback).unwrap();
    reborn.until_music();
    assert!(!reborn.speaker.state.lock().unwrap().clashed);
}

#[test]
fn an_app_that_sounds_is_no_music_that_stands_still() {
    let mut reborn = Reborn::playing();
    reborn.started(true, TONE);
    reborn.until_app_sounds();
    // Two looks, longer apart than Reborn waits before it tells of a standstill.
    reborn.rt.automatic_sleep_tick();
    reborn.rt.progress.since = Instant::now().checked_sub(Duration::from_secs(121));
    reborn.rt.automatic_sleep_tick();
    assert!(!reborn.rt.progress.told);
}

#[test]
fn music_after_an_app_is_watched_again() {
    let mut reborn = Reborn::playing();
    reborn.started(true, TONE);
    reborn.until_app_sounds();
    reborn.rt.effect(Effect::Apps(AppsRequest::Close)).unwrap();
    reborn.until_over();
    reborn.rt.effect(Effect::TogglePlayback).unwrap();
    reborn.until_music();
    for worker in ["audio", "playback"] {
        assert!(reborn.rt.log.owes(worker), "{worker} is not watched");
    }
}

#[test]
fn a_sound_is_never_forgotten() {
    for (bytes, sounded) in [([9; 400], true), ([0; 400], false)] {
        let (read, mut app) = sized_pipe(16 * 1024).unwrap();
        // To the app it is a minute ago.
        let start = Instant::now() - Duration::from_secs(60);
        let sound = AppSound::start_with(read, Arc::new(move || start)).unwrap();
        app.write_all(&bytes).unwrap();
        let end = Instant::now() + LIMIT;
        let mut stream = loop {
            if let Some(stream) = sound.take_stream().unwrap() {
                break stream;
            }
            assert!(Instant::now() < end, "no stream");
            sleep(MS);
        };
        // After the header, so that it has been handed on.
        std::io::Read::read_exact(&mut stream, &mut [0; 444]).unwrap();
        drop(app);
        while !sound.finished() {
            assert!(Instant::now() < end, "it does not end");
            sleep(MS);
        }
        assert!(!sound.sounding(Instant::now()));
        assert_eq!(AppPlayer::new(sound).ever_sounded(), sounded);
    }
}

#[test]
fn a_failed_start_resumes_music() {
    let mut reborn = Reborn::playing();
    // It cannot have its folder.
    fs::write(reborn.folder.0.join("apps/state"), "in the way").unwrap();
    reborn.install(true, TONE);
    reborn.launch();
    assert!(!reborn.rt.apps.app_open());
    assert_eq!(reborn.rt.ui.notice, "Clock did not start");
    // It paused, so that the app could have had the device, and goes on.
    assert!(reborn.rt.paused_at.is_some(), "music still plays");
    let position = reborn.place().2;
    reborn.until_music();
    assert_eq!(reborn.speaker.opened(), [Who::Music, Who::Music]);
    assert!(reborn.place().2 >= position);
}

#[test]
fn a_silent_crash_resumes_music() {
    // One that never wrote anything, and one that played zeros.
    for (body, opened) in [("exec \"$APP\" crash", vec![]), (ZEROS, vec![Who::App])] {
        let mut reborn = Reborn::playing();
        reborn.started(true, body);
        reborn.assert_paused("at the start");
        let place = reborn.place();
        if !opened.is_empty() {
            reborn.until("zeros", |r| r.speaker.open() == Some(Who::App));
            reborn.a_while();
            reborn.assert_paused("under the app");
        }
        reborn.die();
        reborn.until_over();
        assert_eq!(reborn.rt.ui.notice, "Clock stopped unexpectedly");
        reborn.until_music();
        assert_eq!((reborn.place().0, reborn.place().1), (place.0, place.1));
        assert!(reborn.place().2 >= place.2, "it lost its place");
        let all = [vec![Who::Music], opened, vec![Who::Music]].concat();
        assert_eq!(reborn.speaker.opened(), all);
        assert!(!reborn.speaker.state.lock().unwrap().clashed);
    }
}

#[test]
fn nothing_else_resumes_music() {
    type Change = fn(&mut Runtime);
    let cases: [(&str, Change, Change); 3] = [
        ("paused before", |rt| rt.pause(), |_| {}),
        (
            "paused meanwhile",
            |_| {},
            |rt| rt.play_control(PlaybackAction::Pause).unwrap(),
        ),
        // It would play out loud.
        (
            "headphones out",
            |_| {},
            |rt| {
                rt.model.output = AudioOutput::Wired;
                rt.model.settings.speaker = true;
                rt.headphones = Some(false);
            },
        ),
    ];
    for (what, before, meanwhile) in cases {
        let mut reborn = Reborn::playing();
        before(&mut reborn.rt);
        reborn.started(true, ZEROS);
        reborn.assert_paused(what);
        meanwhile(&mut reborn.rt);
        reborn.die();
        reborn.until_over();
        reborn.a_while();
        reborn.assert_paused(what);
        assert_eq!(reborn.rt.ui.notice, "Clock stopped unexpectedly", "{what}");
        assert_eq!(reborn.speaker.open(), None, "{what}");
    }
}

#[test]
fn a_crash_leaves_the_output_free() {
    let mut reborn = Reborn::new();
    reborn.started(true, DOOMED);
    reborn.until_app_sounds();
    reborn.die();
    reborn.until_over();
    assert_eq!(reborn.speaker.open(), None, "after a crash");

    // So does Reborn's own end.
    let mut reborn = Reborn::new();
    reborn.started(true, TONE);
    reborn.until_app_sounds();
    let closing = reborn.rt.apps.shut_down(true, Instant::now());
    closing.wait(&reborn.rt.log);
    let end = Instant::now() + LIMIT;
    while reborn.speaker.open().is_some() {
        assert!(Instant::now() < end, "it is never let go");
        sleep(MS);
    }
}

#[test]
fn music_cannot_start_meanwhile() {
    type Way = fn(&mut Runtime) -> Result<(), String>;
    // Those of the buttons do nothing. The others are refused.
    let ways: [(&str, bool, Way); 16] = [
        ("Play/Pause", false, |rt| rt.effect(Effect::TogglePlayback)),
        ("Next", false, |rt| rt.effect(Effect::NextTrack)),
        ("Previous", false, |rt| rt.effect(Effect::PreviousTrack)),
        ("a held Next", false, |rt| rt.effect(Effect::Seek(1))),
        ("a song", true, |rt| rt.effect(Effect::Play(1))),
        ("shuffled", true, |rt| rt.effect(Effect::PlayShuffled(1))),
        ("Play Now", true, |rt| rt.effect(Effect::PlayNow(1))),
        ("Up Next", true, |rt| rt.effect(Effect::PlayQueue(2))),
        ("a station", true, |rt| {
            let station = Box::new(reborn_platform::fm::station(98_500));
            rt.effect(Effect::Radio(RadioRequest::PlayStation(station)))
        }),
        ("control, a song", true, |rt| {
            rt.play_control(PlaybackAction::Play(2))
        }),
        ("control, resume", true, |rt| {
            rt.play_control(PlaybackAction::Resume)
        }),
        ("control, next", false, |rt| {
            rt.play_control(PlaybackAction::Next)
        }),
        ("a sound setting", false, |rt| {
            rt.effect(Effect::SetCrossfade(3000))
        }),
        ("headphones in", false, |rt| {
            rt.with_model_action(|rt| rt.jack_changed(true))
        }),
        ("another output", false, |rt| {
            rt.with_model_action(|rt| rt.switch(AudioOutput::Bluetooth(PEER.into())))
        }),
        ("the end of a song", true, |rt| rt.finish_track(false)),
    ];
    let mut reborn = Reborn::playing();
    reborn.started(true, SILENT);
    reborn.assert_paused("at the start");
    let place = reborn.place();
    for (what, refused, way) in ways {
        reborn.rt.ui.notice.clear();
        let result = way(&mut reborn.rt);
        let expected = if refused { Err(OFF.into()) } else { Ok(()) };
        assert_eq!(result, expected, "{what}: music still plays");
        // As its callers in the main loop do.
        if let Err(error) = result {
            reborn.rt.fail("ui", error);
        }
        assert_eq!(
            reborn.rt.ui.notice,
            if refused { OFF } else { "" },
            "{what}"
        );
        for _ in 0..20 {
            reborn.pass();
            sleep(MS);
        }
        reborn.assert_paused(what);
        assert_eq!(reborn.place(), place, "{what}");
        assert!(reborn.rt.apps.app_open(), "{what}");
    }
    assert_eq!(reborn.speaker.opened(), [Who::Music]);
}

#[test]
fn a_play_that_waits_for_headphones_is_given_up() {
    let mut reborn = Reborn::playing();
    reborn.rt.pause();
    let mut lost = LostPeer::new(PEER.into(), Instant::now());
    lost.play = Some(Instant::now());
    reborn.rt.lost_peer = Some(lost);
    reborn.started(true, SILENT);
    // They are back, and the app needs them.
    let back = AudioOutput::Bluetooth(PEER.into());
    let switched = reborn.rt.with_model_action(|rt| rt.switch(back));
    assert_eq!(switched, Ok(()));
    reborn.a_while();
    reborn.assert_paused("after their return");
    assert_eq!(reborn.speaker.opened(), [Who::Music]);
}

#[test]
fn no_click_opens_the_output() {
    let mut reborn = Reborn::new();
    let rt = &mut reborn.rt;
    rt.model.output = AudioOutput::Wired;
    rt.headphones = Some(true);
    rt.click_spec = Some(wired_spec());
    rt.wheel_click();
    reborn.until("a click", |r| r.speaker.open() == Some(Who::Music));

    // What it opened is let go too, without a word: no music was playing.
    reborn.started(true, SILENT);
    assert_eq!(reborn.speaker.open(), None, "the click still has it");
    assert_eq!(reborn.rt.ui.notice, "");
    reborn.rt.wheel_click();
    reborn.a_while();
    assert_eq!(reborn.speaker.opened(), [Who::Music]);
}

#[test]
fn sleep_frees_the_output_until_a_key() {
    type Sleep = fn(&mut Runtime);
    let ways: [(&str, Sleep, Sleep); 2] = [
        (
            // There is no platform here to ask, which is found out last.
            "asking for sleep",
            |rt| {
                rt.on_platform(PlatformTask::SleepRequest)
                    .unwrap_err()
                    .clear()
            },
            |rt| rt.effect(Effect::ScreenWake).unwrap(),
        ),
        (
            "sleep",
            |rt| drop(rt.prepare_sleep().unwrap()),
            |rt| drop(rt.restore_sleep(false).unwrap()),
        ),
    ];
    for (what, sleep, wake) in ways {
        let mut reborn = Reborn::new();
        reborn.started(true, TONE);
        reborn.until_app_sounds();
        reborn.until("a picture", |r| r.rt.ui.apps.has_frame);
        // Long after its last sound, or it would keep the player awake.
        reborn.rt.apps.set_later(Duration::from_secs(31));
        sleep(&mut reborn.rt);
        assert_eq!(reborn.speaker.open(), None, "{what}");
        reborn.a_while();
        assert!(reborn.told("QUIET"), "{what}");
        wake(&mut reborn.rt);
        reborn.a_while();
        assert_eq!(reborn.speaker.opened(), [Who::App], "{what}");
        assert!(reborn.rt.apps.app_open(), "{what}");

        // Select: the test app plays zeros, and at the next its tone.
        reborn.select();
        reborn.until("the output again", |r| r.speaker.open() == Some(Who::App));
        reborn.speaker.state.lock().unwrap().heard.clear();
        reborn.select();
        reborn.until_app_sounds();
    }
}

#[test]
fn apps_without_the_key_leave_music_alone() {
    let mut reborn = Reborn::playing();
    reborn.started(false, SILENT);
    assert_eq!(reborn.rt.ui.notice, "");
    let position = reborn.place().2;
    reborn.until("music", |r| r.place().2 > position + 200);
    assert_eq!(reborn.rt.model.playback, PlaybackState::Playing);
    // Its buttons are still the music's.
    reborn.rt.effect(Effect::TogglePlayback).unwrap();
    reborn.assert_paused("the button");
    reborn.rt.effect(Effect::NextTrack).unwrap();
    reborn.until_music();
    assert_eq!(reborn.rt.model.current().unwrap().id, 2);
    assert!(reborn.rt.apps.app_open());
}
