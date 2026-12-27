// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Maifee Ul Asad
//
// Author: Maifee Ul Asad

//! Sound data.

/// Something loading a sound can fail with.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SoundError {
    /// The sample rate was zero or absurd.
    InvalidSampleRate {
        /// What was given.
        rate: u32,
    },
    /// A stereo buffer had an odd number of samples.
    UnevenChannels {
        /// How many samples were given.
        samples: usize,
    },
}

impl std::fmt::Display for SoundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSampleRate { rate } => {
                write!(f, "sample rate {rate} is not usable; it must be between 1 and 768000")
            }
            Self::UnevenChannels { samples } => write!(
                f,
                "a stereo buffer has {samples} samples, which is odd; \
                 interleaved stereo needs an even count"
            ),
        }
    }
}

impl std::error::Error for SoundError {}

/// Mono audio data.
///
/// Mono rather than stereo for source assets, deliberately: a sound that will
/// be positioned in the world has its stereo image computed from where it is,
/// so a stereo source would have to be collapsed first. Music and ambience,
/// which genuinely are stereo, are a separate concern and not handled yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    sample_rate: u32,
    samples: Vec<f32>,
}

impl Sound {
    /// Builds a sound from mono samples.
    ///
    /// # Panics
    ///
    /// Panics on a sample rate of zero, which would make every playback-rate
    /// calculation divide by zero. Use [`Sound::try_from_samples`] to handle
    /// it as an error instead.
    #[must_use]
    pub fn from_samples(sample_rate: u32, samples: Vec<f32>) -> Self {
        Self::try_from_samples(sample_rate, samples).expect("invalid sound")
    }

    /// Builds a sound, reporting bad input rather than panicking.
    ///
    /// # Errors
    ///
    /// Returns [`SoundError::InvalidSampleRate`] for a rate of zero or one
    /// beyond any real hardware.
    pub fn try_from_samples(sample_rate: u32, samples: Vec<f32>) -> Result<Self, SoundError> {
        if sample_rate == 0 || sample_rate > 768_000 {
            return Err(SoundError::InvalidSampleRate { rate: sample_rate });
        }
        Ok(Self { sample_rate, samples })
    }

    /// Native sample rate.
    #[inline]
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The samples.
    #[inline]
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Number of samples.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// `true` when there is nothing to play.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Duration in seconds.
    #[must_use]
    pub fn duration_seconds(&self) -> f32 {
        self.samples.len() as f32 / self.sample_rate as f32
    }

    /// Peak absolute amplitude.
    #[must_use]
    pub fn peak(&self) -> f32 {
        self.samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()))
    }

    /// Reads a sample at a fractional position, linearly interpolated.
    ///
    /// Linear rather than nearest-neighbour because nearest-neighbour
    /// resampling is audibly gritty — it is the sound of a cheap sampler. Out
    /// of range reads silence rather than wrapping, so a voice that overruns
    /// fades out instead of looping unexpectedly.
    #[inline]
    #[must_use]
    pub fn sample_at(&self, position: f32) -> f32 {
        if position < 0.0 || self.samples.is_empty() {
            return 0.0;
        }
        let index = position as usize;
        if index + 1 >= self.samples.len() {
            return self.samples.get(index).copied().unwrap_or(0.0);
        }
        let frac = position - index as f32;
        let a = self.samples[index];
        let b = self.samples[index + 1];
        a + (b - a) * frac
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Sound {
        Sound::from_samples(48_000, (0..n).map(|i| i as f32).collect())
    }

    #[test]
    fn duration_follows_the_sample_rate() {
        let s = Sound::from_samples(48_000, vec![0.0; 48_000]);
        assert!((s.duration_seconds() - 1.0).abs() < 1e-6);
        let s = Sound::from_samples(24_000, vec![0.0; 48_000]);
        assert!((s.duration_seconds() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn an_impossible_sample_rate_is_an_error_not_a_panic() {
        assert!(matches!(
            Sound::try_from_samples(0, vec![0.0]),
            Err(SoundError::InvalidSampleRate { rate: 0 })
        ));
        assert!(Sound::try_from_samples(999_999, vec![0.0]).is_err());
        assert!(Sound::try_from_samples(48_000, vec![0.0]).is_ok());
    }

    #[test]
    fn interpolation_is_linear_between_neighbours() {
        let s = ramp(10);
        assert!((s.sample_at(0.0) - 0.0).abs() < 1e-6);
        assert!((s.sample_at(1.0) - 1.0).abs() < 1e-6);
        assert!((s.sample_at(1.5) - 1.5).abs() < 1e-6, "got {}", s.sample_at(1.5));
        assert!((s.sample_at(7.25) - 7.25).abs() < 1e-6);
    }

    #[test]
    // Exact comparison is correct here: these values are exact zeros or
    // literals the code copies, not results of arithmetic.
    #[allow(clippy::float_cmp)]
    fn reads_outside_the_sound_are_silent_rather_than_wrapping() {
        let s = ramp(10);
        assert_eq!(s.sample_at(-1.0), 0.0);
        assert_eq!(s.sample_at(-0.001), 0.0);
        // At and past the end, the last sample rather than a wrap to the start.
        assert_eq!(s.sample_at(9.0), 9.0);
        assert_eq!(s.sample_at(100.0), 0.0, "far past the end is silence");
    }

    #[test]
    // Exact comparison is correct here: these values are exact zeros or
    // literals the code copies, not results of arithmetic.
    #[allow(clippy::float_cmp)]
    fn an_empty_sound_reads_as_silence() {
        let s = Sound::from_samples(48_000, Vec::new());
        assert!(s.is_empty());
        assert_eq!(s.sample_at(0.0), 0.0);
        assert_eq!(s.peak(), 0.0);
        assert_eq!(s.duration_seconds(), 0.0);
    }

    #[test]
    // Exact comparison is correct here: these values are exact zeros or
    // literals the code copies, not results of arithmetic.
    #[allow(clippy::float_cmp)]
    fn peak_finds_the_largest_magnitude_either_sign() {
        let s = Sound::from_samples(48_000, vec![0.1, -0.9, 0.3]);
        assert!((s.peak() - 0.9).abs() < 1e-6);
    }
}
