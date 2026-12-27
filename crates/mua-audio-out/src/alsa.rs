// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Maifee Ul Asad
//
// Author: Maifee Ul Asad

//! ALSA playback, through `dlopen`.
//!
//! # Why `dlopen` rather than linking
//!
//! The same reason [`mua_platform`'s X11 backend does
//! it](https://github.com/MUAEngine/core): a machine without `libasound`
//! should produce a game that runs silently and says so, not a binary that
//! fails to start. Linking would also make `libasound` a build-time
//! requirement for everyone who compiles the engine, including on machines
//! that will never play a sound.
//!
//! # Why `snd_pcm_set_params`
//!
//! ALSA's full configuration path is a dozen calls against an opaque
//! `hw_params` object. `snd_pcm_set_params` is one call that covers format,
//! access, channels, rate, resampling and latency — everything a game needs —
//! and it is the documented simple path rather than a shortcut.

use std::ffi::{c_char, c_int, c_uint, c_void, CString};

use crate::OutputError;

/// `SND_PCM_STREAM_PLAYBACK`.
const STREAM_PLAYBACK: c_int = 0;
/// `SND_PCM_FORMAT_FLOAT_LE` — the mixer's native format, so no conversion.
const FORMAT_FLOAT_LE: c_int = 14;
/// `SND_PCM_ACCESS_RW_INTERLEAVED` — what `snd_pcm_writei` wants, and what the
/// mixer already produces.
const ACCESS_RW_INTERLEAVED: c_int = 3;

type Pcm = c_void;

struct Lib {
    _handle: *mut c_void,
    open: unsafe extern "C" fn(*mut *mut Pcm, *const c_char, c_int, c_int) -> c_int,
    set_params:
        unsafe extern "C" fn(*mut Pcm, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int,
    writei: unsafe extern "C" fn(*mut Pcm, *const c_void, c_ulong) -> c_long,
    recover: unsafe extern "C" fn(*mut Pcm, c_int, c_int) -> c_int,
    drain: unsafe extern "C" fn(*mut Pcm) -> c_int,
    close: unsafe extern "C" fn(*mut Pcm) -> c_int,
    prepare: unsafe extern "C" fn(*mut Pcm) -> c_int,
    strerror: unsafe extern "C" fn(c_int) -> *const c_char,
}

#[allow(non_camel_case_types)]
type c_ulong = usize;
#[allow(non_camel_case_types)]
type c_long = isize;

extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_NOW: c_int = 2;

/// Loads one symbol, or reports which one was missing.
///
/// Naming the symbol matters: "libasound is too old" is a different problem
/// from "libasound is absent", and only the symbol name distinguishes them.
unsafe fn symbol<T>(handle: *mut c_void, name: &str) -> Result<T, OutputError> {
    let c_name = CString::new(name)
        .map_err(|_| OutputError::Unavailable { detail: format!("bad symbol name '{name}'") })?;
    let pointer = dlsym(handle, c_name.as_ptr());
    if pointer.is_null() {
        return Err(OutputError::Unavailable { detail: format!("libasound has no '{name}'") });
    }
    // SAFETY: the caller asks for the signature it knows the symbol has, and
    // every call site below is against the published ALSA prototypes.
    Ok(std::mem::transmute_copy(&pointer))
}

impl Lib {
    fn load() -> Result<Self, OutputError> {
        // SAFETY: a string literal with a trailing NUL, and every symbol is
        // checked for null before it is used.
        unsafe {
            // The versioned name first: `libasound.so` is in the -dev package
            // and is frequently absent on a machine that can nonetheless play
            // sound.
            let mut handle = std::ptr::null_mut();
            for name in [c"libasound.so.2", c"libasound.so"] {
                handle = dlopen(name.as_ptr(), RTLD_NOW);
                if !handle.is_null() {
                    break;
                }
            }
            if handle.is_null() {
                return Err(OutputError::Unavailable {
                    detail: "libasound.so.2 could not be loaded".to_owned(),
                });
            }
            let lib = Self {
                _handle: handle,
                open: symbol(handle, "snd_pcm_open")?,
                set_params: symbol(handle, "snd_pcm_set_params")?,
                writei: symbol(handle, "snd_pcm_writei")?,
                recover: symbol(handle, "snd_pcm_recover")?,
                drain: symbol(handle, "snd_pcm_drain")?,
                close: symbol(handle, "snd_pcm_close")?,
                prepare: symbol(handle, "snd_pcm_prepare")?,
                strerror: symbol(handle, "snd_strerror")?,
            };
            Ok(lib)
        }
    }

    fn error(&self, code: c_int) -> String {
        // SAFETY: `snd_strerror` returns a static NUL-terminated string for
        // any input, including an unknown code.
        unsafe {
            let pointer = (self.strerror)(code);
            if pointer.is_null() {
                return format!("error {code}");
            }
            std::ffi::CStr::from_ptr(pointer).to_string_lossy().into_owned()
        }
    }
}

// `Lib` deliberately has **no** `Drop`. The handle is leaked for the life of
// the process, because a function pointer taken out of the library may still
// be executing on the audio thread during teardown, and unmapping the code it
// lives in is a segfault with a useless backtrace. One leaked handle is the
// cheaper bug — and the first version of this file called `dlclose` on a null
// pointer in `Drop`, which crashed the test suite on the first machine that
// actually had a sound card.

/// An open ALSA playback device.
pub struct Alsa {
    lib: Lib,
    pcm: *mut Pcm,
    channels: u32,
}

// SAFETY: the PCM handle is used from exactly one thread at a time — the
// `AudioPlayer` moves it into its thread and never shares it — and ALSA's
// documented thread-safety covers one stream per thread.
unsafe impl Send for Alsa {}

impl Alsa {
    /// Opens the default playback device.
    ///
    /// `latency_us` is a request, not a guarantee: ALSA picks the nearest
    /// buffer size its hardware supports.
    pub fn open(sample_rate: u32, channels: u32, latency_us: u32) -> Result<Self, OutputError> {
        let lib = Lib::load()?;
        let name = CString::new("default")
            .map_err(|_| OutputError::Unavailable { detail: "bad device name".to_owned() })?;

        // SAFETY: `pcm` is written by `snd_pcm_open` before it is used, and is
        // only used when the call returned zero.
        unsafe {
            let mut pcm: *mut Pcm = std::ptr::null_mut();
            let rc = (lib.open)(&raw mut pcm, name.as_ptr(), STREAM_PLAYBACK, 0);
            if rc < 0 || pcm.is_null() {
                return Err(OutputError::Unavailable {
                    detail: format!("snd_pcm_open: {}", lib.error(rc)),
                });
            }
            let rc = (lib.set_params)(
                pcm,
                FORMAT_FLOAT_LE,
                ACCESS_RW_INTERLEAVED,
                channels as c_uint,
                sample_rate as c_uint,
                // Soft resampling on: a device that cannot do 48 kHz should
                // still play, slightly worse, rather than refuse.
                1,
                latency_us as c_uint,
            );
            if rc < 0 {
                (lib.close)(pcm);
                return Err(OutputError::Unavailable {
                    detail: format!("snd_pcm_set_params: {}", lib.error(rc)),
                });
            }
            Ok(Self { lib, pcm, channels })
        }
    }

    /// Writes interleaved frames, blocking until the device takes them.
    ///
    /// Recovers from an underrun rather than failing: a dropped buffer is a
    /// click, and a game that stops playing audio because one frame was late
    /// is worse than a click.
    pub fn write(&mut self, samples: &[f32]) -> Result<usize, OutputError> {
        if self.channels == 0 {
            return Ok(0);
        }
        let frames = samples.len() / self.channels as usize;
        let mut written = 0_usize;
        while written < frames {
            let remaining = frames - written;
            let offset = written * self.channels as usize;
            // SAFETY: the slice is in bounds, `remaining` frames is exactly
            // what is left, and the PCM handle is valid until `Drop`.
            let rc = unsafe {
                (self.lib.writei)(self.pcm, samples[offset..].as_ptr().cast::<c_void>(), remaining)
            };
            if rc < 0 {
                // SAFETY: recovering a valid handle from a negative return.
                let recovered = unsafe { (self.lib.recover)(self.pcm, rc as c_int, 1) };
                if recovered < 0 {
                    return Err(OutputError::Device {
                        detail: format!("snd_pcm_writei: {}", self.lib.error(rc as c_int)),
                    });
                }
                continue;
            }
            if rc == 0 {
                // No progress and no error: the device is wedged, and looping
                // here would spin a core forever.
                break;
            }
            written += rc as usize;
        }
        Ok(written)
    }

    /// Plays out whatever is buffered and stops.
    pub fn drain(&mut self) {
        // SAFETY: a valid handle; `snd_pcm_drain` is safe to call once.
        unsafe {
            (self.lib.drain)(self.pcm);
        }
    }

    /// Restarts the stream after an error.
    pub fn prepare(&mut self) -> Result<(), OutputError> {
        // SAFETY: a valid handle.
        let rc = unsafe { (self.lib.prepare)(self.pcm) };
        if rc < 0 {
            return Err(OutputError::Device {
                detail: format!("snd_pcm_prepare: {}", self.lib.error(rc)),
            });
        }
        Ok(())
    }
}

impl Drop for Alsa {
    fn drop(&mut self) {
        if !self.pcm.is_null() {
            // SAFETY: the handle came from `snd_pcm_open` and is closed once.
            unsafe {
                (self.lib.close)(self.pcm);
            }
            self.pcm = std::ptr::null_mut();
        }
    }
}
