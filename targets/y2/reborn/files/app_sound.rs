//! An app's sound, from its pipe to a stream the decoder reads (mogrix).
//!
//! A thread moves the sound, so that nothing here makes the main loop wait. It
//! sleeps in poll(2) until there is something to move.
use crate::eq_files::LoadedDsp;
use crate::playback::Playback;
use reborn_audio::SinkSpec;
use reborn_core::{AudioOutput, BluetoothPcm, Settings};
use reborn_observability::Observer;
use reborn_platform::bluetooth_wait as poll;
use std::{
    io::{self, ErrorKind, PipeReader, PipeWriter, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// S16LE, stereo.
const FRAME: usize = 4;
const RATE: u32 = 44_100;
/// The most read from the app at once, and so the most that waits here.
const CHUNK: usize = 4096;
/// What the stream's pipe holds: one page, the least there is.
const STREAM_PIPE: i32 = 4096;
/// The most reads without letting the lock go. More than the app's pipe holds.
const READS: usize = 16;
/// A stream with no data for this long ends.
const GAP: Duration = Duration::from_secs(2);
/// How long after a sound the app can still be heard.
const HEARD: Duration = Duration::from_secs(30);
/// No time limit: poll is given the longest it takes.
const FOREVER: Duration = Duration::MAX;

/// Tells the time.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// What the thread is to sleep for, besides being woken.
struct Wait {
    /// -1 for nothing.
    file: RawFd,
    write: bool,
    limit: Duration,
}

/// All that is held, under one lock. Nothing done while it is held waits.
struct Core {
    /// The app's pipe, which does not block. `None` once the app is gone.
    app: Option<PipeReader>,
    /// The stream under way. Writing to it does not block.
    stream: Option<PipeWriter>,
    /// Whole frames, not yet handed on.
    pending: Vec<u8>,
    /// The start of a frame whose rest has not come.
    half: Vec<u8>,
    /// What the app writes is thrown away.
    quiet: bool,
    stopped: bool,
    /// When data last came from the app or went to the stream.
    moved: Instant,
    /// When a sound was last handed on.
    heard: Option<Instant>,
}

impl Core {
    /// Reads once from the app, into `pending` which is empty. False if there
    /// was nothing to read.
    fn receive(&mut self, now: Instant) -> bool {
        let Some(app) = self.app.as_mut() else {
            return false;
        };
        let mut bytes = [0; CHUNK];
        let start = self.half.len();
        bytes[..start].copy_from_slice(&self.half);
        match app.read(&mut bytes[start..]) {
            Ok(0) => {}
            Ok(length) => {
                let length = start + length;
                let whole = length - length % FRAME;
                self.half.clear();
                self.half.extend_from_slice(&bytes[whole..length]);
                if !self.quiet {
                    self.pending.extend_from_slice(&bytes[..whole]);
                }
                self.moved = now;
                return true;
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => return false,
            Err(error) if error.kind() == ErrorKind::Interrupted => return true,
            // A pipe that cannot be read is as good as closed.
            Err(_) => {}
        }
        self.app = None;
        false
    }

    /// Moves what can be moved without waiting. `None`: there is no more to do,
    /// ever.
    fn step(&mut self, now: Instant) -> Option<Wait> {
        let wait = |file, write, limit| Some(Wait { file, write, limit });
        let mut reads = 0;
        while !self.stopped {
            if self.pending.is_empty() {
                if reads < READS && self.receive(now) {
                    reads += 1;
                    continue;
                }
                let Some(app) = self.app.as_ref().map(AsRawFd::as_raw_fd) else {
                    // The app is gone and all it sent has been handed on.
                    self.stream = None;
                    return None;
                };
                if reads == READS {
                    // More may be waiting: let others have the lock first.
                    return wait(app, false, Duration::ZERO);
                }
                let mut limit = FOREVER;
                if self.stream.is_some() {
                    let left = GAP.saturating_sub(now.saturating_duration_since(self.moved));
                    if left.is_zero() {
                        self.stream = None;
                    } else {
                        limit = left;
                    }
                }
                return wait(app, false, limit);
            }
            // No stream has been taken: the app is left to block.
            let Some(stream) = self.stream.as_mut() else {
                return wait(-1, false, FOREVER);
            };
            match stream.write(&self.pending) {
                Ok(length) => {
                    if self.pending.drain(..length).any(|byte| byte != 0) {
                        self.heard = Some(now);
                    }
                    self.moved = now;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    return wait(stream.as_raw_fd(), true, FOREVER);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                // Its reader has gone. What is pending is for the next one.
                Err(_) => self.stream = None,
            }
        }
        None
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.app = None;
        self.stream = None;
        self.pending.clear();
    }
}

struct Shared {
    core: Mutex<Core>,
    /// Written to end the thread's sleep. Neither end blocks.
    waker: UnixStream,
    woken: UnixStream,
    clock: Clock,
}

impl Shared {
    fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        // A full socket holds a wake already.
        let _ = (&self.waker).write(&[0]);
    }

    /// The thread's work.
    fn feed(&self) {
        loop {
            let step = self.core().step((self.clock)());
            let Some(wait) = step else {
                break;
            };
            let woken = self.woken.as_raw_fd();
            if poll(wait.file, !wait.write, wait.write, woken, wait.limit).is_err() {
                break;
            }
            // Before the next look, so that no later wake is lost.
            while matches!((&self.woken).read(&mut [0; 64]), Ok(length) if length > 0) {}
        }
        self.core().stop();
    }
}

/// One app's sound. Dropping it ends the stream, closes the app's pipe and ends
/// the thread, without waiting for that.
pub(crate) struct AppSound {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
}

impl AppSound {
    /// `pipe` is the one `Session::take_sound` gives, which does not block.
    pub(crate) fn start(pipe: PipeReader) -> io::Result<AppSound> {
        Self::start_with(pipe, Arc::new(Instant::now))
    }

    pub(crate) fn start_with(pipe: PipeReader, clock: Clock) -> io::Result<AppSound> {
        let (waker, woken) = UnixStream::pair()?;
        waker.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        let core = Core {
            app: Some(pipe),
            stream: None,
            pending: Vec::with_capacity(CHUNK),
            half: Vec::with_capacity(FRAME),
            quiet: false,
            stopped: false,
            moved: clock(),
            heard: None,
        };
        let shared = Arc::new(Shared {
            core: Mutex::new(core),
            waker,
            woken,
            clock,
        });
        let feeder = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("app-sound".to_owned())
            .spawn(move || feeder.feed())?;
        Ok(AppSound { shared, thread })
    }

    /// A new stream for `Decoder::open_stream`, once there is sound for one and
    /// none is under way. It begins with a WAV header, reading it blocks, and it
    /// ends after 2 seconds without data, or when the app is gone or told to be
    /// quiet. Until it is taken the app's sound waits.
    pub(crate) fn take_stream(&self) -> io::Result<Option<PipeReader>> {
        let mut core = self.shared.core();
        if core.stream.is_some() || core.pending.is_empty() {
            return Ok(None);
        }
        // A pipe of one page whose writer, not its reader, does not block.
        let (reader, writer) = mogrix_apphost::sys::sized_pipe(STREAM_PIPE)?;
        let reader = PipeReader::from(blocking(reader.into(), true)?);
        let mut writer = PipeWriter::from(blocking(writer.into(), false)?);
        writer.write_all(&wav_header())?;
        core.stream = Some(writer);
        drop(core);
        self.shared.wake();
        Ok(Some(reader))
    }

    /// The app has been told to be quiet: what is waiting, and what it writes
    /// from now until `key`, is thrown away, and the stream ends. What the
    /// stream's pipe holds is still in it: drop the reader to lose that too.
    pub(crate) fn quiet(&self) {
        let now = (self.shared.clock)();
        let mut core = self.shared.core();
        core.quiet = true;
        core.stream = None;
        core.pending.clear();
        for _ in 0..READS {
            if !core.receive(now) {
                break;
            }
        }
        drop(core);
        self.shared.wake();
    }

    /// A KEY has been sent to the app.
    pub(crate) fn key(&self) {
        self.shared.core().quiet = false;
    }

    /// Whether a sample other than zero was handed on in the last 30 seconds.
    pub(crate) fn sounding(&self, now: Instant) -> bool {
        let heard = self.shared.core().heard;
        heard.is_some_and(|at| now.saturating_duration_since(at) < HEARD)
    }

    /// The thread has ended: the app is gone and all it sent has been handed on.
    pub(crate) fn finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Has the thread look again, as after the clock has been set.
    #[cfg(test)]
    fn wake(&self) {
        self.shared.wake();
    }
}

impl Drop for AppSound {
    fn drop(&mut self) {
        self.shared.core().stop();
        self.shared.wake();
    }
}

/// How long after its last sound an app's `Playback` is kept: a Bluetooth output
/// plays its last sound out meanwhile. After that its threads would only wake up
/// for nothing.
const KEPT: Duration = Duration::from_secs(2);

/// Where sound comes out. Tests have one of their own.
pub(crate) trait Outlet {
    fn playback(&self) -> Result<Playback, String>;
    /// The sink of the jack and the speaker, as `AlsaSink::plan` gives it.
    fn plan_wired(&self) -> Result<SinkSpec, String>;
}

/// What `Runtime::load` would play music with now.
pub(crate) struct Output<'a> {
    pub(crate) output: &'a AudioOutput,
    /// `Runtime::speaker_route`.
    pub(crate) speaker: bool,
    /// `Runtime::sink_volume`.
    pub(crate) volume: u8,
    pub(crate) settings: &'a Settings,
    /// The Bluetooth output's PCM, or why nothing can be started. `None`: a
    /// stream that waits is left for the next pass.
    pub(crate) start: Option<Result<Option<BluetoothPcm>, String>>,
    /// `Runtime::loaded_dsp`.
    pub(crate) loaded: &'a mut Option<LoadedDsp>,
    pub(crate) outlet: &'a dyn Outlet,
    pub(crate) log: &'a Observer,
}

/// Plays one app's sound: not yet.
pub(crate) struct AppPlayer {
    sound: AppSound,
    playback: Option<Playback>,
    stream: Option<()>,
    ended: Option<Instant>,
}

impl AppPlayer {
    pub(crate) fn new(sound: AppSound) -> AppPlayer {
        AppPlayer {
            sound,
            playback: None,
            stream: None,
            ended: None,
        }
    }

    pub(crate) fn waiting(&self) -> bool {
        false
    }

    pub(crate) fn key(&self) {
        self.sound.key();
    }

    pub(crate) fn quiet(&mut self, _now: Instant) {
        self.sound.quiet();
    }

    pub(crate) fn tick(&mut self, _now: Instant, _output: Output) -> Result<(), String> {
        Ok(())
    }
}

/// Sets whether reads or writes of `file` block. The call std has for sockets
/// works on any file, and Reborn's crate allows no unsafe code.
fn blocking(file: OwnedFd, block: bool) -> io::Result<OwnedFd> {
    let file = UnixStream::from(file);
    file.set_nonblocking(!block)?;
    Ok(file.into())
}

/// S16LE stereo at 44100 Hz, of no known length.
fn wav_header() -> [u8; 44] {
    let mut header = [0; 44];
    let fields: [&[u8]; 13] = [
        b"RIFF",
        &u32::MAX.to_le_bytes(),
        b"WAVE",
        b"fmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(), // PCM
        &2u16.to_le_bytes(), // channels
        &RATE.to_le_bytes(),
        &(RATE * FRAME as u32).to_le_bytes(),
        &(FRAME as u16).to_le_bytes(),
        &16u16.to_le_bytes(), // bits
        b"data",
        &u32::MAX.to_le_bytes(),
    ];
    for (to, from) in header.iter_mut().zip(fields.into_iter().flatten()) {
        *to = *from;
    }
    header
}

#[cfg(test)]
#[path = "app_sound_tests.rs"]
mod tests;
