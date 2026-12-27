// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Maifee Ul Asad
//
// Author: Maifee Ul Asad

//! Positioning a sound in the world.

use mua_math::Vec3;

/// Where the listener is and which way they face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    /// World position.
    pub position: Vec3,
    /// Unit vector the listener faces.
    pub forward: Vec3,
    /// Unit vector to the listener's right.
    pub right: Vec3,
}

impl Default for Listener {
    fn default() -> Self {
        Self { position: Vec3::ZERO, forward: -Vec3::Z, right: Vec3::X }
    }
}

impl Listener {
    /// A listener at `position` facing `forward`.
    ///
    /// `right` is derived from `forward` and world up, so a caller cannot
    /// supply an inconsistent basis.
    #[must_use]
    pub fn new(position: Vec3, forward: Vec3) -> Self {
        let forward = forward.normalize();
        let forward = if forward.length_squared() < 0.5 { -Vec3::Z } else { forward };
        let mut right = forward.cross(Vec3::Y).normalize();
        if right.length_squared() < 0.5 {
            // Looking straight up or down: any horizontal right is as good as
            // another, and returning a zero vector would silence one ear.
            right = Vec3::X;
        }
        Self { position, forward, right }
    }
}

/// How a sound is positioned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spatial {
    /// Where the sound is.
    pub position: Vec3,
    /// Distance at which it plays at full volume.
    pub reference_distance: f32,
    /// Distance beyond which it is inaudible.
    pub max_distance: f32,
}

impl Default for Spatial {
    fn default() -> Self {
        Self { position: Vec3::ZERO, reference_distance: 1.0, max_distance: 100.0 }
    }
}

impl Spatial {
    /// A sound at `position` with default falloff.
    #[must_use]
    pub fn at(position: Vec3) -> Self {
        Self { position, ..Self::default() }
    }

    /// Sets the falloff range. `max` is kept above `reference`.
    #[must_use]
    pub fn with_range(mut self, reference: f32, max: f32) -> Self {
        self.reference_distance = reference.max(0.01);
        self.max_distance = max.max(self.reference_distance + 0.01);
        self
    }

    /// Per-ear gains for this sound, as `(left, right)`, each in `[0, 1]`.
    ///
    /// # How it works
    ///
    /// Distance attenuation is **inverse-distance**, which is how sound
    /// actually behaves, clamped so it reaches exactly zero at
    /// `max_distance` — a sound that is merely very quiet at its limit still
    /// costs a voice forever.
    ///
    /// Panning is **constant-power**, using sine and cosine rather than a
    /// linear split. A linear pan dips about 3 dB in the middle, so a sound
    /// sweeping left to right audibly sags as it passes centre.
    #[must_use]
    pub fn gains(&self, listener: &Listener) -> (f32, f32) {
        let delta = self.position - listener.position;
        let distance = delta.length();

        let attenuation = if distance <= self.reference_distance {
            1.0
        } else if distance >= self.max_distance {
            0.0
        } else {
            // Inverse distance, then faded to zero over the last of the range
            // so the cutoff is not an audible step.
            let inverse = self.reference_distance / distance;
            let fade = 1.0
                - (distance - self.reference_distance)
                    / (self.max_distance - self.reference_distance);
            inverse * fade
        };

        if attenuation <= 0.0 {
            return (0.0, 0.0);
        }

        // -1 fully left, +1 fully right.
        let pan = if distance < 1.0e-4 {
            // On top of the listener: centred, since there is no direction.
            0.0
        } else {
            (delta / distance).dot(listener.right).clamp(-1.0, 1.0)
        };

        // Constant power: left^2 + right^2 stays 1, so the apparent loudness
        // does not dip at centre the way a linear pan does.
        let angle = (pan + 1.0) * 0.5 * std::f32::consts::FRAC_PI_2;
        let (sin, cos) = angle.sin_cos();
        (attenuation * cos, attenuation * sin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener() -> Listener {
        Listener::new(Vec3::ZERO, -Vec3::Z)
    }

    #[test]
    fn a_sound_at_the_reference_distance_plays_at_full_volume() {
        let s = Spatial::at(Vec3::new(0.0, 0.0, -1.0));
        let (l, r) = s.gains(&listener());
        let power = l * l + r * r;
        assert!((power - 1.0).abs() < 0.01, "power {power}");
    }

    #[test]
    fn a_sound_beyond_max_distance_is_silent() {
        let s = Spatial::at(Vec3::new(0.0, 0.0, -1000.0));
        assert_eq!(s.gains(&listener()), (0.0, 0.0));
    }

    #[test]
    fn volume_falls_off_with_distance() {
        let near = Spatial::at(Vec3::new(0.0, 0.0, -2.0)).gains(&listener());
        let far = Spatial::at(Vec3::new(0.0, 0.0, -20.0)).gains(&listener());
        let power = |(l, r): (f32, f32)| l * l + r * r;
        assert!(power(near) > power(far), "near {near:?} far {far:?}");
        assert!(power(far) > 0.0, "20 units should still be audible");
    }

    #[test]
    fn a_sound_to_the_right_is_louder_in_the_right_ear() {
        let s = Spatial::at(Vec3::new(1.0, 0.0, 0.0));
        let (l, r) = s.gains(&listener());
        assert!(r > l * 3.0, "left {l}, right {r}");
    }

    #[test]
    fn a_sound_to_the_left_is_louder_in_the_left_ear() {
        let s = Spatial::at(Vec3::new(-1.0, 0.0, 0.0));
        let (l, r) = s.gains(&listener());
        assert!(l > r * 3.0, "left {l}, right {r}");
    }

    #[test]
    fn a_sound_dead_ahead_is_centred() {
        let s = Spatial::at(Vec3::new(0.0, 0.0, -1.0));
        let (l, r) = s.gains(&listener());
        assert!((l - r).abs() < 0.01, "left {l}, right {r}");
    }

    #[test]
    fn panning_keeps_constant_power_across_the_sweep() {
        // A linear pan dips about 3 dB at centre, so a sound sweeping past
        // the listener audibly sags. Constant power does not.
        for i in -10..=10 {
            let x = i as f32 * 0.1;
            let s = Spatial::at(Vec3::new(x, 0.0, -1.0)).with_range(10.0, 100.0);
            let (l, r) = s.gains(&listener());
            let power = l * l + r * r;
            assert!((power - 1.0).abs() < 0.02, "at x={x} power is {power}");
        }
    }

    #[test]
    fn a_sound_on_top_of_the_listener_is_centred_not_nan() {
        let s = Spatial::at(Vec3::ZERO);
        let (l, r) = s.gains(&listener());
        assert!(!l.is_nan() && !r.is_nan());
        assert!((l - r).abs() < 0.01, "it should be centred: {l} vs {r}");
    }

    #[test]
    fn a_listener_looking_straight_up_still_has_two_ears() {
        // The cross product with world up degenerates here. A zero `right`
        // would silence one ear.
        let l = Listener::new(Vec3::ZERO, Vec3::Y);
        assert!(l.right.length() > 0.9, "right vector collapsed: {:?}", l.right);
        let (a, b) = Spatial::at(Vec3::new(1.0, 0.0, 0.0)).gains(&l);
        assert!(!a.is_nan() && !b.is_nan());
    }

    #[test]
    fn a_degenerate_forward_vector_does_not_produce_nan() {
        let l = Listener::new(Vec3::ZERO, Vec3::ZERO);
        assert!(l.forward.length() > 0.9, "forward collapsed: {:?}", l.forward);
    }

    #[test]
    fn range_is_kept_sane_whatever_the_caller_passes() {
        let s = Spatial::at(Vec3::ZERO).with_range(-5.0, -10.0);
        assert!(s.reference_distance > 0.0);
        assert!(s.max_distance > s.reference_distance);
    }
}
