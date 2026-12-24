//! The feeder between an app's sound pipe and the decoder's stream (mogrix).
//! Real pipes, an injected clock, no sound device. Then what plays the streams,
//! with a pretend sink that keeps all it is given.
use super::{AppPlayer, AppSound, Clock, Outlet, Output, FRAME, KEPT, RATE};
use crate::app_manager::{starting, AppManager};
use crate::eq_files::LoadedDsp;
use crate::playback::{LoadRequest, Playback};
use crate::volume::decode;
use mogrix_apphost::sys::sized_pipe;
use reborn_audio::{AudioSink, Parameters, SinkSpec};
use reborn_core::{eq::EqProfile, volume_gain, AppModel, AudioOutput, BluetoothPcm};
use reborn_core::{AppsRequest, EqBand, NormalizedInput, PhysicalControl};
use reborn_core::{PcmFormat, QueueEntryId, ReplayGainMode, Screen, Settings, Track};
use reborn_media::{Cancel, Decoder, DspConfig, OutputSpec};
use reborn_observability::Observer;
use reborn_ui::Ui;
use std::{
    fs,
    io::{ErrorKind, PipeReader, PipeWriter, Read, Write},
    os::{
        fd::AsFd,
        unix::fs::{symlink, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

/// The longest any wait may take.
const LIMIT: Duration = Duration::from_secs(10);
/// Long enough for something that should not happen to happen.
const MOMENT: Duration = Duration::from_millis(20);

/// The feeder, and the app's end of its pipe as `Session` makes it.
struct Rig {
    // First, so that a blocked app is let go when a test fails.
    sound: AppSound,
    app: PipeWriter,
    time: Arc<Mutex<Instant>>,
    start: Instant,
}

impl Rig {
    fn new() -> Rig {
        let (read, app) = sized_pipe(16 * 1024).unwrap();
        let start = Instant::now();
        let time = Arc::new(Mutex::new(start));
        let now = Arc::clone(&time);
        let clock: Clock = Arc::new(move || *now.lock().unwrap());
        Rig {
            sound: AppSound::start_with(read, clock).unwrap(),
            app,
            time,
            start,
        }
    }

    fn play(&mut self, bytes: &[u8]) {
        let app = self.app.try_clone().unwrap();
        let written = writer(app, bytes.to_vec()).recv_timeout(LIMIT);
        assert_eq!(written, Ok(None), "the app was left blocked");
    }

    /// Sets the clock to `after` the start and has the feeder look at it.
    fn at(&self, after: Duration) {
        *self.time.lock().unwrap() = self.start + after;
        self.sound.wake();
    }

    fn sounding(&self, after: Duration) -> bool {
        self.sound.sounding(self.start + after)
    }

    fn stream(&self) -> Stream {
        Stream::new(taken(&self.sound))
    }
}

/// The next stream, as soon as there is one.
fn taken(sound: &AppSound) -> PipeReader {
    let until = Instant::now() + LIMIT;
    loop {
        if let Some(stream) = sound.take_stream().unwrap() {
            return stream;
        }
        assert!(Instant::now() < until, "no stream");
        thread::sleep(Duration::from_millis(1));
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < until, "{what}");
        thread::sleep(Duration::from_millis(1));
    }
}

/// A stream read on a thread of its own, so that no test can hang on it.
struct Stream {
    chunks: Receiver<Vec<u8>>,
    got: Vec<u8>,
}

impl Stream {
    /// Reads the header, which every stream begins with.
    fn new(mut pipe: PipeReader) -> Stream {
        let (send, chunks) = mpsc::channel();
        thread::spawn(move || {
            let mut bytes = [0; 1000];
            loop {
                let length = pipe.read(&mut bytes).unwrap();
                if length == 0 || send.send(bytes[..length].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut stream = Stream {
            chunks,
            got: Vec::new(),
        };
        assert_eq!(stream.read(44), header());
        stream
    }

    fn read(&mut self, count: usize) -> Vec<u8> {
        while self.got.len() < count {
            let chunk = self.chunks.recv_timeout(LIMIT).expect("more sound");
            self.got.extend(chunk);
        }
        self.got.drain(..count).collect()
    }

    fn is_quiet(&mut self) -> bool {
        self.got.is_empty() && self.chunks.recv_timeout(MOMENT) == Err(RecvTimeoutError::Timeout)
    }

    fn assert_ended(&mut self) {
        assert!(self.got.is_empty(), "left: {:?}", self.got);
        assert_eq!(
            self.chunks.recv_timeout(LIMIT),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}

/// S16LE stereo at 44100 Hz, of no known length.
fn header() -> Vec<u8> {
    let mut header = b"RIFF\xff\xff\xff\xffWAVEfmt ".to_vec();
    header.extend(16u32.to_le_bytes());
    header.extend(1u16.to_le_bytes()); // PCM
    header.extend(2u16.to_le_bytes()); // channels
    header.extend(44_100u32.to_le_bytes());
    header.extend((44_100u32 * 4).to_le_bytes());
    header.extend(4u16.to_le_bytes()); // bytes in a frame
    header.extend(16u16.to_le_bytes()); // bits
    header.extend(b"data\xff\xff\xff\xff");
    header
}

/// `frames` frames of one sample value.
fn level(value: i16, frames: usize) -> Vec<u8> {
    value.to_le_bytes().repeat(frames * 2)
}

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

#[test]
fn a_tone_is_sounding() {
    let mut rig = Rig::new();
    rig.play(&level(1000, 100));
    let pipe = taken(&rig.sound);
    let mut stream = Stream::new(pipe);
    assert_eq!(stream.read(400), level(1000, 100));
    assert!(rig.sounding(Duration::ZERO));

    // It counts when it is handed on, not when it is read from the app.
    let mut rig = Rig::new();
    rig.play(&level(-1, 1));
    thread::sleep(MOMENT);
    assert!(!rig.sounding(Duration::ZERO));
    rig.at(seconds(100));
    let mut stream = rig.stream();
    assert_eq!(stream.read(4), level(-1, 1));
    wait_for("not sounding", || rig.sounding(seconds(129)));
}

#[test]
fn zeros_are_not() {
    let mut rig = Rig::new();
    rig.play(&level(0, 3000));
    let mut stream = rig.stream();
    assert_eq!(stream.read(12_000), level(0, 3000));
    assert!(!rig.sounding(Duration::ZERO));
}

#[test]
fn sounding_ends_30_seconds_after_the_last_sound() {
    let mut rig = Rig::new();
    rig.play(&level(1, 1));
    let mut stream = rig.stream();
    stream.read(4);
    wait_for("not sounding", || rig.sounding(Duration::ZERO));
    assert!(rig.sounding(Duration::from_millis(29_999)));
    assert!(!rig.sounding(seconds(30)));
    // Silence does not put the end off.
    rig.at(seconds(1));
    rig.play(&level(0, 1));
    stream.read(4);
    assert!(!rig.sounding(seconds(30)));
}

#[test]
fn quiet_throws_away_until_a_key() {
    let mut rig = Rig::new();
    rig.play(&level(1, 100));
    let mut stream = rig.stream();
    assert_eq!(stream.read(400), level(1, 100));
    rig.sound.quiet();
    stream.assert_ended();
    // More than every buffer holds: the app is not left blocked.
    rig.play(&level(2, 50_000));
    // Again, for what is still on its way.
    rig.sound.quiet();
    assert!(rig.sound.take_stream().unwrap().is_none());
    rig.sound.key();
    rig.play(&level(3, 100));
    let mut stream = rig.stream();
    assert_eq!(stream.read(400), level(3, 100));

    // What was waiting goes too, even if a key follows at once.
    let mut rig = Rig::new();
    rig.play(&level(4, 3000));
    rig.sound.quiet();
    rig.sound.key();
    rig.play(&level(5, 100));
    let mut stream = rig.stream();
    assert_eq!(stream.read(400), level(5, 100));
}

#[test]
fn a_gap_ends_the_stream() {
    let mut rig = Rig::new();
    rig.play(&level(1, 10));
    let mut stream = rig.stream();
    stream.read(40);
    rig.at(Duration::from_millis(1999));
    assert!(stream.is_quiet(), "ended early");
    rig.at(seconds(2));
    stream.assert_ended();
    // New sound, new stream.
    rig.play(&level(2, 10));
    let mut stream = rig.stream();
    assert_eq!(stream.read(40), level(2, 10));
    // The gap is from the last data, not from the start of the stream.
    rig.at(seconds(3));
    rig.play(&level(3, 10));
    assert_eq!(stream.read(40), level(3, 10));
    rig.at(Duration::from_millis(4999));
    assert!(stream.is_quiet(), "ended early");
    rig.at(seconds(5));
    stream.assert_ended();
}

#[test]
fn half_a_sample_is_kept_for_the_next_read() {
    let bytes: Vec<u8> = (0..24).collect();
    let mut rig = Rig::new();
    rig.play(&bytes[..6]);
    let mut stream = rig.stream();
    assert_eq!(stream.read(4), bytes[..4]);
    assert!(stream.is_quiet(), "half a frame was handed on");
    rig.play(&bytes[6..10]);
    assert_eq!(stream.read(4), bytes[4..8]);
    // Across throwing away: bytes 8 and 9 are held, 8 to 15 are thrown away.
    rig.sound.quiet();
    rig.play(&bytes[10..17]);
    rig.sound.quiet();
    rig.sound.key();
    rig.play(&bytes[17..24]);
    let mut stream = rig.stream();
    assert_eq!(stream.read(8), bytes[16..24]);
}

/// Runs `call` elsewhere, so that one that waits fails the test.
fn at_once<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, result) = mpsc::channel();
    thread::spawn(move || send.send(call()));
    result.recv_timeout(LIMIT).expect("the loop had to wait")
}

/// An app that writes `bytes` and says how that went.
fn writer(mut app: PipeWriter, bytes: Vec<u8>) -> Receiver<Option<ErrorKind>> {
    let (send, result) = mpsc::channel();
    thread::spawn(move || send.send(app.write_all(&bytes).err().map(|e| e.kind())));
    result
}

#[test]
fn the_app_never_blocks_the_loop() {
    let bytes: Vec<u8> = (0..64 * 1024u32).flat_map(u32::to_le_bytes).collect();

    // Nobody takes a stream: the app blocks, and every call returns.
    let rig = Rig::new();
    let app = writer(rig.app, bytes.clone());
    assert_eq!(app.recv_timeout(MOMENT), Err(RecvTimeoutError::Timeout));
    let (sound, start) = (rig.sound, rig.start);
    at_once(move || {
        sound.key();
        assert!(!sound.sounding(start));
        drop(sound);
    });
    // The end of the feeder lets the app go.
    assert_eq!(app.recv_timeout(LIMIT), Ok(Some(ErrorKind::BrokenPipe)));

    // A stream that is not read: the same, and nothing is lost.
    let rig = Rig::new();
    let app = writer(rig.app, bytes.clone());
    let sound = rig.sound;
    let (sound, pipe) = at_once(move || {
        let pipe = taken(&sound);
        (sound, pipe)
    });
    assert_eq!(app.recv_timeout(MOMENT), Err(RecvTimeoutError::Timeout));
    let sound = at_once(move || {
        assert!(sound.take_stream().unwrap().is_none());
        sound.key();
        sound
    });
    let mut stream = Stream::new(pipe);
    assert!(stream.read(bytes.len()) == bytes, "lost or changed");
    assert_eq!(app.recv_timeout(LIMIT), Ok(None));
    drop(sound);

    // Quiet lets an app go that is blocked on an unread stream.
    let rig = Rig::new();
    let app = writer(rig.app, bytes.clone());
    let sound = rig.sound;
    let (_sound, _pipe) = at_once(move || {
        let pipe = taken(&sound);
        sound.quiet();
        (sound, pipe)
    });
    assert_eq!(app.recv_timeout(LIMIT), Ok(None));

    // The app is ended with its stream unread.
    let mut rig = Rig::new();
    rig.play(&level(1, 3000));
    let (sound, app) = (rig.sound, rig.app);
    let pipe = at_once(move || {
        let pipe = taken(&sound);
        drop(app);
        sound.quiet();
        drop(sound);
        pipe
    });
    drop(pipe);
}

#[test]
fn the_thread_ends_with_the_app() {
    let rig = Rig::new();
    assert!(!rig.sound.finished());
    drop(rig.app);
    wait_for("still running", || rig.sound.finished());

    // What the app sent is handed on first, and then the stream ends at once.
    let mut rig = Rig::new();
    rig.play(&level(1, 3000));
    drop(rig.app);
    let mut stream = Stream::new(taken(&rig.sound));
    assert_eq!(stream.read(12_000), level(1, 3000));
    stream.assert_ended();
    wait_for("still running", || rig.sound.finished());

    // And with the feeder itself, while the app is still there.
    let rig = Rig::new();
    let shared = Arc::downgrade(&rig.sound.shared);
    thread::sleep(MOMENT);
    drop(rig.sound);
    wait_for("still running", || shared.upgrade().is_none());
}

/// A folder for one test, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("reborn-app-sound-{}-{n}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A sink that was opened, and every frame it took, as parts of full scale.
struct Opened {
    spec: SinkSpec,
    frames: Vec<[f64; 2]>,
    closed: bool,
}

/// Lets a sink take only as many frames as a test says, so that the test and
/// not the machine sets the pace. It begins open.
struct Gate {
    /// How many more may be taken. `None`: all.
    allowed: Mutex<Option<usize>>,
    changed: Condvar,
    /// How many frames `count_up` has written.
    written: AtomicUsize,
    /// The most frames that ever waited between the app and the sink.
    waited: AtomicUsize,
}

impl Gate {
    fn new() -> Gate {
        Gate {
            allowed: Mutex::new(None),
            changed: Condvar::new(),
            written: AtomicUsize::new(0),
            waited: AtomicUsize::new(0),
        }
    }

    fn close(&self) {
        *self.allowed.lock().unwrap() = Some(0);
    }

    fn open(&self) {
        *self.allowed.lock().unwrap() = None;
        self.changed.notify_all();
    }

    fn allow(&self, frames: usize) {
        *self.allowed.lock().unwrap().as_mut().unwrap() += frames;
        self.changed.notify_all();
    }

    /// Waits until some of `frames` may be taken. How many.
    fn take(&self, frames: usize) -> usize {
        let allowed = self.allowed.lock().unwrap();
        let shut = |allowed: &mut Option<usize>| *allowed == Some(0);
        let mut allowed = self.changed.wait_while(allowed, shut).unwrap();
        let take = allowed.map_or(frames, |most| most.min(frames));
        if let Some(left) = allowed.as_mut() {
            *left -= take;
        }
        take
    }
}

/// An output that makes no sound.
struct Pretend {
    log: Observer,
    folder: Folder,
    opened: Arc<Mutex<Vec<Opened>>>,
    /// How often a sink was asked for.
    asked: Arc<AtomicUsize>,
    broken: Arc<AtomicBool>,
    /// The sinks take one frame at a time.
    slow: Arc<AtomicBool>,
    gate: Arc<Gate>,
}

struct PretendSink {
    opened: Arc<Mutex<Vec<Opened>>>,
    number: usize,
    format: PcmFormat,
    rate: u32,
    slow: Arc<AtomicBool>,
    gate: Arc<Gate>,
}

impl AudioSink for PretendSink {
    fn parameters(&self) -> Parameters {
        Parameters {
            rate: self.rate,
            format: self.format,
            channels: 2,
            ..Parameters::default()
        }
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, String> {
        let mut take = usize::MAX;
        if self.slow.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(1));
            take = 1;
        }
        take = take.min(self.gate.take(pcm.len() / self.format.bytes_per_frame()));
        let full = match self.format {
            PcmFormat::S16LE => 32_768.0,
            PcmFormat::S24LE => 8_388_608.0,
            PcmFormat::S32LE => 2_147_483_648.0,
        };
        let sample = |bytes: &[u8]| decode(bytes, self.format) / full;
        let frames = pcm.chunks_exact(self.format.bytes_per_frame()).take(take);
        let frames = frames.map(|frame| {
            let (left, right) = frame.split_at(frame.len() / 2);
            [sample(left), sample(right)]
        });
        let kept = &mut self.opened.lock().unwrap()[self.number].frames;
        let before = kept.len();
        kept.extend(frames);
        if let Some(first) = kept.get(before) {
            let written = self.gate.written.load(Ordering::Relaxed);
            let waited = written.saturating_sub(place(first));
            self.gate.waited.fetch_max(waited, Ordering::Relaxed);
        }
        Ok(kept.len() - before)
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
        self.opened.lock().unwrap()[self.number].closed = true;
    }
}

impl Pretend {
    fn new() -> Pretend {
        let folder = Folder::new();
        Pretend {
            log: Observer::new(&folder.0).unwrap(),
            folder,
            opened: Arc::default(),
            asked: Arc::default(),
            broken: Arc::default(),
            slow: Arc::default(),
            gate: Arc::new(Gate::new()),
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::Relaxed)
    }
}

impl Outlet for Pretend {
    fn playback(&self, blocks: usize) -> Result<Playback, String> {
        let (opened, asked) = (Arc::clone(&self.opened), Arc::clone(&self.asked));
        let (broken, slow) = (Arc::clone(&self.broken), Arc::clone(&self.slow));
        let gate = Arc::clone(&self.gate);
        Playback::with_queue(
            blocks,
            self.log.clone(),
            self.folder.0.clone(),
            Box::new(move |spec, _, _| {
                asked.fetch_add(1, Ordering::Relaxed);
                if broken.load(Ordering::Relaxed) {
                    return Err("no such device".into());
                }
                let mut list = opened.lock().unwrap();
                list.push(Opened {
                    spec: spec.clone(),
                    frames: Vec::new(),
                    closed: false,
                });
                Ok(Box::new(PretendSink {
                    opened: Arc::clone(&opened),
                    number: list.len() - 1,
                    format: spec.format,
                    rate: spec.rate,
                    slow: Arc::clone(&slow),
                    gate: Arc::clone(&gate),
                }))
            }),
        )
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

/// An app's player and what `Runtime` would tell it. The volume is `settings`'
/// own, as without headphones that hold theirs.
struct Listener {
    // First, so that a blocked app is let go when a test fails.
    player: AppPlayer,
    app: Option<PipeWriter>,
    outlet: Pretend,
    settings: Settings,
    output: AudioOutput,
    speaker: bool,
    pcm: Option<BluetoothPcm>,
    loaded: Option<LoadedDsp>,
}

impl Listener {
    /// At full volume, which the owner has agreed to.
    fn new() -> Listener {
        Listener::with_clock(Arc::new(Instant::now))
    }

    fn with_clock(clock: Clock) -> Listener {
        let (read, app) = sized_pipe(16 * 1024).unwrap();
        Listener {
            player: AppPlayer::new(AppSound::start_with(read, clock).unwrap()),
            app: Some(app),
            outlet: Pretend::new(),
            settings: Settings {
                volume: 100,
                loud_ok: true,
                ..Settings::default()
            },
            output: AudioOutput::Wired,
            speaker: false,
            pcm: None,
            loaded: None,
        }
    }

    fn tick(&mut self, now: Instant) {
        let start = self.player.waiting().then(|| Ok(self.pcm.clone()));
        let output = Output {
            output: &self.output,
            speaker: self.speaker,
            volume: self.settings.volume,
            settings: &self.settings,
            start,
            loaded: &mut self.loaded,
            outlet: &self.outlet,
            log: &self.outlet.log,
        };
        self.player.tick(now, output).unwrap();
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&Listener) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(self) {
            assert!(Instant::now() < end, "{what}");
            self.tick(Instant::now());
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Has the app write, without waiting for it.
    fn write(&self, bytes: Vec<u8>) -> Receiver<Option<ErrorKind>> {
        writer(self.app.as_ref().unwrap().try_clone().unwrap(), bytes)
    }

    /// Has the app write `frames` numbered frames as fast as it can.
    fn count_up(&self, frames: usize) {
        let mut app = self.app.as_ref().unwrap().try_clone().unwrap();
        let gate = Arc::clone(&self.outlet.gate);
        thread::spawn(move || {
            for first in (0..frames).step_by(64) {
                let part = numbered(first..frames.min(first + 64));
                if app.write_all(&part).is_err() {
                    break;
                }
                let count = part.len() / FRAME;
                gate.written.fetch_add(count, Ordering::Relaxed);
            }
        });
    }

    /// All that the first sink took is numbered from 0, with nothing lost,
    /// repeated or put between.
    fn assert_whole(&self, frames: usize) {
        let opened = self.outlet.opened.lock().unwrap();
        let heard = &opened[0].frames;
        let wrong = heard.iter().enumerate().find(|(n, f)| place(f) != *n);
        assert_eq!(wrong, None, "of {} frames", heard.len());
        assert_eq!(heard.len(), frames);
    }

    /// The app writes this and ends. All that its sink was given.
    fn hear(&mut self, bytes: Vec<u8>) -> Vec<[f64; 2]> {
        self.write(bytes);
        self.app = None;
        self.until("nothing reaches the sink", |l| {
            l.frames(0) > 0 && l.player.stream.is_none()
        });
        assert_eq!(self.outlet.opened.lock().unwrap().len(), 1);
        std::mem::take(&mut self.outlet.opened.lock().unwrap()[0].frames)
    }

    /// How many frames the sink opened as number `sink` has taken.
    fn frames(&self, sink: usize) -> usize {
        let opened = self.outlet.opened.lock().unwrap();
        opened.get(sink).map_or(0, |sink| sink.frames.len())
    }
}

/// Frames of a sine, the same on both sides. `peak` is a part of full scale.
fn sine(hertz: f64, peak: f64, frames: usize) -> Vec<u8> {
    let value = |n: usize| {
        let turns = n as f64 * hertz / 44_100.0;
        (turns * std::f64::consts::TAU).sin() * peak * 32_767.0
    };
    (0..frames)
        .flat_map(|n| level(value(n) as i16, 1))
        .collect()
}

/// `frames` frames with a value for each side.
fn sides(left: i16, right: i16, frames: usize) -> Vec<u8> {
    [left.to_le_bytes(), right.to_le_bytes()]
        .concat()
        .repeat(frames)
}

/// Frames that each say which they are: the left side counts in 32768s.
fn numbered(frames: std::ops::Range<usize>) -> Vec<u8> {
    let side = |n: usize| (n as i16).to_le_bytes();
    frames
        .flat_map(|n| [side(n >> 15), side(n & 0x7fff)].concat())
        .collect()
}

/// Which frame of `numbered` this is.
fn place([left, right]: &[f64; 2]) -> usize {
    let side = |value: &f64| (value * 32_768.0).round() as usize;
    side(left) << 15 | side(right)
}

fn milliseconds(frames: usize) -> usize {
    frames * 1000 / RATE as usize
}

fn loudness(frames: &[[f64; 2]]) -> f64 {
    let sum: f64 = frames.iter().map(|[left, _]| left * left).sum();
    (sum / frames.len() as f64).sqrt()
}

fn peak(frames: &[[f64; 2]]) -> f64 {
    let sides = frames.iter().flatten();
    sides.fold(0.0, |peak, side| side.abs().max(peak))
}

#[track_caller]
fn assert_near(got: [f64; 2], want: [f64; 2]) {
    let near = |side: usize| (got[side] - want[side]).abs() < 1e-4;
    assert!(near(0) && near(1), "{got:?}, not {want:?}");
}

const HALF: i16 = 16_384;

#[test]
fn a_tone_reaches_the_sink() {
    let tone = sine(440.0, 0.5, 20_000);
    let heard = Listener::new().hear(tone.clone());
    assert_eq!(heard.len(), 20_000);
    for (got, sent) in heard.iter().zip(tone.as_chunks::<4>().0) {
        let sent = f64::from(i16::from_le_bytes([sent[0], sent[1]])) / 32_768.0;
        assert_near(*got, [sent, sent]);
    }
}

#[test]
fn volume_and_balance_apply() {
    let mut listener = Listener::new();
    listener.settings.volume = 50;
    listener.settings.balance = 6;
    listener.write(level(HALF, 20_000));
    listener.until("nothing reaches the sink", |l| l.frames(0) > 0);
    listener.settings.volume = 20;
    listener.settings.balance = -6;
    listener.tick(Instant::now());
    let heard = listener.hear(level(HALF, 20_000));
    let (lower, loud) = (10f64.powf(-6.0 / 20.0), 0.5 * volume_gain(50));
    // From the very first sample.
    assert_near(heard[0], [loud * lower, loud]);
    let low = 0.5 * volume_gain(20);
    assert_near(heard[heard.len() - 1], [low, low * lower]);

    // After music with a gain of its own, it fades in as other music would.
    let mut listener = Listener::new();
    listener.loaded = Some((ReplayGainMode::Track, None));
    let heard = listener.hear(level(HALF, 10_000));
    assert!(heard[0][0] < 0.001, "a jump to {:?}", heard[0]);
    assert_eq!(listener.loaded, Some((ReplayGainMode::Off, None)));
}

#[test]
fn the_volume_limit_is_kept() {
    let mut listener = Listener::new();
    listener.settings.loud_ok = false;
    let limit = 0.5 * volume_gain(listener.settings.wired_volume_limit());
    assert!(limit < 0.4, "no limit to test");
    listener.write(level(HALF, 20_000));
    listener.until("nothing reaches the sink", |l| l.frames(0) > 0);
    // Headphones that hold their own volume get full sound, but this is still
    // the jack.
    listener.output = AudioOutput::Bluetooth("01:02:03:04:05:06".into());
    listener.tick(Instant::now());
    let heard = listener.hear(level(HALF, 20_000));
    assert_near(heard[0], [limit, limit]);
    assert!(peak(&heard) < limit + 1e-4, "{} is too loud", peak(&heard));
}

#[test]
fn the_equaliser_applies() {
    let band = |gain_db| EqBand {
        frequency_hz: 1000.0,
        gain_db,
        ..EqBand::default()
    };
    let heard = |peak, bands: Vec<EqBand>| {
        let mut listener = Listener::new();
        listener.settings.eq_enabled = !bands.is_empty();
        listener.settings.eq_bands = bands;
        listener.hear(sine(1000.0, peak, 40_000))
    };
    // The start, where a filter settles, is left out.
    let loud = |heard: Vec<[f64; 2]>| loudness(&heard[10_000..30_000]);
    let (flat, cut) = (
        loud(heard(0.5, vec![])),
        loud(heard(0.5, vec![band(-12.0)])),
    );
    let db = 20.0 * (cut / flat).log10();
    assert!((db + 12.0).abs() < 0.5, "{db} dB");
    // The limiter that music gets with it.
    let boosted = peak(&heard(0.9, vec![band(12.0)]));
    assert!((0.9..0.99).contains(&boosted), "a peak of {boosted}");

    let mut listener = Listener::new();
    listener.settings.eq_profile_on = true;
    listener.settings.eq_profile = Some(EqProfile {
        name: "Test".into(),
        preamp_db: -6.0,
        bands: vec![band(-12.0)],
    });
    // A band at 1000 Hz leaves a steady level alone.
    let heard = listener.hear(level(HALF, 40_000));
    let want = 0.5 * 10f64.powf(-6.0 / 20.0);
    assert_near(heard[20_000], [want, want]);
}

#[test]
fn the_speaker_gets_mono() {
    let mut listener = Listener::new();
    listener.speaker = true;
    listener.settings.balance = 6;
    let heard = listener.hear(sides(HALF, 0, 10_000));
    assert!(listener.outlet.opened.lock().unwrap()[0].spec.speaker);
    for got in heard {
        assert_near(got, [0.25, 0.25]);
    }
}

#[test]
fn bluetooth_uses_its_own_rate() {
    let mut listener = Listener::new();
    listener.output = AudioOutput::Bluetooth("01:02:03:04:05:06".into());
    listener.pcm = Some(BluetoothPcm {
        object: "/org/bluealsa/hci0/dev_01_02_03_04_05_06/a2dp".into(),
        device: "/org/bluez/hci0/dev_01_02_03_04_05_06".into(),
        transport: "A2DP-source".into(),
        mode: "sink".into(),
        codec: Some("SBC".into()),
        format: Some(0x8210),
        rate: Some(48_000),
        channels: Some(2),
        transport_generation: 7,
        ..BluetoothPcm::default()
    });
    let heard = listener.hear(level(HALF, 44_100));
    let opened = listener.outlet.opened.lock().unwrap();
    let spec = &opened[0].spec;
    assert_eq!((spec.rate, spec.format), (48_000, PcmFormat::S16LE));
    assert_eq!(spec.output, listener.output);
    // One second is still one second.
    assert!((47_900..48_100).contains(&heard.len()), "{}", heard.len());
    assert_near(heard[24_000], [0.5, 0.5]);
}

#[test]
fn quiet_drops_what_waits() {
    let mut listener = Listener::new();
    listener.outlet.slow.store(true, Ordering::Relaxed);
    listener.write(level(HALF, 100_000));
    listener.until("nothing reaches the sink", |l| l.frames(0) > 10);
    listener.player.quiet(Instant::now());
    listener.until("the sink is still open", |l| {
        l.outlet.opened.lock().unwrap()[0].closed
    });
    let before = listener.frames(0);
    assert!(before < 20_000, "{before} frames were played");
    listener.outlet.slow.store(false, Ordering::Relaxed);
    // Without a key, nothing more is played.
    for _ in 0..20 {
        listener.tick(Instant::now());
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(listener.outlet.asked(), 1);

    // An app that has stopped, as it was told to.
    let mut listener = Listener::new();
    listener.outlet.slow.store(true, Ordering::Relaxed);
    let written = listener.write(level(HALF, 12_000));
    listener.until("nothing reaches the sink", |l| l.frames(0) > 10);
    listener.player.quiet(Instant::now());
    // All of it is read and thrown away before the key.
    assert_eq!(written.recv_timeout(LIMIT), Ok(None));
    listener.player.quiet(Instant::now());
    listener.outlet.slow.store(false, Ordering::Relaxed);
    listener.player.key();
    listener.write(level(-HALF, 10_000));
    listener.app = None;
    listener.until("no sound after the key", |l| {
        l.frames(1) > 0 && l.player.stream.is_none()
    });
    let opened = listener.outlet.opened.lock().unwrap();
    let old = opened[1].frames.iter().filter(|frame| frame[0] > 0.0);
    assert_eq!(old.count(), 0, "old sound came after the key");
}

#[test]
fn the_music_hears_nothing_of_it() {
    let mut listener = Listener::new();
    let music = listener.outlet.playback(8).unwrap();
    // Levels are measured only once they were asked for.
    let _ = music.heard();
    assert_eq!(listener.hear(level(HALF, 20_000)).len(), 20_000);
    assert!(music.events.try_recv().is_err());
    assert_eq!(music.audio_state()["state"], "stopped");
    assert_eq!(music.heard().unwrap_or_default(), Default::default());
}

#[test]
fn a_silent_app_keeps_no_output() {
    let mut listener = Listener::new();
    listener.tick(Instant::now());
    assert!(listener.player.playback.is_none());
    listener.hear(level(HALF, 10_000));
    let ended = listener.player.ended.unwrap();
    listener.tick(ended + KEPT - Duration::from_millis(1));
    assert!(listener.player.playback.is_some());
    listener.tick(ended + KEPT);
    assert!(listener.player.playback.is_none());
    assert!(listener.outlet.opened.lock().unwrap()[0].closed);
}

/// How many frames the sound device takes at once.
const PERIOD: usize = 1024;

#[test]
fn at_most_350_ms_wait_before_the_sink() {
    let mut listener = Listener::new();
    let gate = Arc::clone(&listener.outlet.gate);
    gate.close();
    listener.count_up(4 * RATE as usize);
    // The sink takes sound no faster than it is played. A machine that is busy
    // makes it slower, which only lets more wait: what is counted is sound that
    // the app has written and the sink has not had, not time.
    for _ in 0..60 {
        gate.allow(PERIOD);
        listener.tick(Instant::now());
        thread::sleep(Duration::from_micros(23_220));
    }
    let waited = milliseconds(gate.waited.load(Ordering::Relaxed));
    gate.open();
    listener.app = None;
    listener.until("the rest is not heard", |l| {
        l.frames(0) > 0 && l.player.stream.is_none()
    });
    listener.assert_whole(4 * RATE as usize);
    assert!(waited <= 350, "{waited} ms waited before the sink");
}

#[test]
fn a_short_sound_is_heard_at_once() {
    /// 50 ms.
    const SHORT: usize = 2205;
    // A busy machine can make one try late, so the best of several counts. That
    // the sound is heard at all does not depend on time: this clock stands
    // still, so that no gap ever ends the stream.
    let mut best = LIMIT;
    for _ in 0..20 {
        let start = Instant::now();
        let mut listener = Listener::with_clock(Arc::new(move || start));
        listener.count_up(SHORT);
        listener.until("the sound waits for the end of its stream", |l| {
            l.frames(0) >= SHORT
        });
        best = best.min(start.elapsed());
        assert!(listener.player.stream.is_some());
        listener.assert_whole(SHORT);
        if best <= Duration::from_millis(350) {
            return;
        }
    }
    panic!("heard after {best:?} at best");
}

#[test]
fn the_sound_does_not_stutter() {
    /// How late the decoder is, in frames: one block of music, which is four of
    /// an app's, and one period of the sound device. 116 ms.
    const LATE: usize = 4096 + PERIOD;
    let mut listener = Listener::new();
    let gate = Arc::clone(&listener.outlet.gate);
    gate.close();
    listener.count_up(2 * RATE as usize);
    for round in 0..7 {
        let taken = round * LATE;
        // It has caught up. Only then is it late again, however long that takes.
        listener.until("too little can wait for a late decoder", |l| {
            let decoded = l.outlet.log.metric("ffmpeg_frames_decoded") as usize;
            decoded >= taken + LATE
        });
        let playback = listener.player.playback.as_ref().unwrap();
        let late = playback.stall_decoder();
        gate.allow(LATE);
        wait_for("the sink ran dry", || listener.frames(0) == taken + LATE);
        drop(late);
    }
    gate.open();
    listener.app = None;
    listener.until("the rest is not heard", |l| l.player.stream.is_none());
    listener.assert_whole(2 * RATE as usize);
}

/// A WAV header for S16LE, or for as many bits as said.
fn wav(rate: u32, channels: u16, bits: u16, length: u32) -> Vec<u8> {
    let frame = channels * bits / 8;
    let mut header = header();
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&(rate * u32::from(frame)).to_le_bytes());
    header[32..34].copy_from_slice(&frame.to_le_bytes());
    header[34..36].copy_from_slice(&bits.to_le_bytes());
    header[40..].copy_from_slice(&length.to_le_bytes());
    header
}

/// A pipe that holds all of `bytes` and then ends.
fn filled(bytes: &[u8]) -> PipeReader {
    let (read, mut write) = sized_pipe(1 << 20).unwrap();
    write.write_all(bytes).unwrap();
    read
}

fn at_48000() -> (OutputSpec, DspConfig, Cancel) {
    let format = PcmFormat::S16LE;
    let spec = OutputSpec {
        rate: 48_000,
        format,
    };
    (spec, DspConfig::with_volume(100), Cancel::new().unwrap())
}

fn mp3() -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read(root.join("assets/fixtures/tone.mp3")).unwrap()
}

#[test]
fn only_our_wav_header_is_taken() {
    let open = |bytes: &[u8]| {
        let (spec, dsp, cancel) = at_48000();
        let pipe = filled(bytes);
        Decoder::open_app_stream(pipe.as_fd(), spec, dsp, cancel).map(drop)
    };
    let sound = numbered(0..20_000);
    assert_eq!(open(&[header(), sound.clone()].concat()), Ok(()));
    for (what, header) in [
        ("a rate", wav(48_000, 2, 16, u32::MAX)),
        ("one side", wav(44_100, 1, 16, u32::MAX)),
        ("24 bits", wav(44_100, 2, 24, u32::MAX)),
        ("a length", wav(44_100, 2, 16, 80_000)),
        ("an MP3", mp3()),
        ("nothing", Vec::new()),
        ("half a header", header()[..20].to_vec()),
    ] {
        let bytes = [header, sound.clone()].concat();
        assert!(open(&bytes).is_err(), "{what} was taken");
    }
    assert!(open(&[]).is_err());
}

#[test]
fn radio_and_music_buffer_as_before() {
    // How much is read to open a stream, how large each of its blocks is, and
    // how much has been read after 32. The pipe is full before that starts,
    // so all of this is the same each time.
    let buffers = |bytes: &[u8]| {
        let (spec, dsp, cancel) = at_48000();
        let mut pipe = filled(bytes);
        let mut decoder = Decoder::open_stream(pipe.as_fd(), spec, dsp, cancel).unwrap();
        let opened = decoder.metadata.io_bytes as usize;
        let block = |_| decoder.read().unwrap().unwrap().frames;
        let blocks: Vec<u64> = (0..32).map(block).collect();
        drop(decoder);
        let mut rest = Vec::new();
        pipe.read_to_end(&mut rest).unwrap();
        (opened, blocks, bytes.len() - rest.len())
    };
    // The tuner's, as arecord sends it, and a station's.
    let tuner = [wav(48_000, 2, 16, u32::MAX), numbered(0..200_000)].concat();
    assert_eq!(buffers(&tuner), (294_912, vec![4096; 32], 557_056));
    let station = mp3().repeat(25);
    assert_eq!(buffers(&station), (32_768, vec![4096; 32], 65_536));

    // Music: nine blocks are decoded before the sink takes anything. One is being
    // written, seven wait beside the word that there is no cover, and one is in
    // the decoder's hand.
    let outlet = Pretend::new();
    outlet.gate.close();
    let song = outlet.folder.0.join("song.wav");
    let length = 4 * 100_000;
    let bytes = [wav(44_100, 2, 16, length), numbered(0..100_000)].concat();
    fs::write(&song, bytes).unwrap();
    let mut music = outlet.playback(crate::playback::QUEUE).unwrap();
    let request = LoadRequest {
        track: Track {
            source_id: "internal".into(),
            path: song,
            ..Track::default()
        },
        music_root: outlet.folder.0.clone(),
        entry_id: QueueEntryId(1),
        queue: Vec::new(),
        queue_entry_ids: Vec::new(),
        position: 0,
        spec: wired_spec(),
        generation: 1,
        dsp: DspConfig::with_volume(100),
        gapless_enabled: false,
        id: 1,
        fade_in: false,
    };
    music.load_with_gapless(request).unwrap();
    let decoded = || outlet.log.metric("ffmpeg_frames_decoded") as usize;
    wait_for("fewer blocks wait", || decoded() >= 9 * 4096);
    thread::sleep(10 * MOMENT);
    assert_eq!(decoded(), 9 * 4096);
    outlet.gate.open();
}

/// Has the test app, which plays a tone, installed as Clock in this folder.
fn install_clock(root: &Folder) {
    let test = std::env::current_exe().unwrap();
    let program = test.ancestors().nth(2).unwrap().join("mogrix-testapp");
    assert!(program.is_file(), "not built: {}", program.display());
    let release = root.0.join("clock/1.0-00000000");
    fs::create_dir_all(release.join("bin")).unwrap();
    let manifest = serde_json::json!({
        "schema": 1, "id": "clock", "name": "Clock", "version": "1.0",
        "build": "00000000", "abi": 1, "arch": std::env::consts::ARCH,
        "exec": "bin/run", "payload_size": 1,
        "payload_sha256": "0".repeat(64), "sound": true,
    });
    fs::write(release.join("app.json"), manifest.to_string()).unwrap();
    let run = release.join("bin/run");
    let script = format!("#!/bin/sh\nexec '{}' sound\n", program.display());
    let _starting = starting();
    fs::write(&run, script).unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
    symlink("1.0-00000000", root.0.join("clock/current")).unwrap();
}

#[test]
fn a_sink_that_cannot_open_sends_quiet_and_says_so() {
    let (root, outlet) = (Folder::new(), Pretend::new());
    install_clock(&root);
    outlet.broken.store(true, Ordering::Relaxed);
    let mut apps = AppManager::new(root.0.clone(), None);
    let (mut ui, mut m) = (Ui::default(), AppModel::default());
    m.screen = Screen::Apps;
    {
        let _starting = starting();
        let launch = AppsRequest::Launch("clock".into());
        apps.request(&mut ui, &mut m, launch, Instant::now(), &outlet.log);
    }
    let mut loaded = None;
    // How often there was something to say, by the end.
    let mut said = 0;
    let mut pass = |apps: &mut AppManager, ui: &mut Ui, m: &mut AppModel| {
        let now = Instant::now();
        apps.pass(ui, m, now, None, &outlet.log);
        let output = Output {
            output: &m.output,
            speaker: false,
            volume: 50,
            settings: &m.settings,
            start: apps.sound_waits().then_some(Ok(None)),
            loaded: &mut loaded,
            outlet: &outlet,
            log: &outlet.log,
        };
        said += usize::from(apps.play(ui, output, now));
        thread::sleep(Duration::from_millis(1));
        said
    };
    let messages = || fs::read_to_string(root.0.join("state/clock/messages")).unwrap_or_default();
    let quiets = || messages().lines().filter(|line| *line == "QUIET").count();

    for round in 1..=2 {
        let end = Instant::now() + LIMIT;
        while quiets() < round || !ui.apps.has_frame {
            pass(&mut apps, &mut ui, &mut m);
            assert!(Instant::now() < end, "no QUIET: nothing reaches the sink");
        }
        assert_eq!(ui.notice, "Clock has no sound: no such device");
        ui.notice.clear();
        // The app plays on, and that is the end of it.
        for _ in 0..50 {
            assert_eq!(pass(&mut apps, &mut ui, &mut m), round);
        }
        assert_eq!((outlet.asked(), quiets()), (round, round));
        assert_eq!(ui.notice, "");
        // The next key lets it try again.
        for input in [NormalizedInput::Press, NormalizedInput::Release] {
            let input = input(PhysicalControl::Select);
            let (now, mut active) = (Instant::now(), Instant::now());
            apps.button(&ui, &m, input, now, &mut active, &mut || ());
        }
    }
}

/// Until neither thread of a `Playback` owes a heartbeat, and it stays so: a
/// decoder that waits for work owes none for a moment before it ends.
fn until_nothing_owed(log: &Observer) {
    let owed = || ["audio", "playback"].map(|worker| (worker, log.owes(worker)));
    let end = Instant::now() + LIMIT / 2;
    let mut clear = None;
    loop {
        if owed().iter().any(|(_, owed)| *owed) {
            clear = None;
        } else if clear.get_or_insert_with(Instant::now).elapsed() >= 10 * MOMENT {
            return;
        }
        assert!(Instant::now() < end, "still owed: {:?}", owed());
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn an_apps_player_that_closed_owes_nothing() {
    let mut listener = Listener::new();
    let log = listener.outlet.log.clone();
    listener.write(level(HALF, 5_000));
    listener.until("no sound", |l| l.frames(0) > 0);
    assert!(log.owes("audio"), "it was never watched");
    // Silent for `KEPT`, and closed.
    listener.until("not closed", |l| l.player.playback.is_none());
    until_nothing_owed(&log);
    // The next sound is watched as the first was.
    listener.write(level(HALF, 5_000));
    listener.until("no second sound", |l| l.frames(1) > 0);
    assert!(log.owes("audio"), "the second player is not watched");
}

#[test]
fn an_app_that_dies_owes_nothing() {
    let mut listener = Listener::new();
    let log = listener.outlet.log.clone();
    listener.outlet.slow.store(true, Ordering::Relaxed);
    listener.write(level(HALF, 20_000));
    listener.until("no sound", |l| l.frames(0) > 0);
    assert!(listener.player.stream.is_some(), "the sound is over");
    assert!(log.owes("audio"), "it was never watched");
    drop(listener);
    until_nothing_owed(&log);
}
