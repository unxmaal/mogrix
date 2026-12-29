//! An app's sound, from its pipe to the output (mogrix).
//!
//! `AppSound` turns the pipe into streams for the decoder. Its thread moves the
//! sound, so that nothing there makes the main loop wait, and sleeps in poll(2)
//! until there is something to move. `AppPlayer` plays the streams through a
//! `Playback` of the app's own, so that the music's knows nothing of them.
use crate::eq_files::{dsp_rise_fades, LoadedDsp};
use crate::playback::{LoadRequest, Playback, PlaybackEvent};
use crate::{keeps_bluetooth_sink, keeps_wired_sink, run_sink_reconfiguration};
use reborn_audio::{AlsaSink, SinkSpec};
use reborn_core::{AudioOutput, BluetoothPcm, Event, QueueEntryId, ReplayGainMode};
use reborn_core::{Settings, Track, RADIO_SOURCE};
use reborn_media::DspConfig;
use reborn_observability::Observer;
use reborn_platform::bluetooth_wait as poll;
use std::{
    io::{self, ErrorKind, PipeReader, PipeWriter, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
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
/// How many decoded blocks may wait for an app's sink, each of 1024 frames
/// (23 ms). With the block being written that is 116 to 139 ms, for which the
/// decoder can be late. Two more, and all of 350 ms would wait before the sink.
const QUEUE: usize = 5;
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

/// Whether an app can be heard, asked apart from all else that is its sound.
pub(crate) struct Ear(Arc<Shared>);

impl Ear {
    /// Whether a sample other than zero was handed on in the last 30 seconds.
    pub(crate) fn sounding(&self, now: Instant) -> bool {
        let heard = self.0.core().heard;
        heard.is_some_and(|at| now.saturating_duration_since(at) < HEARD)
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

    /// Whether `take_stream` has a stream to give.
    fn waiting(&self) -> bool {
        let core = self.shared.core();
        core.stream.is_none() && !core.pending.is_empty()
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

    pub(crate) fn ear(&self) -> Ear {
        Ear(Arc::clone(&self.shared))
    }

    /// `Ear::sounding`.
    pub(crate) fn sounding(&self, now: Instant) -> bool {
        self.ear().sounding(now)
    }

    /// The thread has ended: the app is gone and all it sent has been handed on.
    #[allow(dead_code)] // So far only tests ask.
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
/// The longest `silence` waits for the sink, which takes a few milliseconds.
const CLOSE_LIMIT: Duration = Duration::from_millis(100);
/// Longer than any fade-in after a change that plays louder.
const FADED_MS: u64 = 3000;

/// Streams handed to a decoder thread, which finds each by its track's path, as
/// it finds the tuner's.
static OFFERS: Mutex<Vec<(PathBuf, PipeReader)>> = Mutex::new(Vec::new());

fn offers() -> MutexGuard<'static, Vec<(PathBuf, PipeReader)>> {
    OFFERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The app's stream that this track stands for. It is given once.
pub(crate) fn offered(track: &Track) -> Option<PipeReader> {
    let mut offers = offers();
    let at = offers.iter().position(|(path, _)| *path == track.path)?;
    Some(offers.swap_remove(at).1)
}

/// A stream on offer. Dropping it takes the stream back if it is still there.
struct Offer(PathBuf);

impl Offer {
    fn new(stream: PipeReader) -> Offer {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("app-sound:{number}"));
        offers().push((path.clone(), stream));
        Offer(path)
    }

    /// As a station's: live, without a length, a place or a cover.
    fn track(&self) -> Track {
        Track {
            source_id: RADIO_SOURCE.into(),
            path: self.0.clone(),
            ..Track::default()
        }
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        offers().retain(|(path, _)| *path != self.0);
    }
}

/// Where sound comes out. Tests have one of their own.
pub(crate) trait Outlet {
    /// `blocks`: how many decoded blocks may wait for the sink.
    fn playback(&self, blocks: usize) -> Result<Playback, String>;
    /// The sink of the jack and the speaker, as `AlsaSink::plan` gives it.
    fn plan_wired(&self) -> Result<SinkSpec, String>;
}

/// The player's own output.
pub(crate) struct Device<'a> {
    pub(crate) log: &'a Observer,
    /// Reborn's data folder.
    pub(crate) root: &'a Path,
}

impl Outlet for Device<'_> {
    fn playback(&self, blocks: usize) -> Result<Playback, String> {
        Playback::spawn_queued(self.log.clone(), self.root.join("cache"), blocks)
    }

    fn plan_wired(&self) -> Result<SinkSpec, String> {
        let id = self.log.correlation();
        AlsaSink::plan(&AudioOutput::Wired, self.log.clone(), id).map(|(spec, _)| spec)
    }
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

impl Output<'_> {
    /// The software volume, never above the limit on the jack and the speaker.
    fn volume(&self) -> u8 {
        match self.output {
            AudioOutput::Wired => self.volume.min(self.settings.wired_volume_limit()),
            AudioOutput::Bluetooth(_) => self.volume,
        }
    }
}

/// Plays one app's sound. The device is free once this has been dropped, for
/// which that waits as long as a change of track may.
pub(crate) struct AppPlayer {
    sound: AppSound,
    /// There from the first sound until `KEPT` after the last.
    playback: Option<Playback>,
    generation: u64,
    /// The stream that is starting or playing.
    stream: Option<Offer>,
    /// The output it was started for, and whether that is the speaker.
    route: (AudioOutput, bool),
    volume: u8,
    /// A fade-in may be unfinished, which only `playback` can go on with.
    fading: bool,
    /// When the last stream ended.
    ended: Option<Instant>,
}

impl AppPlayer {
    pub(crate) fn new(sound: AppSound) -> AppPlayer {
        AppPlayer {
            sound,
            playback: None,
            generation: 0,
            stream: None,
            route: (AudioOutput::Wired, false),
            volume: 0,
            fading: false,
            ended: None,
        }
    }

    /// Whether `tick` needs `Output::start`.
    pub(crate) fn waiting(&self) -> bool {
        self.stream.is_none() && self.sound.waiting()
    }

    /// Whether the output is being opened, which `tick` has to look after.
    pub(crate) fn starting(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(Playback::has_pending_start)
    }

    /// A KEY has been sent to the app.
    pub(crate) fn key(&self) {
        self.sound.key();
    }

    pub(crate) fn ear(&self) -> Ear {
        self.sound.ear()
    }

    /// `AppSound::sounding`.
    pub(crate) fn sounding(&self, now: Instant) -> bool {
        self.sound.sounding(now)
    }

    /// When a sample other than zero was last handed on.
    pub(crate) fn last_sound(&self) -> Option<Instant> {
        self.sound.shared.core().heard
    }

    /// Whether one ever was.
    #[cfg(test)]
    pub(crate) fn ever_sounded(&self) -> bool {
        self.last_sound().is_some()
    }

    /// Whether the far side ended the Bluetooth stream, and it did not come back.
    pub(crate) fn output_stopped(&self) -> bool {
        let playback = self.playback.as_ref();
        playback.is_some_and(|playback| playback.output_stopped(self.generation))
    }

    #[cfg(test)]
    pub(crate) fn stop_output(&self) {
        let playback = self.playback.as_ref().expect("an output");
        playback.stop_output(self.generation);
    }

    /// `quiet`, and the device is free when this returns, for which it waits as
    /// long as a change of track may.
    pub(crate) fn release(&mut self, now: Instant) -> Result<(), String> {
        self.quiet(now);
        self.close()
    }

    /// `quiet`, with the sink closed on return, as its headphones may be gone.
    /// A device that does not let go is not waited for.
    pub(crate) fn silence(&mut self, now: Instant) {
        self.quiet(now);
        if let Some(playback) = self.playback.as_mut() {
            while playback.events.try_recv().is_ok() {}
            let _ = playback.stop_and_wait_with_timeout(self.generation, CLOSE_LIMIT);
        }
    }

    /// Stops at once: all that waits anywhere is dropped, and so is what the app
    /// writes until the next `key`.
    pub(crate) fn quiet(&mut self, now: Instant) {
        self.stop(now);
        self.sound.quiet();
    }

    fn stop(&mut self, now: Instant) {
        self.stream = None;
        self.ended = Some(now);
        self.generation += 1;
        if let Some(playback) = self.playback.as_mut() {
            playback.stop(self.generation);
        }
    }

    /// The player's part of a pass of the main loop. An error is for the owner,
    /// and `quiet` is to follow it.
    pub(crate) fn tick(&mut self, now: Instant, mut output: Output) -> Result<(), String> {
        self.follow(&output);
        self.news(now)?;
        if let Some(start) = output.start.take() {
            if self.stream.is_none() {
                self.start(start?, output)?;
            }
        }
        let over = self
            .ended
            .is_some_and(|at| now.saturating_duration_since(at) >= KEPT);
        if self.stream.is_none() && over && !self.fading {
            let _ = self.close();
        }
        Ok(())
    }

    /// Volume and balance, as they are now.
    fn follow(&mut self, output: &Output) {
        let Some(playback) = self.playback.as_ref() else {
            return;
        };
        let mut volume = output.volume();
        // Another output's volume, full for headphones that hold their own, must
        // not reach the one that is open.
        let same = self.route.0 == *output.output && self.route.1 == output.speaker;
        if self.stream.is_some() && !same {
            volume = volume.min(self.volume);
        }
        if volume != self.volume {
            self.volume = volume;
            playback.set_volume(volume);
        }
        playback.set_balance(output.settings.balance);
    }

    /// What `playback` has to say. It is told to nobody else.
    fn news(&mut self, now: Instant) -> Result<(), String> {
        let Some(playback) = self.playback.as_mut() else {
            return Ok(());
        };
        playback.poll_start().unwrap_or(Ok(()))?;
        for event in playback.take_events() {
            let PlaybackEvent::Core(event) = event else {
                continue;
            };
            match event {
                Event::TrackStarted { generation } if generation == self.generation => {
                    self.fading |= playback.audio_state()["alsa"]["level_raised"] == true;
                }
                Event::Position { generation, ms } if generation == self.generation => {
                    self.fading &= ms < FADED_MS;
                }
                Event::TrackEnded { generation } if generation == self.generation => {
                    self.stream = None;
                    self.ended = Some(now);
                }
                Event::PlaybackError {
                    generation,
                    message,
                } if generation == self.generation => return Err(message),
                _ => {}
            }
        }
        Ok(())
    }

    /// Starts the stream that waits, as `Runtime::load` starts a song.
    fn start(&mut self, pcm: Option<BluetoothPcm>, output: Output) -> Result<(), String> {
        let Some(stream) = self.sound.take_stream().map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let playback = match &mut self.playback {
            Some(playback) => playback,
            none => none.insert(output.outlet.playback(QUEUE)?),
        };
        let stream = Offer::new(stream);
        let (volume, speaker) = (output.volume(), output.speaker);
        // A song's gain, crossfade and speed are not for apps.
        let eq = output.settings.active_eq();
        let loaded = (ReplayGainMode::Off, eq.clone());
        let fade_in = dsp_rise_fades(output.loaded.as_ref(), &loaded);
        let dsp = DspConfig {
            volume,
            replay_gain: ReplayGainMode::Off,
            eq_enabled: eq.is_some(),
            preamp_db: eq.as_ref().map_or(0.0, |(preamp, _)| *preamp),
            eq_bands: eq.map(|(_, bands)| bands).unwrap_or_default(),
            crossfade_ms: 0,
            speed: 1.0,
        };
        self.generation += 1;
        let (generation, id) = (self.generation, output.log.correlation());
        let track = stream.track();
        // Before the sink opens, which may take both into the DAC.
        playback.set_balance(output.settings.balance);
        run_sink_reconfiguration(
            playback,
            generation,
            |kept| {
                match &pcm {
                    Some(pcm) => keeps_bluetooth_sink(kept, output.output, pcm),
                    None => keeps_wired_sink(kept, output.output) && kept.speaker == speaker,
                }
                .then(|| kept.clone())
            },
            || {
                let spec = match &pcm {
                    Some(pcm) => {
                        AlsaSink::plan_bluetooth(output.output, pcm, output.log.clone(), id)?.0
                    }
                    None => output.outlet.plan_wired()?,
                };
                Ok(SinkSpec { speaker, ..spec })
            },
            |playback, spec| {
                playback.begin_start_with_gapless(LoadRequest {
                    track,
                    music_root: PathBuf::new(),
                    entry_id: QueueEntryId(0),
                    queue: Vec::new(),
                    queue_entry_ids: Vec::new(),
                    position: 0,
                    spec,
                    generation,
                    dsp,
                    gapless_enabled: false,
                    id,
                    fade_in,
                })
            },
        )?;
        *output.loaded = Some(loaded);
        self.stream = Some(stream);
        self.route = (output.output.clone(), speaker);
        self.volume = volume;
        self.fading |= fade_in;
        Ok(())
    }

    /// Ends the threads and frees the device.
    fn close(&mut self) -> Result<(), String> {
        let Some(mut playback) = self.playback.take() else {
            return Ok(());
        };
        // Its threads must not be waiting for room for their news.
        while playback.events.try_recv().is_ok() {}
        playback.shutdown(self.generation + 1)
    }
}

impl Drop for AppPlayer {
    fn drop(&mut self) {
        let _ = self.close();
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
