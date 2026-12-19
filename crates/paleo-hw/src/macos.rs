//! macOS `VideoToolbox` backend (milestone 5 of `docs/HW_DECODE.md`).
//!
//! A `VTDecompressionSession` is created from the track's `avcC`/`hvcC`
//! parameter sets and asked for hardware decode with NV12 (420v) output.
//! Packets are fed as `CMSampleBuffer` values in length-prefixed framing —
//! the framing MP4 already carries — and the session's output callback
//! collects retained pixel buffers behind a mutex. `decode` waits for the
//! session to settle after every packet, so the caller sees the ordinary
//! synchronous [`VideoDecoder`] contract. `VideoToolbox` has no flush call, so
//! seek tears the session down and `decode` builds a fresh one on the next
//! keyframe, returning to the awaiting-keyframe state.

use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use paleo::{VideoCodec, VideoDecoder, VideoFrame, VideoPacket, VideoTrackInfo};

use crate::annexb::{self, AvcConfig, HevcConfig};
use crate::convert::nv12_to_rgba;

/// The backend name reported by the facade.
pub(crate) const BACKEND_NAME: &str = "video-toolbox";

type OSStatus = i32;
type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFStringRef = *const c_void;
type CFBooleanRef = *const c_void;
type CMVideoFormatDescriptionRef = *const c_void;
type CMBlockBufferRef = *const c_void;
type CMSampleBufferRef = *const c_void;
type CVPixelBufferRef = *mut c_void;
type VTDecompressionSessionRef = *mut c_void;

/// `kCMVideoCodecType_H264` ('avc1').
const CODEC_H264: u32 = 0x6176_6331;
/// `kCMVideoCodecType_HEVC` ('hvc1').
const CODEC_HEVC: u32 = 0x6876_6331;
/// `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange` ('420v'), limited-range
/// NV12 — the layout the shared converter expects.
const PIXEL_FORMAT_420V: u32 = 0x3432_3076;
/// `kCFNumberSInt32Type`.
const CF_NUMBER_SINT32: isize = 3;
/// `kCMTimeFlags_Valid`.
const CM_TIME_VALID: u32 = 1;
/// `kCVPixelBufferLock_ReadOnly`.
const CV_LOCK_READ_ONLY: u64 = 1;
/// One billion nanoseconds per second, the timescale of every pts we attach.
const NANOS_TIMESCALE: i32 = 1_000_000_000;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

impl CMTime {
    /// `kCMTimeInvalid`.
    const INVALID: Self = Self {
        value: 0,
        timescale: 0,
        flags: 0,
        epoch: 0,
    };
}

#[repr(C)]
struct CMSampleTimingInfo {
    duration: CMTime,
    presentation: CMTime,
    decode: CMTime,
}

#[repr(C)]
struct VTDecompressionOutputCallbackRecord {
    callback: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            OSStatus,
            u32,
            CVPixelBufferRef,
            CMTime,
            CMTime,
        ),
    >,
    refcon: *mut c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFBooleanTrue: CFBooleanRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFNumberCreate(
        allocator: CFAllocatorRef,
        the_type: isize,
        value_ptr: *const c_void,
    ) -> CFNumberRef;
    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFAllocatorRef,
        parameter_set_count: isize,
        parameter_set_data: *const *const u8,
        parameter_set_sizes: *const usize,
        nal_unit_header_length: i32,
        format_description_out: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        allocator: CFAllocatorRef,
        parameter_set_count: isize,
        parameter_set_data: *const *const u8,
        parameter_set_sizes: *const usize,
        nal_unit_header_length: i32,
        extensions: CFDictionaryRef,
        format_description_out: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        allocator: CFAllocatorRef,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: CFAllocatorRef,
        custom_block_source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer_out: *mut CMBlockBufferRef,
    ) -> OSStatus;
    fn CMBlockBufferReplaceDataBytes(
        source: *const c_void,
        destination: CMBlockBufferRef,
        offset: usize,
        length: usize,
    ) -> OSStatus;
    fn CMSampleBufferCreate(
        allocator: CFAllocatorRef,
        data_buffer: CMBlockBufferRef,
        data_ready: u8,
        make_data_ready_callback: *const c_void,
        make_data_ready_refcon: *mut c_void,
        format_description: CMVideoFormatDescriptionRef,
        num_samples: isize,
        num_sample_timing_entries: isize,
        sample_timing_array: *const CMSampleTimingInfo,
        num_sample_size_entries: isize,
        sample_size_array: *const usize,
        sample_buffer_out: *mut CMSampleBufferRef,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixel_buffer: CVPixelBufferRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddressOfPlane(
        pixel_buffer: CVPixelBufferRef,
        plane: usize,
    ) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> usize;
    fn CVPixelBufferGetWidth(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetPixelFormatType(pixel_buffer: CVPixelBufferRef) -> u32;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    static kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: CFStringRef;
    static kVTDecompressionPropertyKey_RealTime: CFStringRef;
    fn VTIsHardwareDecodeSupported(video_codec: u32) -> u8;
    fn VTDecompressionSessionCreate(
        allocator: CFAllocatorRef,
        format_description: CMVideoFormatDescriptionRef,
        decoder_specification: CFDictionaryRef,
        destination_attributes: CFDictionaryRef,
        output_callback: *const VTDecompressionOutputCallbackRecord,
        session_out: *mut VTDecompressionSessionRef,
    ) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(
        session: VTDecompressionSessionRef,
        sample_buffer: CMSampleBufferRef,
        decode_flags: u32,
        source_frame_refcon: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(
        session: VTDecompressionSessionRef,
    ) -> OSStatus;
    fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    fn VTSessionSetProperty(
        session: VTDecompressionSessionRef,
        key: CFStringRef,
        value: CFTypeRef,
    ) -> OSStatus;
}

/// The codec configuration the format description is built from.
enum Config {
    Avc(AvcConfig),
    Hevc(HevcConfig),
}

impl Config {
    const fn length_size(&self) -> usize {
        match self {
            Self::Avc(config) => config.length_size,
            Self::Hevc(config) => config.length_size,
        }
    }

    fn parameter_sets(&self) -> Vec<&[u8]> {
        match self {
            Self::Avc(config) => config.parameter_sets(),
            Self::Hevc(config) => config.parameter_sets(),
        }
    }
}

/// Reports whether this machine can decode `codec` in hardware.
pub(crate) fn probe(codec: VideoCodec) -> bool {
    let Some(codec_type) = codec_type(codec) else {
        return false;
    };
    unsafe { VTIsHardwareDecodeSupported(codec_type) != 0 }
}

/// Opens a `VideoToolbox` decoder configured from the track metadata.
pub(crate) fn open(info: &VideoTrackInfo) -> paleo::Result<Box<dyn VideoDecoder>> {
    let codec = info.codec();
    let Some(config) = track_config(info) else {
        return Err(paleo::Error::UnsupportedCodec(
            "hardware decode needs the container configuration record (avcC/hvcC)".to_owned(),
        ));
    };
    let format = create_format_description(&config).map_err(|status| {
        paleo::Error::UnsupportedCodec(format!(
            "VideoToolbox cannot describe {codec} video (status {status})"
        ))
    })?;
    let state = Box::into_raw(Box::new(Mutex::new(Vec::<Output>::new())));
    let session = match create_session(format, state) {
        Ok(session) => session,
        Err(status) => {
            unsafe {
                drop(Box::from_raw(state));
                CFRelease(format);
            }
            return Err(paleo::Error::UnsupportedCodec(format!(
                "hardware {codec} decode on this machine (status {status})"
            )));
        }
    };
    Ok(Box::new(VtDecoder {
        session,
        format,
        state,
        codec,
        config,
        awaiting_keyframe: true,
        scratch: Vec::new(),
        rgba: Vec::new(),
    }))
}

/// Maps a codec to its Core Media fourcc, for the codecs this backend opens.
const fn codec_type(codec: VideoCodec) -> Option<u32> {
    match codec {
        VideoCodec::H264 => Some(CODEC_H264),
        VideoCodec::Hevc => Some(CODEC_HEVC),
        _ => None,
    }
}

/// Parses the container configuration record for the track's codec.
fn track_config(info: &VideoTrackInfo) -> Option<Config> {
    match info.codec() {
        VideoCodec::H264 => info
            .avc_decoder_config()
            .and_then(AvcConfig::parse)
            .map(Config::Avc),
        VideoCodec::Hevc => info
            .hevc_decoder_config()
            .and_then(HevcConfig::parse)
            .map(Config::Hevc),
        _ => None,
    }
}

/// Builds the format description from the record's parameter sets.
fn create_format_description(config: &Config) -> Result<CMVideoFormatDescriptionRef, OSStatus> {
    let sets = config.parameter_sets();
    let pointers: Vec<*const u8> = sets.iter().map(|set| set.as_ptr()).collect();
    let sizes: Vec<usize> = sets.iter().map(|set| set.len()).collect();
    let length = i32::try_from(config.length_size()).unwrap_or(4);
    let mut format: CMVideoFormatDescriptionRef = ptr::null();
    let status = unsafe {
        match config {
            Config::Avc(_) => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                kCFAllocatorDefault,
                pointers.len().cast_signed(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                length,
                &raw mut format,
            ),
            Config::Hevc(_) => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                kCFAllocatorDefault,
                pointers.len().cast_signed(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                length,
                ptr::null(),
                &raw mut format,
            ),
        }
    };
    if status == 0 && !format.is_null() {
        Ok(format)
    } else {
        Err(status)
    }
}

/// Creates a hardware decompression session with NV12 output.
///
/// `state` is the leaked callback collection the session delivers into; the
/// caller owns it and reclaims it on failure or drop.
fn create_session(
    format: CMVideoFormatDescriptionRef,
    state: *mut Mutex<Vec<Output>>,
) -> Result<VTDecompressionSessionRef, OSStatus> {
    let specification = unsafe {
        let keys = [kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder];
        let values = [kCFBooleanTrue];
        CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    };
    let pixel_format = PIXEL_FORMAT_420V.cast_signed();
    let (destination, format_number) = unsafe {
        let number = CFNumberCreate(
            kCFAllocatorDefault,
            CF_NUMBER_SINT32,
            (&raw const pixel_format).cast(),
        );
        let keys = [kCVPixelBufferPixelFormatTypeKey];
        let values = [number];
        let dictionary = CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        (dictionary, number)
    };
    let record = VTDecompressionOutputCallbackRecord {
        callback: Some(output_callback),
        refcon: state.cast(),
    };
    let mut session: VTDecompressionSessionRef = ptr::null_mut();
    let status = unsafe {
        VTDecompressionSessionCreate(
            kCFAllocatorDefault,
            format,
            specification,
            destination,
            &raw const record,
            &raw mut session,
        )
    };
    unsafe {
        if !specification.is_null() {
            CFRelease(specification);
        }
        if !destination.is_null() {
            CFRelease(destination);
        }
        if !format_number.is_null() {
            CFRelease(format_number);
        }
    }
    if status != 0 || session.is_null() {
        return Err(status);
    }
    unsafe {
        let _ = VTSessionSetProperty(
            session,
            kVTDecompressionPropertyKey_RealTime,
            kCFBooleanTrue,
        );
    }
    Ok(session)
}

/// One picture (or failure) the session delivered for a submitted frame.
struct Output {
    status: OSStatus,
    /// A retained `CVPixelBuffer`, released after conversion.
    buffer: Option<CFTypeRef>,
    pts: CMTime,
}

/// The session's output callback: retains the picture and queues it.
///
/// Runs on the decoding thread while `decode` waits, so it only ever holds
/// the collection lock briefly and never calls back into the session.
unsafe extern "C" fn output_callback(
    refcon: *mut c_void,
    _source_frame: *mut c_void,
    status: OSStatus,
    _info_flags: u32,
    image: CVPixelBufferRef,
    pts: CMTime,
    _duration: CMTime,
) {
    if refcon.is_null() {
        return;
    }
    let state = unsafe { &*refcon.cast::<Mutex<Vec<Output>>>() };
    let buffer = if image.is_null() {
        None
    } else {
        Some(unsafe { CFRetain(image.cast()) })
    };
    let mut outputs = state.lock().unwrap_or_else(PoisonError::into_inner);
    outputs.push(Output {
        status,
        buffer,
        pts,
    });
}

/// Builds one `CMSampleBuffer` over a copy of the packet bytes.
fn create_sample(
    format: CMVideoFormatDescriptionRef,
    data: &[u8],
    pts: Duration,
) -> paleo::Result<CMSampleBufferRef> {
    let mut block: CMBlockBufferRef = ptr::null();
    let status = unsafe {
        CMBlockBufferCreateWithMemoryBlock(
            kCFAllocatorDefault,
            ptr::null_mut(),
            data.len(),
            kCFAllocatorDefault,
            ptr::null(),
            0,
            data.len(),
            0,
            &raw mut block,
        )
    };
    if status != 0 || block.is_null() {
        return Err(decode_status(status));
    }
    let status =
        unsafe { CMBlockBufferReplaceDataBytes(data.as_ptr().cast(), block, 0, data.len()) };
    if status != 0 {
        unsafe { CFRelease(block) };
        return Err(decode_status(status));
    }
    let timing = CMSampleTimingInfo {
        duration: CMTime::INVALID,
        presentation: cm_time(pts),
        decode: CMTime::INVALID,
    };
    let size = data.len();
    let mut sample: CMSampleBufferRef = ptr::null();
    let status = unsafe {
        CMSampleBufferCreate(
            kCFAllocatorDefault,
            block,
            1,
            ptr::null(),
            ptr::null_mut(),
            format,
            1,
            1,
            &raw const timing,
            1,
            &raw const size,
            &raw mut sample,
        )
    };
    // The sample buffer retains the block; our reference is no longer needed.
    unsafe { CFRelease(block) };
    if status != 0 || sample.is_null() {
        return Err(decode_status(status));
    }
    Ok(sample)
}

/// Attaches a pts as a valid `CMTime` in nanoseconds.
fn cm_time(pts: Duration) -> CMTime {
    CMTime {
        value: i64::try_from(pts.as_nanos()).unwrap_or(i64::MAX),
        timescale: NANOS_TIMESCALE,
        flags: CM_TIME_VALID,
        epoch: 0,
    }
}

/// Reads a pts back from the session's `CMTime`.
fn cm_duration(time: CMTime) -> Duration {
    if time.timescale > 0 && time.value >= 0 {
        let value = u128::try_from(time.value).unwrap_or(0);
        let scale = u128::try_from(time.timescale).unwrap_or(1);
        let nanos = value * 1_000_000_000 / scale;
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    } else {
        Duration::ZERO
    }
}

/// Maps a `VideoToolbox` failure to a decode error.
fn decode_status(status: OSStatus) -> paleo::Error {
    paleo::Error::Decode(format!("VideoToolbox decode failed (status {status})"))
}

/// A synchronous [`VideoDecoder`] over one `VideoToolbox` session.
struct VtDecoder {
    /// Null between a reset and the next keyframe; `decode` rebuilds it.
    session: VTDecompressionSessionRef,
    format: CMVideoFormatDescriptionRef,
    /// The leaked callback collection, reclaimed on drop.
    state: *mut Mutex<Vec<Output>>,
    codec: VideoCodec,
    config: Config,
    awaiting_keyframe: bool,
    scratch: Vec<u8>,
    rgba: Vec<u8>,
}

impl VideoDecoder for VtDecoder {
    fn decode(&mut self, packet: &VideoPacket) -> paleo::Result<Vec<VideoFrame>> {
        let keyframe = self.packet_is_keyframe(packet.data());
        if self.awaiting_keyframe {
            if !keyframe {
                return Ok(Vec::new());
            }
            self.awaiting_keyframe = false;
        }

        // A reset tore the session down; VideoToolbox has no flush call, so
        // a fresh session is the only way to drop the decoder's references.
        if self.session.is_null() {
            self.session = create_session(self.format, self.state).map_err(|status| {
                paleo::Error::Decode(format!(
                    "VideoToolbox cannot restart the {codec} session (status {status})",
                    codec = self.codec
                ))
            })?;
        }

        // VideoToolbox wants the length-prefixed framing MP4 carries; Annex B
        // packets from other containers are rewritten into it.
        let data = if annexb::is_annexb(packet.data(), self.config.length_size()) {
            let mut scratch = std::mem::take(&mut self.scratch);
            let framed = annexb::packet_to_length_prefixed(
                packet.data(),
                self.config.length_size(),
                &mut scratch,
            );
            self.scratch = scratch;
            if !framed {
                return Err(paleo::Error::Decode(
                    "a video packet has an oversized NAL unit".to_owned(),
                ));
            }
            self.scratch.as_slice()
        } else {
            packet.data()
        };

        let sample = create_sample(self.format, data, packet.pts())?;
        let status = unsafe {
            VTDecompressionSessionDecodeFrame(
                self.session,
                sample,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        unsafe { CFRelease(sample) };
        if status != 0 {
            return Err(decode_status(status));
        }
        // Settle the session so every callback for this packet has run before
        // the collection is drained; a reorder window may still hold pictures.
        unsafe {
            let _ = VTDecompressionSessionWaitForAsynchronousFrames(self.session);
        }
        self.collect_outputs()
    }

    fn flush(&mut self) -> Vec<VideoFrame> {
        if !self.session.is_null() {
            unsafe {
                let _ = VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            }
        }
        self.collect_outputs().unwrap_or_default()
    }

    fn reset(&mut self) {
        // VideoToolbox exposes no flush entry point: invalidate the session
        // (after settling every in-flight callback) and release it, then let
        // `decode` create a fresh one on the next keyframe. A second reset
        // before that keyframe finds no session and only drops state.
        if !self.session.is_null() {
            unsafe {
                let _ = VTDecompressionSessionWaitForAsynchronousFrames(self.session);
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session.cast());
            }
            self.session = ptr::null_mut();
        }
        self.discard_outputs();
        self.awaiting_keyframe = true;
    }

    fn is_keyframe_data(&self, data: &[u8]) -> bool {
        self.packet_is_keyframe(data)
    }

    fn is_awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe
    }
}

impl VtDecoder {
    /// Reports whether a packet starts a random-access sequence.
    fn packet_is_keyframe(&self, data: &[u8]) -> bool {
        let length_size = self.config.length_size();
        match self.codec {
            VideoCodec::H264 => annexb::h264_is_keyframe(data, length_size),
            VideoCodec::Hevc => annexb::hevc_is_keyframe(data, length_size),
            _ => false,
        }
    }

    /// Converts every queued output, releasing the retained pixel buffers.
    fn collect_outputs(&mut self) -> paleo::Result<Vec<VideoFrame>> {
        let outputs = {
            let state = unsafe { &*self.state };
            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        let mut frames = Vec::new();
        let mut error = None;
        for output in outputs {
            if let Some(buffer) = output.buffer {
                if output.status == 0 && error.is_none() {
                    match self.convert_buffer(buffer.cast_mut(), output.pts) {
                        Ok(frame) => frames.push(frame),
                        Err(failure) => error = Some(failure),
                    }
                }
                unsafe { CFRelease(buffer) };
            } else if output.status != 0 && error.is_none() {
                error = Some(decode_status(output.status));
            }
        }
        match error {
            Some(failure) => Err(failure),
            None => Ok(frames),
        }
    }

    /// Drops queued outputs without converting them.
    fn discard_outputs(&mut self) {
        let state = unsafe { &*self.state };
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        for output in guard.drain(..) {
            if let Some(buffer) = output.buffer {
                unsafe { CFRelease(buffer) };
            }
        }
    }

    /// Locks one pixel buffer read-only and converts its NV12 planes.
    fn convert_buffer(
        &mut self,
        buffer: CVPixelBufferRef,
        pts: CMTime,
    ) -> paleo::Result<VideoFrame> {
        if unsafe { CVPixelBufferLockBaseAddress(buffer, CV_LOCK_READ_ONLY) } != 0 {
            return Err(paleo::Error::Decode(
                "VideoToolbox refused a pixel buffer lock".to_owned(),
            ));
        }
        let frame = self.read_locked_buffer(buffer, pts);
        unsafe { CVPixelBufferUnlockBaseAddress(buffer, CV_LOCK_READ_ONLY) };
        frame
    }

    /// Reads the locked planes and converts them to RGBA.
    fn read_locked_buffer(
        &mut self,
        buffer: CVPixelBufferRef,
        pts: CMTime,
    ) -> paleo::Result<VideoFrame> {
        unsafe {
            if CVPixelBufferGetPixelFormatType(buffer) != PIXEL_FORMAT_420V {
                return Err(paleo::Error::Decode(
                    "VideoToolbox returned an unexpected pixel format".to_owned(),
                ));
            }
            let width = CVPixelBufferGetWidth(buffer);
            let height = CVPixelBufferGetHeight(buffer);
            let y_base = CVPixelBufferGetBaseAddressOfPlane(buffer, 0).cast::<u8>();
            let uv_base = CVPixelBufferGetBaseAddressOfPlane(buffer, 1).cast::<u8>();
            if y_base.is_null() || uv_base.is_null() || width == 0 || height == 0 {
                return Err(paleo::Error::Decode(
                    "VideoToolbox returned an empty picture".to_owned(),
                ));
            }
            let y_stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0);
            let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 1);
            let y = std::slice::from_raw_parts(y_base, y_stride * height);
            let uv = std::slice::from_raw_parts(uv_base, uv_stride * (height / 2));
            let mut rgba = std::mem::take(&mut self.rgba);
            nv12_to_rgba(width, height, y, y_stride, uv, uv_stride, &mut rgba);
            self.rgba = rgba;
            let width = u32::try_from(width)
                .map_err(|_| paleo::Error::Decode("oversized video width".to_owned()))?;
            let height = u32::try_from(height)
                .map_err(|_| paleo::Error::Decode("oversized video height".to_owned()))?;
            VideoFrame::new(cm_duration(pts), width, height, self.rgba.clone())
        }
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        unsafe {
            // Invalidate first so no callback can touch the collection after
            // it is reclaimed. A reset may have left no session at all.
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
            }
            self.discard_outputs();
            drop(Box::from_raw(self.state));
            if !self.session.is_null() {
                CFRelease(self.session.cast());
            }
            CFRelease(self.format);
        }
    }
}
