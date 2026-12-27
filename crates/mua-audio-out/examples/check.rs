// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Maifee Ul Asad
//
// Author: Maifee Ul Asad

//! Plays a 440 Hz tone through whatever device is there, and reports whether
//! it found one. The one thing a unit test cannot check: that samples actually
//! reach a speaker.

fn main() {
    let (player, err) = mua_audio_out::AudioPlayer::start_or_silent(48_000);
    println!("silent: {} error: {err:?}", player.is_silent());
    let rate = 48_000;
    let samples: Vec<f32> = (0..rate / 2)
        .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.25)
        .collect();
    let tone = mua_audio::Sound::from_samples(rate, samples);
    player.with_mixer(|m| m.play(&tone));
    std::thread::sleep(std::time::Duration::from_millis(700));
    println!("frames rendered: {}", player.frames_rendered());
    println!("still playing: {}", player.with_mixer(|m| m.active_voices()));
}
