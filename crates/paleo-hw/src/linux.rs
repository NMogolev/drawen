//! Linux VA-API backend (`docs/HW_DECODE.md`).
//!
//! `libva` and `libva-drm` are loaded at runtime so a build never links them,
//! and the display opens on a DRM render node (`/dev/dri/renderD*`) so
//! decoding works headless. The hardware decodes macroblocks; this module
//! drives the bitstream plumbing around it — parameter sets, slice headers,
//! POC, the DPB, and reference lists live in [`crate::h264`], and the buffer
//! layouts in [`crate::va`]. One picture is one
//! `vaBeginPicture`/`vaRenderPicture`/`vaEndPicture` submission followed by
//! `vaSyncSurface`, so [`VaDecoder::decode`] stays a synchronous call.
//! Decoded NV12 surfaces are read with `vaDeriveImage` (or a
//! `vaCreateImage`/`vaGetImage` fallback), cropped, and converted by the
//! shared converter. Seek recreates the context and returns to the
//! awaiting-keyframe state.
//!
//! The supported subset is progressive 4:2:0 8-bit H.264; HEVC, VP9, and AV1
//! probe unavailable and fall back to software.

// The va.h ABI is C `int`/`unsigned`; the casts at this boundary are the
// interface, not accidents. The same boundary takes raw pointers to live
// buffers, so implicit borrow-to-pointer coercions are the calling convention.
#![allow(
    clippy::borrow_as_ptr,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ref_as_ptr
)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::ptr;
use std::slice;
use std::time::Duration;

use libloading::Library;
use paleo::{VideoCodec, VideoDecoder, VideoFrame, VideoPacket, VideoTrackInfo};
use rusty_h264_decoder::{DecodeError, Pps, Sps};

use crate::annexb::{self, AvcConfig};
use crate::convert::nv12_to_rgba;
use crate::h264::{self, Dpb, DpbEntry, ParameterSets, PocState, SliceHeader};
use crate::va::{
    self, VA_CONFIG_ATTRIB_RT_FORMAT, VA_ENTRYPOINT_VLD, VA_FOURCC_NV12, VA_INVALID_ID,
    VA_IQ_MATRIX_BUFFER_TYPE, VA_PICTURE_PARAMETER_BUFFER_TYPE, VA_PROFILE_H264_BASELINE,
    VA_PROFILE_H264_CONSTRAINED_BASELINE, VA_PROFILE_H264_HIGH, VA_PROFILE_H264_MAIN,
    VA_PROGRESSIVE, VA_RT_FORMAT_YUV420, VA_SLICE_DATA_BUFFER_TYPE, VA_SLICE_PARAMETER_BUFFER_TYPE,
    VaConfigAttrib, VaImage, VaImageFormat, VaPictureParameterH264,
};

/// The backend name reported by the facade.
pub(crate) const BACKEND_NAME: &str = "va-api";

/// The reorder window depth, matching the software backend's default.
const REORDER_DEPTH: usize = 4;

/// The surface pool cap: the DPB holds at most 16 references, the reorder
/// window a handful more; 24 leaves headroom without hoarding VRAM.
const MAX_SURFACES: usize = 24;

/// `VA_ATTRIB_NOT_SUPPORTED` marks an attribute value the driver cannot do.
const VA_ATTRIB_NOT_SUPPORTED: u32 = 0x8000_0000;

type VaDisplay = *mut c_void;
type VaStatus = i32;

/// The runtime-loaded `libva` entry points this backend calls.
///
/// Function pointers are copied out of `libloading` symbols; the libraries
/// stay alive in the same struct and are dropped after every user of the
/// pointers (the display handle terminates first).
struct VaApi {
    initialize: unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> VaStatus,
    terminate: unsafe extern "C" fn(VaDisplay) -> VaStatus,
    max_num_entrypoints: unsafe extern "C" fn(VaDisplay) -> c_int,
    query_config_entrypoints:
        unsafe extern "C" fn(VaDisplay, i32, *mut i32, *mut c_int) -> VaStatus,
    get_config_attributes:
        unsafe extern "C" fn(VaDisplay, i32, i32, *mut VaConfigAttrib, c_int) -> VaStatus,
    create_config:
        unsafe extern "C" fn(VaDisplay, i32, i32, *mut VaConfigAttrib, c_int, *mut u32) -> VaStatus,
    destroy_config: unsafe extern "C" fn(VaDisplay, u32) -> VaStatus,
    create_surfaces: unsafe extern "C" fn(
        VaDisplay,
        u32,
        u32,
        u32,
        *mut u32,
        u32,
        *mut VaConfigAttrib,
        u32,
    ) -> VaStatus,
    destroy_surfaces: unsafe extern "C" fn(VaDisplay, *mut u32, c_int) -> VaStatus,
    create_context: unsafe extern "C" fn(
        VaDisplay,
        u32,
        c_int,
        c_int,
        c_int,
        *mut u32,
        c_int,
        *mut u32,
    ) -> VaStatus,
    destroy_context: unsafe extern "C" fn(VaDisplay, u32) -> VaStatus,
    create_buffer:
        unsafe extern "C" fn(VaDisplay, u32, i32, u32, u32, *mut c_void, *mut u32) -> VaStatus,
    destroy_buffer: unsafe extern "C" fn(VaDisplay, u32) -> VaStatus,
    map_buffer: unsafe extern "C" fn(VaDisplay, u32, *mut *mut c_void) -> VaStatus,
    unmap_buffer: unsafe extern "C" fn(VaDisplay, u32) -> VaStatus,
    begin_picture: unsafe extern "C" fn(VaDisplay, u32, u32) -> VaStatus,
    render_picture: unsafe extern "C" fn(VaDisplay, u32, *mut u32, c_int) -> VaStatus,
    end_picture: unsafe extern "C" fn(VaDisplay, u32) -> VaStatus,
    sync_surface: unsafe extern "C" fn(VaDisplay, u32) -> VaStatus,
    create_image:
        unsafe extern "C" fn(VaDisplay, *mut VaImageFormat, c_int, c_int, *mut VaImage) -> VaStatus,
    get_image: unsafe extern "C" fn(VaDisplay, u32, c_int, c_int, u32, u32, u32) -> VaStatus,
    derive_image: unsafe extern "C" fn(VaDisplay, u32, *mut VaImage) -> VaStatus,
    destroy_image: unsafe extern "C" fn(VaDisplay, u32) -> VaStatus,
    error_str: unsafe extern "C" fn(VaStatus) -> *const c_char,
    get_display_drm: unsafe extern "C" fn(c_int) -> VaDisplay,
    // The libraries outlive every pointer above; declared last so they drop
    // after the display handle's `Drop` has terminated the display.
    _lib: Library,
    _drm: Library,
}

impl VaApi {
    /// Loads `libva` and `libva-drm` and resolves every entry point.
    fn load() -> Result<Self, libloading::Error> {
        let lib = load_library(&["libva.so.2", "libva.so"])?;
        let drm = load_library(&["libva-drm.so.2", "libva-drm.so"])?;
        // SAFETY: the symbols are C function pointers with the declared
        // signatures; the libraries are kept alive in the returned struct.
        unsafe {
            Ok(Self {
                initialize: *lib.get(b"vaInitialize\0")?,
                terminate: *lib.get(b"vaTerminate\0")?,
                max_num_entrypoints: *lib.get(b"vaMaxNumEntrypoints\0")?,
                query_config_entrypoints: *lib.get(b"vaQueryConfigEntrypoints\0")?,
                get_config_attributes: *lib.get(b"vaGetConfigAttributes\0")?,
                create_config: *lib.get(b"vaCreateConfig\0")?,
                destroy_config: *lib.get(b"vaDestroyConfig\0")?,
                create_surfaces: *lib.get(b"vaCreateSurfaces\0")?,
                destroy_surfaces: *lib.get(b"vaDestroySurfaces\0")?,
                create_context: *lib.get(b"vaCreateContext\0")?,
                destroy_context: *lib.get(b"vaDestroyContext\0")?,
                create_buffer: *lib.get(b"vaCreateBuffer\0")?,
                destroy_buffer: *lib.get(b"vaDestroyBuffer\0")?,
                map_buffer: *lib.get(b"vaMapBuffer\0")?,
                unmap_buffer: *lib.get(b"vaUnmapBuffer\0")?,
                begin_picture: *lib.get(b"vaBeginPicture\0")?,
                render_picture: *lib.get(b"vaRenderPicture\0")?,
                end_picture: *lib.get(b"vaEndPicture\0")?,
                sync_surface: *lib.get(b"vaSyncSurface\0")?,
                create_image: *lib.get(b"vaCreateImage\0")?,
                get_image: *lib.get(b"vaGetImage\0")?,
                derive_image: *lib.get(b"vaDeriveImage\0")?,
                destroy_image: *lib.get(b"vaDestroyImage\0")?,
                error_str: *lib.get(b"vaErrorStr\0")?,
                get_display_drm: *drm.get(b"vaGetDisplayDRM\0")?,
                _lib: lib,
                _drm: drm,
            })
        }
    }
}

/// Tries each soname in order, returning the last load error on failure.
fn load_library(names: &[&str]) -> Result<Library, libloading::Error> {
    let mut last = None;
    for name in names {
        // SAFETY: loading a system library by soname; constructors of libva
        // are side-effect free.
        match unsafe { Library::new(name) } {
            Ok(lib) => return Ok(lib),
            Err(error) => last = Some(error),
        }
    }
    Err(last.expect("at least one soname"))
}

/// An initialized VA display on a DRM render node, with its libraries.
struct VaDisplayHandle {
    api: VaApi,
    display: VaDisplay,
    /// The render node stays open for the display's lifetime.
    _drm: File,
}

impl VaDisplayHandle {
    /// Opens the first usable `/dev/dri/renderD*` node and initializes VA.
    fn open() -> Result<Self, String> {
        let api = VaApi::load().map_err(|error| format!("cannot load libva: {error}"))?;
        let mut nodes: Vec<_> = fs::read_dir("/dev/dri")
            .map_err(|error| format!("no DRM render nodes: {error}"))?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name();
                name.to_str()?
                    .starts_with("renderD")
                    .then_some(entry.path())
            })
            .collect();
        nodes.sort();
        for node in nodes {
            let Ok(file) = OpenOptions::new().read(true).write(true).open(&node) else {
                continue;
            };
            // SAFETY: the fd stays open in `file`; the display is terminated
            // in `Drop` before the file closes.
            let display = unsafe { (api.get_display_drm)(file.as_raw_fd()) };
            if display.is_null() {
                continue;
            }
            let mut major = 0;
            let mut minor = 0;
            // SAFETY: `display` is a fresh DRM display from this process.
            let status = unsafe { (api.initialize)(display, &mut major, &mut minor) };
            if status == 0 {
                return Ok(Self {
                    api,
                    display,
                    _drm: file,
                });
            }
        }
        Err("no usable DRM render node for VA-API".to_owned())
    }
}

impl Drop for VaDisplayHandle {
    fn drop(&mut self) {
        // SAFETY: the display was initialized by `open` and is used no more.
        unsafe { (self.api.terminate)(self.display) };
    }
}

/// Reports whether this machine can decode `codec` through VA-API.
pub(crate) fn probe(codec: VideoCodec) -> bool {
    if codec != VideoCodec::H264 {
        return false;
    }
    let Ok(handle) = VaDisplayHandle::open() else {
        return false;
    };
    [
        VA_PROFILE_H264_HIGH,
        VA_PROFILE_H264_MAIN,
        VA_PROFILE_H264_CONSTRAINED_BASELINE,
        VA_PROFILE_H264_BASELINE,
    ]
    .iter()
    .any(|&profile| profile_supported(&handle, profile))
}

/// Opens a VA-API decoder configured from the track metadata.
pub(crate) fn open(info: &VideoTrackInfo) -> paleo::Result<Box<dyn VideoDecoder>> {
    if info.codec() != VideoCodec::H264 {
        return Err(paleo::Error::UnsupportedCodec(
            "the VA-API backend decodes H.264 only".to_owned(),
        ));
    }
    let config = info
        .avc_decoder_config()
        .and_then(AvcConfig::parse)
        .ok_or_else(|| {
            paleo::Error::UnsupportedCodec(
                "hardware decode needs the container configuration record (avcC)".to_owned(),
            )
        })?;
    let mut sets = ParameterSets::new();
    for nal in config.sps.iter().chain(config.pps.iter()) {
        sets.ingest(nal).map_err(|error| {
            paleo::Error::UnsupportedCodec(format!(
                "the H.264 stream is outside the VA-API subset: {error:?}"
            ))
        })?;
    }
    let sps = sets
        .first_sps()
        .ok_or_else(|| paleo::Error::UnsupportedCodec("the avcC record carries no SPS".to_owned()))?
        .clone();
    let display = VaDisplayHandle::open().map_err(paleo::Error::UnsupportedCodec)?;
    let session = VaSession::create(display, &sps)?;
    Ok(Box::new(VaDecoder {
        session,
        length_size: config.length_size,
        sets,
        geometry: sps,
        poc: PocState::default(),
        dpb: Dpb::default(),
        pending: Vec::new(),
        slots: Vec::new(),
        awaiting_keyframe: true,
        scratch: Vec::new(),
        rgba: Vec::new(),
    }))
}

/// Reports whether a profile offers VLD with a YUV420 render target.
fn profile_supported(handle: &VaDisplayHandle, profile: i32) -> bool {
    let api = &handle.api;
    let display = handle.display;
    // SAFETY: the display is initialized; the entrypoint list is sized by
    // the driver's own maximum.
    unsafe {
        let max = (api.max_num_entrypoints)(display).max(0) as usize;
        let mut entrypoints = vec![0i32; max];
        let mut count = 0;
        if (api.query_config_entrypoints)(display, profile, entrypoints.as_mut_ptr(), &mut count)
            != 0
        {
            return false;
        }
        if !entrypoints[..(count.max(0) as usize).min(max)].contains(&VA_ENTRYPOINT_VLD) {
            return false;
        }
        let mut attrib = VaConfigAttrib {
            kind: VA_CONFIG_ATTRIB_RT_FORMAT,
            value: 0,
        };
        if (api.get_config_attributes)(display, profile, VA_ENTRYPOINT_VLD, &mut attrib, 1) != 0 {
            return false;
        }
        attrib.value & VA_ATTRIB_NOT_SUPPORTED == 0 && attrib.value & VA_RT_FORMAT_YUV420 != 0
    }
}

/// Picks the first profile the driver can decode: the SPS's own profile,
/// then the common fallbacks.
fn select_profile(handle: &VaDisplayHandle, sps: &Sps) -> Option<i32> {
    let exact = match sps.profile_idc {
        66 => VA_PROFILE_H264_BASELINE,
        100 => VA_PROFILE_H264_HIGH,
        _ => VA_PROFILE_H264_MAIN,
    };
    let mut candidates = vec![exact];
    for profile in [
        VA_PROFILE_H264_MAIN,
        VA_PROFILE_H264_HIGH,
        VA_PROFILE_H264_CONSTRAINED_BASELINE,
        VA_PROFILE_H264_BASELINE,
    ] {
        if !candidates.contains(&profile) {
            candidates.push(profile);
        }
    }
    candidates
        .into_iter()
        .find(|&profile| profile_supported(handle, profile))
}

/// The driver-side session: config, context, and the surface pool.
struct VaSession {
    config_id: u32,
    context_id: u32,
    surfaces: Vec<u32>,
    coded_width: usize,
    coded_height: usize,
    // Declared last: the context, surfaces, and config are destroyed before
    // the display terminates.
    display: VaDisplayHandle,
}

impl VaSession {
    /// Creates the config, surface pool, and decode context for the stream.
    fn create(display: VaDisplayHandle, sps: &Sps) -> paleo::Result<Self> {
        let unsupported = |what: &str, status: VaStatus| {
            paleo::Error::UnsupportedCodec(format!("{what}: {}", va_message(&display.api, status)))
        };
        let profile = select_profile(&display, sps).ok_or_else(|| {
            paleo::Error::UnsupportedCodec(
                "no VA-API H.264 decode profile with YUV420 output on this machine".to_owned(),
            )
        })?;
        let api = &display.api;
        let dpy = display.display;
        let mut attrib = VaConfigAttrib {
            kind: VA_CONFIG_ATTRIB_RT_FORMAT,
            value: VA_RT_FORMAT_YUV420,
        };
        let mut config_id = VA_INVALID_ID;
        // SAFETY: the display is initialized; the attribute describes the
        // render-target format the surfaces are created with.
        let status = unsafe {
            (api.create_config)(
                dpy,
                profile,
                VA_ENTRYPOINT_VLD,
                &mut attrib,
                1,
                &mut config_id,
            )
        };
        if status != 0 {
            return Err(unsupported("vaCreateConfig failed", status));
        }
        let coded_width = sps.pic_width_in_mbs * 16;
        let coded_height = sps.pic_height_in_mbs * 16;
        let count = (sps.max_num_ref_frames as usize + REORDER_DEPTH + 2).min(MAX_SURFACES);
        let mut surfaces = vec![VA_INVALID_ID; count];
        // SAFETY: the config is live; the surface array holds `count` ids.
        let status = unsafe {
            (api.create_surfaces)(
                dpy,
                VA_RT_FORMAT_YUV420,
                coded_width as u32,
                coded_height as u32,
                surfaces.as_mut_ptr(),
                count as u32,
                ptr::null_mut(),
                0,
            )
        };
        if status != 0 {
            // SAFETY: the config was created above.
            unsafe { (api.destroy_config)(dpy, config_id) };
            return Err(unsupported("vaCreateSurfaces failed", status));
        }
        let mut context_id = VA_INVALID_ID;
        // SAFETY: the config and surfaces are live; every surface is a
        // render target so any of them can receive a decoded picture.
        let status = unsafe {
            (api.create_context)(
                dpy,
                config_id,
                coded_width as c_int,
                coded_height as c_int,
                VA_PROGRESSIVE,
                surfaces.as_mut_ptr(),
                count as c_int,
                &mut context_id,
            )
        };
        if status != 0 {
            // SAFETY: the surfaces and config were created above.
            unsafe {
                (api.destroy_surfaces)(dpy, surfaces.as_mut_ptr(), count as c_int);
                (api.destroy_config)(dpy, config_id);
            }
            return Err(unsupported("vaCreateContext failed", status));
        }
        Ok(Self {
            config_id,
            context_id,
            surfaces,
            coded_width,
            coded_height,
            display,
        })
    }

    /// Recreates the decode context after a seek; the surfaces survive.
    fn recreate_context(&mut self) {
        let api = &self.display.api;
        let dpy = self.display.display;
        // SAFETY: the old context is destroyed before the new one is created
        // over the same config and render targets.
        unsafe {
            if self.context_id != VA_INVALID_ID {
                (api.destroy_context)(dpy, self.context_id);
            }
            self.context_id = VA_INVALID_ID;
            let mut context_id = VA_INVALID_ID;
            let status = (api.create_context)(
                dpy,
                self.config_id,
                self.coded_width as c_int,
                self.coded_height as c_int,
                VA_PROGRESSIVE,
                self.surfaces.as_mut_ptr(),
                self.surfaces.len() as c_int,
                &mut context_id,
            );
            if status == 0 {
                self.context_id = context_id;
            }
        }
    }
}

impl Drop for VaSession {
    fn drop(&mut self) {
        let api = &self.display.api;
        let dpy = self.display.display;
        // SAFETY: every id was created by `create`; the display handle drops
        // (and terminates) after this body.
        unsafe {
            if self.context_id != VA_INVALID_ID {
                (api.destroy_context)(dpy, self.context_id);
            }
            (api.destroy_surfaces)(
                dpy,
                self.surfaces.as_mut_ptr(),
                self.surfaces.len() as c_int,
            );
            if self.config_id != VA_INVALID_ID {
                (api.destroy_config)(dpy, self.config_id);
            }
        }
    }
}

/// A synchronous [`VideoDecoder`] over one VA-API decode context.
struct VaDecoder {
    session: VaSession,
    length_size: usize,
    sets: ParameterSets,
    /// The SPS the session was sized from; a geometry change needs a new
    /// session, so readback crops with these fields.
    geometry: Sps,
    poc: PocState,
    dpb: Dpb,
    /// Decoded pictures awaiting presentation order: `(poc, surface)`.
    pending: Vec<(i32, u32)>,
    /// Container timestamps in decode order, assigned to output pictures in
    /// display order exactly like the software backend.
    slots: Vec<Duration>,
    awaiting_keyframe: bool,
    /// Concatenated raw slice NAL bytes for the current submission.
    scratch: Vec<u8>,
    rgba: Vec<u8>,
}

/// One packet's parsed picture: slice NALs, headers, and parameter sets.
struct Picture<'a> {
    slices: Vec<&'a [u8]>,
    headers: Vec<SliceHeader>,
    sps: Sps,
    pps: Pps,
}

impl VaDecoder {
    /// Ingests parameter sets and parses every slice header of a packet.
    ///
    /// Returns `None` when the packet carries no picture (parameter sets or
    /// SEI only). The first header carries the picture-level state; the rest
    /// must describe the same picture at the session's fixed geometry.
    fn parse_picture<'a>(&mut self, data: &'a [u8]) -> paleo::Result<Option<Picture<'a>>> {
        let mut slices: Vec<&[u8]> = Vec::new();
        let mut ingest_error = None;
        annexb::for_each_nal(data, self.length_size, |nal| {
            match nal.first().map(|byte| byte & 0x1f) {
                Some(7 | 8) => {
                    if let Err(error) = self.sets.ingest(nal) {
                        ingest_error = Some(error);
                        return true;
                    }
                }
                Some(1 | 5) => slices.push(nal),
                _ => {}
            }
            false
        });
        if let Some(error) = ingest_error {
            return Err(decode_error(&error));
        }
        if slices.is_empty() {
            return Ok(None);
        }
        let mut headers = Vec::with_capacity(slices.len());
        let mut sps = None;
        let mut pps = None;
        for &nal in &slices {
            let (header, seq_params, pic_params) =
                h264::parse_slice_header(nal, &self.sets).map_err(|error| decode_error(&error))?;
            if sps.is_none() {
                sps = Some(seq_params.clone());
                pps = Some(pic_params.clone());
            }
            headers.push(header);
        }
        let sps = sps.expect("at least one slice");
        let pps = pps.expect("at least one slice");
        let first = &headers[0];
        for header in &headers[1..] {
            if header.frame_num != first.frame_num
                || header.is_idr != first.is_idr
                || header.poc_lsb != first.poc_lsb
                || header.slice_type != first.slice_type
            {
                return Err(paleo::Error::Decode(
                    "a packet mixes slices of different pictures".to_owned(),
                ));
            }
        }
        if sps.pic_width_in_mbs * 16 != self.session.coded_width
            || sps.pic_height_in_mbs * 16 != self.session.coded_height
        {
            return Err(paleo::Error::Decode(
                "the stream resolution changed; a hardware session is fixed-size".to_owned(),
            ));
        }
        Ok(Some(Picture {
            slices,
            headers,
            sps,
            pps,
        }))
    }
}

impl VideoDecoder for VaDecoder {
    fn decode(&mut self, packet: &VideoPacket) -> paleo::Result<Vec<VideoFrame>> {
        let Some(picture) = self.parse_picture(packet.data())? else {
            return Ok(Vec::new());
        };
        let Picture {
            slices,
            headers,
            sps,
            pps,
        } = picture;
        let first = &headers[0];

        if self.awaiting_keyframe {
            if !first.is_idr {
                return Ok(Vec::new());
            }
            self.awaiting_keyframe = false;
        }

        // An IDR starts a new presentation sequence: buffered pictures from
        // the previous GOP must be emitted first (their POC sorts before 0).
        let mut ready = Vec::new();
        if first.is_idr {
            self.drain_pending_into(&mut ready);
            self.dpb.clear();
        }
        if first.redundant {
            // An alternative representation the primary decoder discards.
            return self.convert_ready(ready);
        }

        let curr_poc = self.poc.compute_poc(
            &sps,
            first.is_idr,
            first.nal_ref_idc,
            first.frame_num,
            first.poc_lsb,
            first.delta_poc_bottom,
        );
        let max_frame_num = 1u32 << sps.log2_max_frame_num;
        let lists: Vec<_> = headers
            .iter()
            .map(|header| {
                h264::build_ref_lists(&self.dpb, header, curr_poc, max_frame_num)
                    .map_err(|error| decode_error(&error))
            })
            .collect::<paleo::Result<_>>()?;
        let surface = self.free_surface().ok_or_else(|| {
            paleo::Error::Decode("the VA-API surface pool is exhausted".to_owned())
        })?;

        let pic =
            va::fill_picture_parameter(&sps, &pps, first, surface, curr_poc, self.dpb.entries());
        let iq = va::fill_iq_matrix(&sps, &pps);
        self.submit_picture(surface, &pic, &iq, &headers, &lists, &slices)?;
        // SAFETY: the picture was submitted and ended; the surface holds the
        // reconstructed frame once the sync returns.
        let status = unsafe {
            (self.session.display.api.sync_surface)(self.session.display.display, surface)
        };
        if status != 0 {
            return Err(va_decode_error(
                &self.session.display.api,
                status,
                "vaSyncSurface failed",
            ));
        }

        // Marking runs after the picture is decoded, exactly like the
        // software decoder: the reference lists above were built from the
        // pre-marking DPB.
        self.dpb.mark_and_insert(
            DpbEntry {
                surface,
                frame_num: first.frame_num,
                poc: curr_poc,
                long_term: false,
                lt_idx: 0,
            },
            &first.marking,
            max_frame_num,
            sps.max_num_ref_frames.max(1) as usize,
        );

        self.pending.push((curr_poc, surface));
        self.slots.push(packet.pts());
        while self.pending.len() > REORDER_DEPTH {
            ready.push(self.pop_earliest());
        }
        self.convert_ready(ready)
    }

    fn flush(&mut self) -> Vec<VideoFrame> {
        let mut ready = Vec::new();
        self.drain_pending_into(&mut ready);
        self.convert_ready(ready).unwrap_or_default()
    }

    fn reset(&mut self) {
        // A fresh context drops every driver-side reference; the surface
        // pool survives. A failed recreation leaves an invalid context, so
        // the next decode reports an ordinary decode error.
        self.session.recreate_context();
        self.dpb.clear();
        self.pending.clear();
        self.slots.clear();
        self.poc = PocState::default();
        self.awaiting_keyframe = true;
    }

    fn is_keyframe_data(&self, data: &[u8]) -> bool {
        annexb::h264_is_keyframe(data, self.length_size)
    }

    fn is_awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe
    }
}

impl VaDecoder {
    /// Finds a surface that is neither a DPB reference nor awaiting output.
    fn free_surface(&self) -> Option<u32> {
        self.session.surfaces.iter().copied().find(|&surface| {
            !self
                .dpb
                .entries()
                .iter()
                .any(|entry| entry.surface == surface)
                && !self.pending.iter().any(|&(_, busy)| busy == surface)
        })
    }

    /// Submits one picture: picture and IQ parameters, every slice's
    /// parameters, and one concatenated raw-NAL data buffer.
    fn submit_picture(
        &mut self,
        surface: u32,
        pic: &VaPictureParameterH264,
        iq: &va::VaIQMatrixH264,
        headers: &[SliceHeader],
        lists: &[h264::RefLists],
        slices: &[&[u8]],
    ) -> paleo::Result<()> {
        let Self {
            session, scratch, ..
        } = self;
        let handle = &session.display;
        let api = &handle.api;
        let dpy = handle.display;
        let context = session.context_id;
        let dpb = self.dpb.entries();

        scratch.clear();
        let mut offsets = Vec::with_capacity(slices.len());
        for nal in slices {
            offsets.push(scratch.len() as u32);
            scratch.extend_from_slice(nal);
        }

        let mut buffers: Vec<u32> = Vec::new();
        let mut begun = false;
        let outcome = (|| -> Result<(), VaStatus> {
            // SAFETY: every buffer is created over live data for this
            // submission, rendered once, and destroyed below; the context is
            // live and no other submission is in flight.
            unsafe {
                buffers.push(create_buffer(
                    api,
                    dpy,
                    context,
                    VA_PICTURE_PARAMETER_BUFFER_TYPE,
                    (pic as *const VaPictureParameterH264).cast(),
                    size_of::<VaPictureParameterH264>() as u32,
                )?);
                buffers.push(create_buffer(
                    api,
                    dpy,
                    context,
                    VA_IQ_MATRIX_BUFFER_TYPE,
                    (iq as *const va::VaIQMatrixH264).cast(),
                    size_of::<va::VaIQMatrixH264>() as u32,
                )?);
                for (i, header) in headers.iter().enumerate() {
                    let slice = va::fill_slice_parameter(
                        header,
                        dpb,
                        &lists[i].list0,
                        &lists[i].list1,
                        slices[i].len() as u32,
                        offsets[i],
                    );
                    buffers.push(create_buffer(
                        api,
                        dpy,
                        context,
                        VA_SLICE_PARAMETER_BUFFER_TYPE,
                        (&slice as *const va::VaSliceParameterH264).cast(),
                        size_of::<va::VaSliceParameterH264>() as u32,
                    )?);
                }
                buffers.push(create_buffer(
                    api,
                    dpy,
                    context,
                    VA_SLICE_DATA_BUFFER_TYPE,
                    scratch.as_ptr().cast(),
                    scratch.len() as u32,
                )?);
                check((api.begin_picture)(dpy, context, surface))?;
                begun = true;
                check((api.render_picture)(
                    dpy,
                    context,
                    buffers.as_mut_ptr(),
                    buffers.len() as c_int,
                ))?;
                check((api.end_picture)(dpy, context))?;
                Ok(())
            }
        })();
        // SAFETY: the buffers were created above; a begun picture is ended
        // even on failure so the context does not stay mid-submission.
        unsafe {
            if begun && outcome.is_err() {
                let _ = (api.end_picture)(dpy, context);
            }
            for id in buffers {
                let _ = (api.destroy_buffer)(dpy, id);
            }
        }
        outcome.map_err(|status| va_decode_error(api, status, "VA-API picture submission failed"))
    }

    /// Removes every buffered picture in presentation order.
    fn drain_pending_into(&mut self, out: &mut Vec<(Duration, u32)>) {
        self.pending.sort_by_key(|&(poc, _)| poc);
        let mut pending = std::mem::take(&mut self.pending);
        out.extend(
            pending
                .drain(..)
                .map(|(_, surface)| (self.take_slot(), surface)),
        );
        self.pending = pending;
    }

    /// Removes the picture with the smallest `PicOrderCnt`.
    fn pop_earliest(&mut self) -> (Duration, u32) {
        let mut earliest = 0;
        for (index, &(poc, _)) in self.pending.iter().enumerate() {
            if poc < self.pending[earliest].0 {
                earliest = index;
            }
        }
        let (_, surface) = self.pending.swap_remove(earliest);
        (self.take_slot(), surface)
    }

    /// Takes the smallest unassigned timestamp.
    fn take_slot(&mut self) -> Duration {
        let mut earliest = 0;
        for (index, slot) in self.slots.iter().enumerate() {
            if *slot < self.slots[earliest] {
                earliest = index;
            }
        }
        self.slots.swap_remove(earliest)
    }

    /// Reads back and converts every ready picture.
    fn convert_ready(&mut self, ready: Vec<(Duration, u32)>) -> paleo::Result<Vec<VideoFrame>> {
        let mut frames = Vec::with_capacity(ready.len());
        for (pts, surface) in ready {
            frames.push(self.read_surface(surface, pts)?);
        }
        Ok(frames)
    }

    /// Reads one decoded surface as NV12 and converts the cropped picture.
    ///
    /// `vaDeriveImage` is the zero-copy path; drivers that cannot derive an
    /// NV12 image fall back to `vaCreateImage` + `vaGetImage`.
    fn read_surface(&mut self, surface: u32, pts: Duration) -> paleo::Result<VideoFrame> {
        let dpy = self.session.display.display;
        // SAFETY: `VaImage` is plain integer fields; zero is a valid empty
        // value the driver overwrites.
        let mut image: VaImage = unsafe { std::mem::zeroed() };
        // SAFETY: the surface holds a synced decoded picture.
        let status = unsafe { (self.session.display.api.derive_image)(dpy, surface, &mut image) };
        let usable = status == 0 && image.format.fourcc == VA_FOURCC_NV12 && image.num_planes == 2;
        if !usable {
            let api = &self.session.display.api;
            // SAFETY: a successful derive produced an image to destroy; the
            // created image copies the surface into NV12.
            unsafe {
                if status == 0 {
                    let _ = (api.destroy_image)(dpy, image.image_id);
                }
                let mut format = VaImageFormat::nv12();
                let status = (api.create_image)(
                    dpy,
                    &mut format,
                    self.session.coded_width as c_int,
                    self.session.coded_height as c_int,
                    &mut image,
                );
                if status != 0 {
                    return Err(va_decode_error(api, status, "vaCreateImage failed"));
                }
                let status = (api.get_image)(
                    dpy,
                    surface,
                    0,
                    0,
                    self.session.coded_width as u32,
                    self.session.coded_height as u32,
                    image.image_id,
                );
                if status != 0 {
                    let _ = (api.destroy_image)(dpy, image.image_id);
                    return Err(va_decode_error(api, status, "vaGetImage failed"));
                }
            }
        }
        let frame = self.map_and_convert(&image, pts);
        // SAFETY: the image (derived or created) is destroyed after its
        // buffer is unmapped.
        unsafe { (self.session.display.api.destroy_image)(dpy, image.image_id) };
        frame
    }

    /// Maps the image buffer, crops the NV12 planes, and converts to RGBA.
    fn map_and_convert(&mut self, image: &VaImage, pts: Duration) -> paleo::Result<VideoFrame> {
        let dpy = self.session.display.display;
        let mut mapped: *mut c_void = ptr::null_mut();
        // SAFETY: the image buffer is live; the mapping is released below.
        let status = unsafe { (self.session.display.api.map_buffer)(dpy, image.buf, &mut mapped) };
        if status != 0 {
            return Err(va_decode_error(
                &self.session.display.api,
                status,
                "vaMapBuffer failed",
            ));
        }
        // SAFETY: the driver reports the mapped size; the mapping stays live
        // until `vaUnmapBuffer` below.
        let data = unsafe { slice::from_raw_parts(mapped.cast::<u8>(), image.data_size as usize) };
        let result = self.convert_planes(image, data, pts);
        // SAFETY: the buffer was mapped above.
        unsafe { (self.session.display.api.unmap_buffer)(dpy, image.buf) };
        result
    }

    /// Crops and converts the mapped NV12 planes.
    fn convert_planes(
        &mut self,
        image: &VaImage,
        data: &[u8],
        pts: Duration,
    ) -> paleo::Result<VideoFrame> {
        let width = self.geometry.display_width();
        let height = self.geometry.display_height();
        if width < 2 || height < 2 || image.num_planes < 2 {
            return Err(paleo::Error::Decode(
                "the VA-API image has an unexpected layout".to_owned(),
            ));
        }
        // 4:2:0 progressive crop units are two luma samples; the chroma
        // plane moves one sample per crop unit vertically.
        let crop_left = self.geometry.frame_crop_left as usize * 2;
        let crop_top = self.geometry.frame_crop_top as usize;
        let y_pitch = image.pitches[0] as usize;
        let uv_pitch = image.pitches[1] as usize;
        let bad_layout =
            || paleo::Error::Decode("the VA-API image layout exceeds its buffer".to_owned());
        let y_start = (image.offsets[0] as usize)
            .checked_add(crop_top * 2 * y_pitch)
            .and_then(|offset| offset.checked_add(crop_left))
            .ok_or_else(bad_layout)?;
        let uv_start = (image.offsets[1] as usize)
            .checked_add(crop_top * uv_pitch)
            .and_then(|offset| offset.checked_add(crop_left))
            .ok_or_else(bad_layout)?;
        let y_len = (height - 1)
            .checked_mul(y_pitch)
            .and_then(|len| len.checked_add(width))
            .ok_or_else(bad_layout)?;
        let uv_len = (height / 2 - 1)
            .checked_mul(uv_pitch)
            .and_then(|len| len.checked_add(width))
            .ok_or_else(bad_layout)?;
        let y = data.get(y_start..y_start + y_len).ok_or_else(bad_layout)?;
        let uv = data
            .get(uv_start..uv_start + uv_len)
            .ok_or_else(bad_layout)?;
        let mut rgba = std::mem::take(&mut self.rgba);
        nv12_to_rgba(width, height, y, y_pitch, uv, uv_pitch, &mut rgba);
        self.rgba = rgba;
        if self.rgba.len() != width * height * 4 {
            return Err(paleo::Error::Decode(
                "the VA-API image planes are too small for the picture".to_owned(),
            ));
        }
        VideoFrame::new(
            pts,
            u32::try_from(width)
                .map_err(|_| paleo::Error::Decode("oversized video width".to_owned()))?,
            u32::try_from(height)
                .map_err(|_| paleo::Error::Decode("oversized video height".to_owned()))?,
            self.rgba.clone(),
        )
    }
}

/// Creates one buffer over caller data, returning its id or the raw status.
///
/// # Safety
///
/// The context must be live and `data` must point to `size` readable bytes.
unsafe fn create_buffer(
    api: &VaApi,
    display: VaDisplay,
    context: u32,
    kind: i32,
    data: *const c_void,
    size: u32,
) -> Result<u32, VaStatus> {
    let mut id = VA_INVALID_ID;
    // SAFETY: the caller guarantees a live context and readable `data`.
    let status =
        unsafe { (api.create_buffer)(display, context, kind, size, 1, data.cast_mut(), &mut id) };
    if status == 0 { Ok(id) } else { Err(status) }
}

/// Turns a raw VA status into a `Result`.
fn check(status: VaStatus) -> Result<(), VaStatus> {
    if status == 0 { Ok(()) } else { Err(status) }
}

/// Formats a VA status with the driver's own error string.
fn va_message(api: &VaApi, status: VaStatus) -> String {
    // SAFETY: vaErrorStr returns a static C string for every status.
    unsafe { CStr::from_ptr((api.error_str)(status)) }
        .to_string_lossy()
        .into_owned()
}

/// Maps a decode-time VA failure to a decode error.
fn va_decode_error(api: &VaApi, status: VaStatus, what: &str) -> paleo::Error {
    paleo::Error::Decode(format!("{what}: {}", va_message(api, status)))
}

/// Maps a bitstream rejection to a decode error.
fn decode_error(error: &DecodeError) -> paleo::Error {
    paleo::Error::Decode(format!(
        "the H.264 bitstream is outside the VA-API subset: {error:?}"
    ))
}
