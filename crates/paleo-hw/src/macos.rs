//! macOS VideoToolbox backend (milestone 5 of `docs/HW_DECODE.md`).
//!
//! The planned shape: build a `CMVideoFormatDescription` from the `avcC` or
//! `hvcC` record, create a `VTDecompressionSession` requesting 420v or BGRA
//! output, and feed `CMSampleBuffer` values with the packet pts attached. The
//! session's output callback is bridged through a bounded channel, the same
//! shape as the Windows backend, so `decode` stays synchronous for the caller.
//! `CVPixelBufferLockBaseAddress` reads the planes for the shared converter.
//! Seek calls `VTDecompressionSessionFlush` and returns to awaiting-keyframe.
//!
//! Until that lands, the probe reports unavailable and opening falls back to
//! the software backend through the ordinary unsupported-codec error.

use paleo::{VideoCodec, VideoDecoder, VideoTrackInfo};

/// The backend name reported by the facade.
pub(crate) const BACKEND_NAME: &str = "video-toolbox";

/// Reports whether this machine can decode `codec` through VideoToolbox.
pub(crate) fn probe(codec: VideoCodec) -> bool {
    let _ = codec;
    false
}

/// Opens a VideoToolbox decoder for the track.
pub(crate) fn open(info: &VideoTrackInfo) -> paleo::Result<Box<dyn VideoDecoder>> {
    let _ = info;
    Err(paleo::Error::UnsupportedCodec(
        "the VideoToolbox hardware backend is not implemented yet (docs/HW_DECODE.md milestone 5)"
            .to_owned(),
    ))
}
