// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Maifee Ul Asad
//
// Author: Maifee Ul Asad

//! The mixer.

use crate::sound::Sound;
use crate::spatial::{Listener, Spatial};

/// How many sounds can play at once.
///
/// Fixed, because the render callback must not allocate. 64 is enough that
/// stealing is rare and small enough that the voice array stays in cache.
const MAX_VOICES: usize = 64;

/// How long a gain change takes to apply, in samples at 48 kHz.
///
/// Jumping a gain between buffers produces a step discontinuity, which is an
/// audible click. Ramping across the buffer removes it. This is why a mixer
/// cannot simply multiply by the current gain.
const GAIN_RAMP_SAMPLES: f32 = 256.0;

/// A handle to a playing sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoiceId {
    index: u32,
    generation: u32,
}

impl VoiceId {
    /// A handle that never resolves.
    pub const NONE: Self = Self { index: u32::MAX, generation: 0 };

    /// `true` for [`VoiceId::NONE`].
    #[inline]
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.index == u32::MAX
    }
}

#[derive(Clone)]
struct Voice {
    sound: Option<Sound>,
    /// Fractional read position, in source samples.
    position: f32,
    /// Source samples consumed per output sample.
    rate: f32,
    generation: u32,
    looping: bool,
    /// Gains being approached, and the gains currently applied.
    target: (f32, f32),
    current: (f32, f32),
    volume: f32,
    spatial: Option<Spatial>,
}

impl Voice {
    const fn idle() -> Self {
        Self {
            sound: None,
            position: 0.0,
            rate: 1.0,
            generation: 0,
            looping: false,
            target: (1.0, 1.0),
            current: (0.0, 0.0),
            volume: 1.0,
            spatial: None,
        }
    }

    fn is_active(&self) -> bool {
        self.sound.is_some()
    }

    /// Loudness, for deciding which voice to steal.
    fn loudness(&self) -> f32 {
        self.current.0.abs().max(self.current.1.abs()) * self.volume
    }
}

/// What the mixer has been doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MixerStats {
    /// Sounds started.
    pub started: u64,
    /// Sounds that finished on their own.
    pub finished: u64,
    /// Voices taken from a quieter sound because all were busy.
    ///
    /// Non-zero means sounds are being cut off; either fewer are needed or the
    /// voice count is too low.
    pub stolen: u64,
    /// Buffers rendered.
    pub buffers: u64,
    /// Output samples that clipped.
    ///
    /// Non-zero means the mix is too hot and is distorting.
    pub clipped: u64,
}

/// Mixes voices into an interleaved stereo buffer.
///
/// [`Mixer::render`] never allocates, never locks and never blocks — see the
/// crate documentation for why that is not optional.
pub struct Mixer {
    sample_rate: u32,
    voices: Vec<Voice>,
    listener: Listener,
    master_volume: f32,
    stats: MixerStats,
}

impl Mixer {
    /// A mixer producing audio at `sample_rate`.
    ///
    /// # Panics
    ///
    /// Panics on a sample rate of zero, which makes every rate calculation
    /// divide by zero.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        assert!(sample_rate > 0, "sample rate must be positive");
        Self {
            sample_rate,
            voices: vec![Voice::idle(); MAX_VOICES],
            listener: Listener::default(),
            master_volume: 1.0,
            stats: MixerStats::default(),
        }
    }

    /// Output sample rate.
    #[inline]
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Voices currently playing.
    #[must_use]
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.is_active()).count()
    }

    /// Maximum simultaneous voices.
    #[inline]
    #[must_use]
    pub const fn max_voices() -> usize {
        MAX_VOICES
    }

    /// Counters since construction.
    #[inline]
    #[must_use]
    pub const fn stats(&self) -> MixerStats {
        self.stats
    }

    /// Sets the listener for spatial sounds.
    pub fn set_listener(&mut self, listener: Listener) {
        self.listener = listener;
    }

    /// Sets master volume, clamped to `[0, 1]`.
    pub fn set_master_volume(&mut self, volume: f32) {
        self.master_volume = volume.clamp(0.0, 1.0);
    }

    /// Finds a free voice, stealing the quietest if all are busy.
    ///
    /// Stealing the **quietest** rather than the oldest: cutting off a sound
    /// nobody can hear is unnoticeable, whereas cutting off the oldest can
    /// silence the loudest thing on screen.
    fn allocate(&mut self) -> usize {
        if let Some(i) = self.voices.iter().position(|v| !v.is_active()) {
            return i;
        }
        self.stats.stolen += 1;
        self.voices
            .iter()
            .enumerate()
            .min_by(|a, b| {
                a.1.loudness().partial_cmp(&b.1.loudness()).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map_or(0, |(i, _)| i)
    }

    /// Starts a sound, centred and at full volume.
    pub fn play(&mut self, sound: &Sound) -> VoiceId {
        self.start(sound, 1.0, false, None)
    }

    /// Starts a sound that repeats until stopped.
    pub fn play_looping(&mut self, sound: &Sound) -> VoiceId {
        self.start(sound, 1.0, true, None)
    }

    /// Starts a sound positioned in the world.
    pub fn play_spatial(&mut self, sound: &Sound, spatial: Spatial) -> VoiceId {
        self.start(sound, 1.0, false, Some(spatial))
    }

    fn start(
        &mut self,
        sound: &Sound,
        volume: f32,
        looping: bool,
        spatial: Option<Spatial>,
    ) -> VoiceId {
        let index = self.allocate();
        let listener = self.listener;
        let voice = &mut self.voices[index];

        voice.sound = Some(sound.clone());
        voice.position = 0.0;
        voice.rate = sound.sample_rate() as f32 / self.sample_rate as f32;
        voice.looping = looping;
        voice.volume = volume.clamp(0.0, 1.0);
        voice.spatial = spatial;
        voice.target = spatial.map_or((1.0, 1.0), |s| s.gains(&listener));
        // Start at the target rather than at zero, or every sound fades in.
        voice.current = voice.target;
        voice.generation = voice.generation.wrapping_add(1);

        self.stats.started += 1;
        #[allow(clippy::cast_possible_truncation)]
        VoiceId { index: index as u32, generation: voice.generation }
    }

    /// `true` when the voice is still playing.
    #[must_use]
    pub fn is_playing(&self, id: VoiceId) -> bool {
        self.voices
            .get(id.index as usize)
            .is_some_and(|v| v.generation == id.generation && v.is_active())
    }

    /// Stops a voice. Returns `true` if it was playing.
    pub fn stop(&mut self, id: VoiceId) -> bool {
        let Some(voice) = self.voices.get_mut(id.index as usize) else { return false };
        if voice.generation != id.generation || !voice.is_active() {
            return false;
        }
        voice.sound = None;
        true
    }

    /// Stops everything.
    pub fn stop_all(&mut self) {
        for v in &mut self.voices {
            v.sound = None;
        }
    }

    /// Moves a playing spatial sound.
    pub fn set_voice_position(&mut self, id: VoiceId, position: mua_math::Vec3) -> bool {
        let listener = self.listener;
        let Some(voice) = self.voices.get_mut(id.index as usize) else { return false };
        if voice.generation != id.generation || !voice.is_active() {
            return false;
        }
        let Some(spatial) = voice.spatial.as_mut() else { return false };
        spatial.position = position;
        // The new gains are a target, not an immediate value: jumping would
        // click.
        voice.target = spatial.gains(&listener);
        true
    }

    /// Renders into an interleaved stereo buffer.
    ///
    /// `buffer.len()` must be even; an odd length renders one fewer frame
    /// rather than reading past the end.
    ///
    /// Never allocates, never locks, never blocks.
    pub fn render(&mut self, buffer: &mut [f32]) {
        self.stats.buffers += 1;
        for s in buffer.iter_mut() {
            *s = 0.0;
        }
        let frames = buffer.len() / 2;
        if frames == 0 {
            return;
        }

        let listener = self.listener;
        let master = self.master_volume;
        let mut finished = 0_u64;

        for voice in &mut self.voices {
            if !voice.is_active() {
                continue;
            }
            // Refresh the target each buffer so a moving listener is tracked.
            if let Some(spatial) = voice.spatial {
                voice.target = spatial.gains(&listener);
            }

            let Some(sound) = voice.sound.as_ref() else { continue };
            let length = sound.len() as f32;
            // Per-sample ramp step toward the target, so a gain change is
            // smooth rather than a step discontinuity.
            let ramp = 1.0 / GAIN_RAMP_SAMPLES;
            let mut ended = false;

            for frame in 0..frames {
                if voice.position >= length {
                    if voice.looping && length > 0.0 {
                        voice.position -= length;
                    } else {
                        ended = true;
                        break;
                    }
                }

                voice.current.0 += (voice.target.0 - voice.current.0) * ramp;
                voice.current.1 += (voice.target.1 - voice.current.1) * ramp;

                let s = sound.sample_at(voice.position) * voice.volume * master;
                buffer[frame * 2] += s * voice.current.0;
                buffer[frame * 2 + 1] += s * voice.current.1;
                voice.position += voice.rate;
            }

            if ended {
                voice.sound = None;
                finished += 1;
            }
        }

        self.stats.finished += finished;

        // Clipping is counted, not hidden. A mix that distorts should be
        // visible in a profiler rather than only audible.
        let mut clipped = 0_u64;
        for s in buffer.iter_mut() {
            if *s > 1.0 {
                *s = 1.0;
                clipped += 1;
            } else if *s < -1.0 {
                *s = -1.0;
                clipped += 1;
            }
        }
        self.stats.clipped += clipped;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mua_math::Vec3;

    fn tone(samples: usize, amplitude: f32) -> Sound {
        Sound::from_samples(
            48_000,
            (0..samples)
                .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * amplitude)
                .collect(),
        )
    }

    fn constant(samples: usize, value: f32) -> Sound {
        Sound::from_samples(48_000, vec![value; samples])
    }

    fn peak(buffer: &[f32]) -> f32 {
        buffer.iter().fold(0.0_f32, |m, s| m.max(s.abs()))
    }

    #[test]
    // Exact comparison is correct here: these values are exact zeros or
    // literals the code copies, not results of arithmetic.
    #[allow(clippy::float_cmp)]
    fn an_idle_mixer_renders_silence() {
        let mut m = Mixer::new(48_000);
        let mut buf = vec![0.5_f32; 512];
        m.render(&mut buf);
        assert!(buf.iter().all(|s| *s == 0.0), "the buffer was not cleared");
    }

    #[test]
    fn a_played_sound_is_audible() {
        let mut m = Mixer::new(48_000);
        m.play(&tone(4800, 0.5));
        let mut buf = vec![0.0_f32; 1024];
        m.render(&mut buf);
        assert!(peak(&buf) > 0.1, "peak {}", peak(&buf));
        assert_eq!(m.active_voices(), 1);
    }

    #[test]
    fn a_sound_stops_when_it_reaches_its_end() {
        let mut m = Mixer::new(48_000);
        let id = m.play(&constant(100, 0.5));
        let mut buf = vec![0.0_f32; 1024];
        m.render(&mut buf);
        assert!(!m.is_playing(id), "it should have finished");
        assert_eq!(m.active_voices(), 0);
        assert_eq!(m.stats().finished, 1);
    }

    #[test]
    fn a_looping_sound_keeps_going() {
        let mut m = Mixer::new(48_000);
        let id = m.play_looping(&constant(64, 0.5));
        let mut buf = vec![0.0_f32; 4096];
        for _ in 0..10 {
            m.render(&mut buf);
        }
        assert!(m.is_playing(id), "a loop should not end");
        assert!(peak(&buf) > 0.1, "it went silent");
    }

    #[test]
    // Exact comparison is correct here: these values are exact zeros or
    // literals the code copies, not results of arithmetic.
    #[allow(clippy::float_cmp)]
    fn stopping_a_voice_silences_it() {
        let mut m = Mixer::new(48_000);
        let id = m.play_looping(&constant(64, 0.5));
        assert!(m.stop(id));
        let mut buf = vec![0.0_f32; 512];
        m.render(&mut buf);
        assert_eq!(peak(&buf), 0.0);
        assert!(!m.stop(id), "stopping twice must not succeed");
    }

    #[test]
    fn a_stale_voice_handle_does_nothing() {
        let mut m = Mixer::new(48_000);
        let old = m.play(&constant(64, 0.5));
        m.stop(old);
        let new = m.play(&constant(64, 0.5));
        assert!(!m.is_playing(old), "the old handle must stay dead");
        assert!(m.is_playing(new));
        assert!(!m.stop(old));
    }

    #[test]
    fn several_sounds_sum_together() {
        let mut m = Mixer::new(48_000);
        let mut one = vec![0.0_f32; 256];
        m.play(&constant(4800, 0.2));
        m.render(&mut one);
        let single = peak(&one);

        let mut m = Mixer::new(48_000);
        let mut three = vec![0.0_f32; 256];
        for _ in 0..3 {
            m.play(&constant(4800, 0.2));
        }
        m.render(&mut three);
        assert!(
            peak(&three) > single * 2.0,
            "three sounds should be louder: {} vs {single}",
            peak(&three)
        );
    }

    #[test]
    fn the_output_is_clamped_and_the_clipping_counted() {
        // A hot mix must not wrap around into noise, and the distortion should
        // be visible in a profiler rather than only audible.
        let mut m = Mixer::new(48_000);
        for _ in 0..20 {
            m.play(&constant(4800, 0.9));
        }
        let mut buf = vec![0.0_f32; 512];
        m.render(&mut buf);
        assert!(buf.iter().all(|s| (-1.0..=1.0).contains(s)), "output escaped [-1, 1]");
        assert!(m.stats().clipped > 0, "clipping should be counted");
    }

    #[test]
    fn running_out_of_voices_steals_the_quietest() {
        let mut m = Mixer::new(48_000);
        // A quiet distant sound, then fill every remaining voice loudly.
        let quiet = m.play_spatial(&constant(48_000, 0.5), Spatial::at(Vec3::new(0.0, 0.0, -90.0)));
        for _ in 0..Mixer::max_voices() {
            m.play(&constant(48_000, 0.9));
        }
        let mut buf = vec![0.0_f32; 256];
        m.render(&mut buf);
        assert!(m.stats().stolen > 0, "it should have had to steal");
        assert!(!m.is_playing(quiet), "the quietest should have been taken");
    }

    #[test]
    fn a_spatial_sound_pans_toward_its_position() {
        let mut m = Mixer::new(48_000);
        m.set_listener(Listener::new(Vec3::ZERO, -Vec3::Z));
        m.play_spatial(&constant(48_000, 0.5), Spatial::at(Vec3::new(2.0, 0.0, 0.0)));
        let mut buf = vec![0.0_f32; 2048];
        m.render(&mut buf);

        let left: f32 = buf.iter().step_by(2).map(|s| s.abs()).sum();
        let right: f32 = buf.iter().skip(1).step_by(2).map(|s| s.abs()).sum();
        assert!(right > left * 2.0, "a sound to the right: left {left}, right {right}");
    }

    #[test]
    fn a_distant_sound_is_quieter_than_a_near_one() {
        let energy = |z: f32| {
            let mut m = Mixer::new(48_000);
            m.play_spatial(&constant(48_000, 0.5), Spatial::at(Vec3::new(0.0, 0.0, z)));
            let mut buf = vec![0.0_f32; 1024];
            m.render(&mut buf);
            buf.iter().map(|s| s.abs()).sum::<f32>()
        };
        assert!(energy(-2.0) > energy(-30.0) * 2.0);
    }

    #[test]
    fn gain_changes_ramp_rather_than_stepping() {
        // A gain that jumps between buffers produces a step discontinuity,
        // which is an audible click. The ramp is why the mixer tracks a
        // current and a target gain rather than one value.
        let mut m = Mixer::new(48_000);
        let id = m.play_spatial(&constant(48_000, 1.0), Spatial::at(Vec3::new(-5.0, 0.0, 0.0)));
        let mut buf = vec![0.0_f32; 1024];
        m.render(&mut buf);

        // Swing the sound hard to the other side.
        m.set_voice_position(id, Vec3::new(5.0, 0.0, 0.0));
        let mut after = vec![0.0_f32; 1024];
        m.render(&mut after);

        // The largest sample-to-sample jump must stay small; a hard switch
        // would show up as a step of roughly the full gain difference.
        let max_jump = after
            .iter()
            .step_by(2)
            .zip(after.iter().step_by(2).skip(1))
            .fold(0.0_f32, |m, (a, b)| m.max((b - a).abs()));
        assert!(max_jump < 0.2, "gain stepped rather than ramping: jump {max_jump}");
    }

    #[test]
    fn resampling_follows_the_source_rate() {
        // A 24 kHz sound in a 48 kHz mixer should take twice as long.
        let mut m = Mixer::new(48_000);
        let half = Sound::from_samples(24_000, vec![0.5; 480]);
        let id = m.play(&half);
        let mut buf = vec![0.0_f32; 480 * 2]; // 480 output frames
        m.render(&mut buf);
        assert!(m.is_playing(id), "at half rate it should still be going after 480 frames");
    }

    #[test]
    fn an_odd_buffer_length_does_not_read_past_the_end() {
        let mut m = Mixer::new(48_000);
        m.play(&constant(4800, 0.5));
        let mut buf = vec![0.0_f32; 101];
        m.render(&mut buf); // must not panic
        assert!(buf.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn an_empty_buffer_is_handled() {
        let mut m = Mixer::new(48_000);
        m.play(&constant(100, 0.5));
        let mut empty: Vec<f32> = Vec::new();
        m.render(&mut empty);
        assert!(empty.is_empty());
    }

    #[test]
    fn master_volume_scales_everything() {
        let render_at = |v: f32| {
            let mut m = Mixer::new(48_000);
            m.set_master_volume(v);
            m.play(&constant(4800, 0.8));
            let mut buf = vec![0.0_f32; 512];
            m.render(&mut buf);
            peak(&buf)
        };
        assert!(render_at(0.0) < 1e-6, "zero volume should be silent");
        assert!(render_at(0.5) < render_at(1.0));
    }

    #[test]
    fn rendering_is_deterministic() {
        let run = || {
            let mut m = Mixer::new(48_000);
            m.set_listener(Listener::new(Vec3::ZERO, -Vec3::Z));
            m.play(&tone(4800, 0.4));
            m.play_spatial(&tone(4800, 0.4), Spatial::at(Vec3::new(3.0, 0.0, -2.0)));
            let mut buf = vec![0.0_f32; 2048];
            for _ in 0..4 {
                m.render(&mut buf);
            }
            buf
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn a_long_session_stays_finite() {
        let mut m = Mixer::new(48_000);
        let mut buf = vec![0.0_f32; 1024];
        for i in 0..2_000 {
            if i % 7 == 0 {
                m.play_spatial(
                    &tone(2400, 0.3),
                    Spatial::at(Vec3::new((i as f32 * 0.1).sin() * 10.0, 0.0, -5.0)),
                );
            }
            m.render(&mut buf);
            assert!(buf.iter().all(|s| s.is_finite()), "non-finite output at buffer {i}");
            assert!(buf.iter().all(|s| (-1.0..=1.0).contains(s)), "escaped range at {i}");
        }
    }
}
