//! Linux VA-API backend (milestone 4 of `docs/HW_DECODE.md`).
//!
//! The planned shape: load `libva` at runtime so a build never links it, open
//! a DRM render node (`/dev/dri/renderD*`) so decoding works headless, create
//! a config and context for the track's profile, and drive
//! `vaBeginPicture`/`vaRenderPicture`/`vaEndPicture` per packet. Decoded NV12
//! surfaces are read with `vaSyncSurface` plus `vaMapBuffer` and converted by
//! the shared converter. Seek recreates the context and returns to the
//! awaiting-keyframe state.
//!
//! Until that lands, the probe reports unavailable and opening falls back to
//! the software backend through the ordinary unsupported-codec error.

use paleo::{VideoCodec, VideoDecoder, VideoTrackInfo};

/// The backend name reported by the facade.
pub(crate) const BACKEND_NAME: &str = "va-api";

/// Reports whether this machine can decode `codec` through VA-API.
pub(crate) fn probe(codec: VideoCodec) -> bool {
    let _ = codec;
    false
}

/// Opens a VA-API decoder for the track.
pub(crate) fn open(info: &VideoTrackInfo) -> paleo::Result<Box<dyn VideoDecoder>> {
    let _ = info;
    Err(paleo::Error::UnsupportedCodec(
        "the VA-API hardware backend is not implemented yet (docs/HW_DECODE.md milestone 4)"
            .to_owned(),
    ))
}
