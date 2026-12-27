// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Maifee Ul Asad
//
// Author: Maifee Ul Asad

//! Audio for MUA Engine.
//!
//! # This crate produces samples and nothing else
//!
//! It fills a buffer of interleaved stereo `f32` and stops. Something else
//! hands that buffer to an audio device. That is the same rule the UI follows
//! — produce a command stream, let someone else execute it (invariant I2) —
//! and it buys the same three things:
//!
//! - **Testable with no sound card.** Every test here asserts on sample
//!   values, which is the only way to tell that a mixer is correct. "It
//!   sounded fine" is not a test.
//! - **Retargets to any backend** — ALSA, WASAPI, `CoreAudio`, a file, a null
//!   device — without modification.
//! - **Embeddable in a host** that already owns the audio device.
//!
//! # The constraint that shapes everything
//!
//! An audio callback runs on a **real-time thread with a hard deadline**. At
//! 48 kHz with a 512-sample buffer, that deadline is 10.7 ms, and missing it
//! does not drop a frame — it produces an audible click, which is far more
//! noticeable than a dropped frame.
//!
//! So [`Mixer::render`] **never allocates, never locks, and never blocks**.
//! Voices live in a fixed-capacity array allocated once. Starting a sound when
//! every voice is busy steals the quietest one rather than growing the array.
//!
//! # Example
//!
//! ```
//! use mua_audio::{Mixer, Sound};
//!
//! // A short sine burst, as an asset would arrive from the pipeline.
//! let beep = Sound::from_samples(48_000, (0..4800).map(|i| {
//!     (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5
//! }).collect());
//!
//! let mut mixer = Mixer::new(48_000);
//! mixer.play(&beep);
//!
//! let mut buffer = vec![0.0_f32; 512 * 2]; // interleaved stereo
//! mixer.render(&mut buffer);
//!
//! assert!(buffer.iter().any(|s| s.abs() > 0.01), "something should be audible");
//! ```

mod mixer;
mod sound;
mod spatial;

pub use mixer::{Mixer, MixerStats, VoiceId};
pub use sound::{Sound, SoundError};
pub use spatial::{Listener, Spatial};
