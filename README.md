<!--
  SPDX-License-Identifier: MIT
  Copyright (c) 2026 Maifee Ul Asad
-->

# MUA Engine — audio

> Author: **Maifee Ul Asad** · License: **MIT**

Mixing and 3D spatialization.

---

## This crate produces samples and nothing else

It fills a buffer of interleaved stereo `f32` and stops. Something else hands
that buffer to a device. Same rule as the UI — produce output, let someone else
execute it (invariant I2) — and it buys the same three things:

- **Testable with no sound card.** Every test asserts on sample values, which
  is the only way to tell a mixer is correct. "It sounded fine" is not a test.
- **Retargets to any backend** — ALSA, WASAPI, CoreAudio, a file, nothing.
- **Embeddable in a host** that already owns the audio device.

**36 tests.** `make test`.

## The constraint that shapes everything

An audio callback runs on a **real-time thread with a hard deadline**. At
48 kHz with a 512-sample buffer that is 10.7 ms, and missing it does not drop a
frame — it produces an audible click, which is far more noticeable than a
dropped frame.

So `Mixer::render` **never allocates, never locks, never blocks**. Voices live
in a fixed array allocated once. Starting a sound when all 64 are busy steals
the **quietest** one, not the oldest: cutting off something nobody can hear is
unnoticeable, whereas cutting off the oldest can silence the loudest thing on
screen.

## Three decisions worth stating

**Gains ramp, they do not jump.** A gain that changes between buffers is a step
discontinuity, which clicks. The mixer tracks a current and a target gain and
interpolates. There is a test that moves a sound from hard left to hard right
and asserts the largest sample-to-sample jump stays small.

**Panning is constant-power**, using sine and cosine rather than a linear
split. A linear pan dips about 3 dB at centre, so a sound sweeping past the
listener audibly sags. A test sweeps across the full range and asserts
`left² + right²` stays at 1.

**Clipping is counted, not hidden.** A hot mix is clamped to `[-1, 1]` and the
count surfaces in `MixerStats`, so distortion shows up in a profiler rather
than only in someone's ears.

## Degenerate cases are handled, not assumed away

A sound exactly on top of the listener has no direction, so it is centred
rather than `NaN`. A listener looking straight up has a degenerate right
vector, which would otherwise silence one ear. A sample read past the end is
silence rather than a wrap to the start.

## Not yet written

| Missing | Consequence |
|---------|-------------|
| A device backend | Nothing plays out loud yet; this produces buffers only |
| Decoding | Sounds must arrive as `f32` samples; no Ogg, no WAV |
| Streaming | A long track is held entirely in memory |
| Occlusion and reverb | No sense of a room |
| Doppler | No pitch shift from relative motion |
| HRTF | Panning is amplitude-only, so there is no height or front/back |

## Documentation

[Architecture](https://github.com/MUAEngine/docs/blob/main/analysis/04-architecture-overview.md) ·
[Contributing](https://github.com/MUAEngine/docs/blob/main/CONTRIBUTING.md)
