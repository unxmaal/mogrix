//! The feeder between an app's sound pipe and the decoder's stream (mogrix).
//! Real pipes, an injected clock, no sound device.
use super::{AppSound, Clock};
use mogrix_apphost::sys::sized_pipe;
use std::{
    io::{ErrorKind, PipeReader, PipeWriter, Read, Write},
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError},
        Arc, Mutex,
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
