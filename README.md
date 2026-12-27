<!--
  SPDX-License-Identifier: MIT
  Copyright (c) 2026 Maifee Ul Asad
-->

# MUA Engine — audio

> Author: **Maifee Ul Asad** · License: **MIT**

Mixing and 3D spatialization.

---

## It makes sound now: `mua-audio-out`

`mua-audio` renders into a buffer and deliberately stops there — pure,
real-time safe, `unsafe_code = "forbid"`. Something has to hand that buffer to
the operating system, and that something cannot be any of those things.

`mua-audio-out` is that boundary, and **the only crate here where `unsafe` is
allowed**. That is the point of the split: the DSP stays provably safe, and the
device glue is 300 reviewable lines of `dlopen` against `libasound`.

```rust
let (player, problem) = AudioPlayer::start_or_silent(48_000);
if let Some(e) = problem {
    log::warn!("running without sound: {e}");
}
player.with_mixer(|mixer| mixer.play(&explosion));
```

| Decision | Why |
|----------|-----|
| `dlopen`, not linking | A machine without `libasound` should run the game silently, not fail to start — and nobody compiling the engine should need the -dev package |
| `libasound.so.2` tried before `libasound.so` | The unversioned name is in the -dev package and is routinely absent on a machine that plays sound perfectly well |
| `snd_pcm_set_params` | One call covers format, access, channels, rate, resampling and latency. The full `hw_params` path is a dozen calls for the same result |
| `SND_PCM_FORMAT_FLOAT_LE`, interleaved | Exactly what the mixer already produces, so there is no conversion step to get wrong |
| An underrun is **recovered**, not reported | A dropped buffer is a click; a game that stops playing audio because one frame was late is worse than a click |
| A device that goes away ends the thread | Unplugged, or the session took it. The game keeps running, silently, rather than spinning on an error |
| **No `Drop` on the library handle** | A function pointer out of it may still be executing on the audio thread during teardown, and unmapping that code is a segfault with a useless backtrace |
| `start_silent` runs the mixer on a clock | A cutscene that waits for a line of dialogue must not hang on a headless machine. Timing-dependent logic behaves the same with and without a speaker |

The silent clock sleeps against a target measured **from the start**, not
accumulated — otherwise every sleep's overshoot adds up and a minute of game
time arrives late.

### The lock, honestly

The mixer lives behind a `Mutex` and the audio thread holds it while rendering
one buffer — about a millisecond for a few dozen voices. `with_mixer` can block
for that long. A lock-free command queue avoids it and is the right answer at
higher voice counts; this is the honest simple version, documented, rather than
a queue whose failure mode is a command silently dropped.

### What a test cannot check

That samples reach a speaker. `cargo run --example check -p mua-audio-out`
plays a 440 Hz tone and reports what it found — on this machine, a real device
and 34,816 frames in 700 ms, which is 48 kHz to within a buffer.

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
