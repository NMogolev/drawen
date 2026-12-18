//! Platform hardware video decoding for Paleo.
//!
//! This crate is the low-level boundary that owns the native decoder sessions
//! and every `unsafe` operation they need. It implements the ordinary
//! [`paleo::VideoDecoder`] contract, so a player cannot tell a hardware picture
//! from a software one: synchronous calls in, RGBA pictures out.
//!
//! The backends follow one shape on all three platforms Drawen targets
//! (see `docs/HW_DECODE.md`):
//!
//! - Windows: a Media Foundation hardware MFT bound to a D3D11 device.
//! - Linux: VA-API through a runtime-loaded `libva`.
//! - macOS: a `VideoToolbox` decompression session.
//!
//! [`probe`] answers whether this machine can decode a codec in hardware;
//! [`open`] creates the session. Both failures are ordinary
//! [`paleo::Error::UnsupportedCodec`] values so a selector can fall back to a
//! software backend without special cases.

#![cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]

mod annexb;
mod convert;

// The VA-API bookkeeping (bitstream parsing and buffer layouts) is plain
// data and logic, so it compiles under `cfg(test)` on every host too.
#[cfg(any(target_os = "linux", test))]
mod h264;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", test))]
mod va;
#[cfg(windows)]
mod windows;

use paleo::{VideoCodec, VideoDecoder, VideoTrackInfo};

/// Returns the platform backend this build uses, or `"none"` off the three
/// supported platforms.
#[must_use]
pub const fn backend_name() -> &'static str {
    #[cfg(windows)]
    return windows::BACKEND_NAME;
    #[cfg(target_os = "linux")]
    return linux::BACKEND_NAME;
    #[cfg(target_os = "macos")]
    return macos::BACKEND_NAME;
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    return "none";
}

/// Reports whether this machine can decode `codec` in hardware.
///
/// The probe is a driver question, not a build question: it succeeds only when
/// the platform decoder enumerates the codec. It allocates nothing persistent.
#[must_use]
pub fn probe(codec: VideoCodec) -> bool {
    #[cfg(windows)]
    return windows::probe(codec);
    #[cfg(target_os = "linux")]
    return linux::probe(codec);
    #[cfg(target_os = "macos")]
    return macos::probe(codec);
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = codec;
        false
    }
}

/// Opens a hardware decoder configured from the track metadata.
///
/// The returned decoder starts in the awaiting-keyframe state, exactly like
/// the software backends.
///
/// # Errors
///
/// Returns [`paleo::Error::UnsupportedCodec`] when this machine has no hardware
/// decoder for the track's codec, and [`paleo::Error::Decode`] when the session
/// cannot be configured.
pub fn open(info: &VideoTrackInfo) -> paleo::Result<Box<dyn VideoDecoder>> {
    #[cfg(windows)]
    return windows::open(info);
    #[cfg(target_os = "linux")]
    return linux::open(info);
    #[cfg(target_os = "macos")]
    return macos::open(info);
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = info;
        Err(paleo::Error::UnsupportedCodec(
            "this platform has no hardware decode backend".to_owned(),
        ))
    }
}
