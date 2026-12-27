// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Maifee Ul Asad
//
// Author: Maifee Ul Asad

//! Getting the mixer's samples to a speaker.
//!
//! [`mua_audio`] renders into a buffer and deliberately stops there — it is
//! pure, real-time safe, and forbids `unsafe`. Something has to hand that
//! buffer to the operating system, and that something cannot be any of those
//! things. **This crate is that boundary**, and it is the only place in the
//! audio repository where `unsafe` is allowed.
//!
//! ```no_run
//! use mua_audio::{Mixer, Sound};
//! use mua_audio_out::AudioPlayer;
//!
//! let player = AudioPlayer::start(48_000)?;
//! let beep = Sound::from_samples(48_000, vec![0.0; 4800]);
//! player.with_mixer(|mixer| {
//!     mixer.play(&beep);
//! });
//! # Ok::<(), mua_audio_out::OutputError>(())
//! ```
//!
//! # When there is no sound card
//!
//! [`AudioPlayer::start`] fails with [`OutputError::Unavailable`], and a game
//! should carry on silently rather than refusing to run. There is a
//! [`AudioPlayer::start_silent`] for exactly that fallback, and for tests and
//! headless machines — it runs the mixer on a clock and throws the samples
//! away, so timing-dependent game logic behaves the same with and without a
//! device.

mod alsa;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mua_audio::Mixer;

/// Why audio output could not start, or stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutputError {
    /// No usable audio device or library.
    ///
    /// Expected on a headless machine, in a container, and over SSH. A game
    /// should fall back to silence, not exit.
    Unavailable {
        /// What was missing.
        detail: String,
    },
    /// The device was there and failed.
    Device {
        /// What the driver said.
        detail: String,
    },
}

impl std::fmt::Display for OutputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable { detail } => write!(f, "no audio output: {detail}"),
            Self::Device { detail } => write!(f, "audio device failed: {detail}"),
        }
    }
}

impl std::error::Error for OutputError {}

/// How many frames are rendered per write.
///
/// 1024 frames at 48 kHz is about 21 ms. Smaller means lower latency and more
/// wake-ups; larger means a stall has to last longer before it is audible. This
/// is the usual compromise and is exposed so a game can change it.
pub const DEFAULT_FRAMES_PER_WRITE: usize = 1024;

/// Stereo, because [`mua_audio::Mixer`] renders interleaved stereo.
const CHANNELS: u32 = 2;

/// A running audio thread with a mixer on it.
///
/// # The lock, honestly
///
/// The mixer lives behind a `Mutex` and the audio thread holds it while
/// rendering one buffer — about a millisecond of work for a few dozen voices.
/// A game thread calling [`AudioPlayer::with_mixer`] may therefore block for
/// that long.
///
/// A lock-free command queue would avoid it, and is the right answer when
/// voice counts get high enough to matter. This is the honest simple version:
/// one lock, held briefly, documented — rather than a queue whose failure mode
/// is a command silently dropped.
pub struct AudioPlayer {
    mixer: Arc<Mutex<Mixer>>,
    running: Arc<AtomicBool>,
    frames_rendered: Arc<AtomicU64>,
    sample_rate: u32,
    silent: bool,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AudioPlayer {
    /// Opens the default device and starts rendering.
    ///
    /// # Errors
    ///
    /// [`OutputError::Unavailable`] when there is no device or no `libasound`.
    pub fn start(sample_rate: u32) -> Result<Self, OutputError> {
        Self::start_with(sample_rate, DEFAULT_FRAMES_PER_WRITE)
    }

    /// Opens the default device with a specific buffer size.
    ///
    /// # Errors
    ///
    /// [`OutputError::Unavailable`] when there is no device or no `libasound`.
    pub fn start_with(sample_rate: u32, frames_per_write: usize) -> Result<Self, OutputError> {
        let frames = frames_per_write.clamp(64, 1 << 16);
        // Twice the write size of latency: enough for the device to stay fed
        // while a buffer is being rendered, and not so much that a sound
        // effect lags behind what caused it.
        let latency_us = (frames as u64 * 2 * 1_000_000 / u64::from(sample_rate.max(1))) as u32;
        let mut device = alsa::Alsa::open(sample_rate, CHANNELS, latency_us)?;
        device.prepare()?;

        let mixer = Arc::new(Mutex::new(Mixer::new(sample_rate)));
        let running = Arc::new(AtomicBool::new(true));
        let frames_rendered = Arc::new(AtomicU64::new(0));

        let thread = {
            let mixer = Arc::clone(&mixer);
            let running = Arc::clone(&running);
            let rendered = Arc::clone(&frames_rendered);
            std::thread::Builder::new()
                .name("mua-audio".to_owned())
                .spawn(move || {
                    let mut buffer = vec![0.0_f32; frames * CHANNELS as usize];
                    while running.load(Ordering::Relaxed) {
                        {
                            let mut mixer =
                                mixer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            mixer.render(&mut buffer);
                        }
                        if device.write(&buffer).is_err() {
                            // A device that has gone away — unplugged, or the
                            // session took it — ends the thread rather than
                            // spinning on an error forever. The game keeps
                            // running, silently.
                            break;
                        }
                        rendered.fetch_add(frames as u64, Ordering::Relaxed);
                    }
                    device.drain();
                })
                .map_err(|e| OutputError::Unavailable {
                    detail: format!("could not start the audio thread: {e}"),
                })?
        };

        Ok(Self {
            mixer,
            running,
            frames_rendered,
            sample_rate,
            silent: false,
            thread: Some(thread),
        })
    }

    /// Runs the mixer on a clock with no device.
    ///
    /// For a machine with no sound card, for tests, and for headless CI. The
    /// mixer advances at real time, so voices start and finish when they would
    /// have — game logic that waits on [`mua_audio::Mixer::is_playing`]
    /// behaves identically with and without a speaker.
    #[must_use]
    pub fn start_silent(sample_rate: u32) -> Self {
        let frames = DEFAULT_FRAMES_PER_WRITE;
        let mixer = Arc::new(Mutex::new(Mixer::new(sample_rate)));
        let running = Arc::new(AtomicBool::new(true));
        let frames_rendered = Arc::new(AtomicU64::new(0));

        let thread = {
            let mixer = Arc::clone(&mixer);
            let running = Arc::clone(&running);
            let rendered = Arc::clone(&frames_rendered);
            let rate = sample_rate.max(1);
            std::thread::Builder::new()
                .name("mua-audio-silent".to_owned())
                .spawn(move || {
                    let mut buffer = vec![0.0_f32; frames * CHANNELS as usize];
                    let start = Instant::now();
                    let mut produced = 0_u64;
                    while running.load(Ordering::Relaxed) {
                        {
                            let mut mixer =
                                mixer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            mixer.render(&mut buffer);
                        }
                        produced += frames as u64;
                        rendered.store(produced, Ordering::Relaxed);

                        // Sleep until this buffer's worth of time has actually
                        // passed, measured from the start rather than
                        // accumulated — otherwise every sleep's overshoot adds
                        // up and the silent clock drifts behind real time.
                        let target = Duration::from_micros(produced * 1_000_000 / u64::from(rate));
                        if let Some(remaining) = target.checked_sub(start.elapsed()) {
                            std::thread::sleep(remaining);
                        }
                    }
                })
                .ok()
        };

        Self { mixer, running, frames_rendered, sample_rate, silent: true, thread }
    }

    /// Opens a device, falling back to silence.
    ///
    /// What a game wants: no sound card is not a reason to refuse to start.
    /// The error is returned alongside the player so the caller can say so.
    #[must_use]
    pub fn start_or_silent(sample_rate: u32) -> (Self, Option<OutputError>) {
        match Self::start(sample_rate) {
            Ok(player) => (player, None),
            Err(e) => (Self::start_silent(sample_rate), Some(e)),
        }
    }

    /// `true` when there is no real device behind this player.
    #[must_use]
    pub const fn is_silent(&self) -> bool {
        self.silent
    }

    /// The sample rate the mixer runs at.
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Frames handed to the device so far. Diagnostic.
    #[must_use]
    pub fn frames_rendered(&self) -> u64 {
        self.frames_rendered.load(Ordering::Relaxed)
    }

    /// Runs `f` against the mixer.
    ///
    /// Blocks for as long as the audio thread needs to finish the buffer it is
    /// rendering — see the type's documentation.
    pub fn with_mixer<T>(&self, f: impl FnOnce(&mut Mixer) -> T) -> T {
        let mut mixer = self.mixer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut mixer)
    }

    /// Stops the audio thread and waits for it.
    ///
    /// Called by `Drop` too; this is for a caller that wants to know it
    /// happened before moving on.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mua_audio::Sound;

    fn tone(rate: u32, seconds: f32) -> Sound {
        let count = (rate as f32 * seconds) as usize;
        Sound::from_samples(
            rate,
            (0..count)
                .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.2)
                .collect(),
        )
    }

    #[test]
    fn a_silent_player_still_advances_the_mixer() {
        // Game logic that waits on `is_playing` must behave the same with and
        // without a speaker, or a cutscene that waits for a line of dialogue
        // hangs forever on a headless machine.
        let player = AudioPlayer::start_silent(48_000);
        assert!(player.is_silent());
        assert_eq!(player.sample_rate(), 48_000);

        let voice = player.with_mixer(|mixer| mixer.play(&tone(48_000, 0.05)));
        assert!(player.with_mixer(|mixer| mixer.is_playing(voice)));

        // 50 ms of audio plus slack for the thread to get going.
        std::thread::sleep(Duration::from_millis(250));
        assert!(
            !player.with_mixer(|mixer| mixer.is_playing(voice)),
            "the voice should have finished on the silent clock"
        );
        assert!(player.frames_rendered() > 0);
    }

    #[test]
    fn the_silent_clock_tracks_real_time_rather_than_drifting() {
        // Measured from the start rather than accumulated: otherwise every
        // sleep's overshoot adds up and a minute of game time arrives late.
        let player = AudioPlayer::start_silent(48_000);
        std::thread::sleep(Duration::from_millis(300));
        let rendered = player.frames_rendered();
        let expected = 48_000 * 300 / 1000;
        // Generous: a loaded test machine is allowed to be late, but not to
        // run at half speed or at double.
        assert!(
            rendered > expected / 3 && rendered < expected * 3,
            "rendered {rendered} frames in 300 ms, expected about {expected}"
        );
    }

    #[test]
    fn stopping_is_idempotent_and_joins_the_thread() {
        let mut player = AudioPlayer::start_silent(48_000);
        player.stop();
        let after = player.frames_rendered();
        player.stop();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(player.frames_rendered(), after, "the thread is gone, so nothing advances");
    }

    #[test]
    fn a_player_can_be_dropped_while_sound_is_playing() {
        // The teardown path that actually happens: a level ends mid-explosion.
        let player = AudioPlayer::start_silent(44_100);
        player.with_mixer(|mixer| mixer.play(&tone(44_100, 10.0)));
        drop(player);
    }

    #[test]
    fn falling_back_to_silence_reports_why() {
        // On a machine with ALSA this opens a device; on CI it does not. Both
        // are correct, and a game needs to be able to say which happened.
        let (player, error) = AudioPlayer::start_or_silent(48_000);
        match (&error, player.is_silent()) {
            (None, false) => {}
            (Some(e), true) => {
                let text = e.to_string();
                assert!(text.contains("no audio output"), "{text}");
            }
            (other, silent) => panic!("inconsistent: error {other:?}, silent {silent}"),
        }
    }

    #[test]
    fn errors_say_which_kind_of_problem_they_are() {
        // "No sound card" is a shrug; "the device failed" is a bug report.
        let unavailable = OutputError::Unavailable { detail: "no libasound".to_owned() };
        let device = OutputError::Device { detail: "underrun".to_owned() };
        assert!(unavailable.to_string().contains("no audio output"));
        assert!(device.to_string().contains("device failed"));
        assert_ne!(unavailable, device);
    }
}
