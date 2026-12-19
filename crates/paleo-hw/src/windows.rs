//! Windows hardware decoding through a Media Foundation MFT bound to D3D11.
//!
//! Hardware MFTs are asynchronous: they raise `METransformNeedInput` and
//! `METransformHaveOutput` events on a Media Foundation worker thread. This
//! module bridges those events through a channel and re-arms the event
//! generator after every delivery, so [`MftDecoder::decode`] stays a
//! synchronous call for the player. Decoded NV12 textures are copied into one
//! reused staging texture, mapped, and converted by the shared converter.

// The `#[implement]` COM boilerplate draws lints this module cannot steer.
#![allow(clippy::ref_as_ptr, clippy::inline_always)]

use std::ptr;
use std::slice;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use paleo::{VideoCodec, VideoDecoder, VideoFrame, VideoPacket, VideoTrackInfo};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFDXGIBuffer,
    IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator, IMFSample, IMFTransform,
    METransformDrainComplete, METransformHaveOutput, METransformNeedInput, MF_E_NOTACCEPTING,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFCreateDXGIDeviceManager, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFStartup, MFT_CATEGORY_VIDEO_DECODER,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_SET_TYPE_TEST_ONLY, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{IUnknown, Interface};
use windows_implement::implement;

use crate::annexb::{self, AvcConfig, HevcConfig};
use crate::convert;

/// The backend name reported by the facade.
pub(crate) const BACKEND_NAME: &str = "media-foundation";

/// How long a synchronous call waits for the hardware before giving up.
const EVENT_TIMEOUT: Duration = Duration::from_secs(10);

/// One-time Media Foundation startup for the process.
static MF_STARTUP: Once = Once::new();

/// The codec configuration the decoder prepends on keyframes.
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

/// Reports whether this machine can decode `codec` through a hardware MFT.
pub(crate) fn probe(codec: VideoCodec) -> bool {
    let Some(subtype) = codec_subtype(codec) else {
        return false;
    };
    if startup().is_err() {
        return false;
    }
    let Ok(activates) = enumerate_activates() else {
        return false;
    };
    for activate in activates {
        let Ok(transform) = (unsafe { activate.ActivateObject::<IMFTransform>() }) else {
            continue;
        };
        if accepts_input(&transform, subtype) {
            return true;
        }
    }
    false
}

/// Opens a hardware MFT decoder configured from the track metadata.
pub(crate) fn open(info: &VideoTrackInfo) -> paleo::Result<Box<dyn VideoDecoder>> {
    let codec = info.codec();
    let Some(subtype) = codec_subtype(codec) else {
        return Err(paleo::Error::UnsupportedCodec(format!(
            "{codec} has no Media Foundation hardware backend in this build"
        )));
    };
    let Some(config) = track_config(info) else {
        return Err(paleo::Error::UnsupportedCodec(
            "hardware decode needs the container configuration record (avcC/hvcC)".to_owned(),
        ));
    };

    startup()?;
    let (device, context) = create_device()?;
    let manager = bind_device(&device)?;
    let activates =
        enumerate_activates().map_err(|error| paleo::Error::UnsupportedCodec(error.to_string()))?;
    // Activate each hardware candidate and keep the first that accepts the
    // track's input type. Hardware MFTs must be activated through their
    // IMFActivate; plain CoCreateInstance yields no async event surface.
    let mut selected = None;
    for activate in activates {
        let Ok(transform) = (unsafe { activate.ActivateObject::<IMFTransform>() }) else {
            continue;
        };
        if configure_input(&transform, info, subtype).is_ok() {
            selected = Some(transform);
            break;
        }
    }
    let Some(transform) = selected else {
        return Err(paleo::Error::UnsupportedCodec(format!(
            "hardware {codec} decode on this machine"
        )));
    };

    configure_output(&transform, &manager)?;

    let generator: IMFMediaEventGenerator = transform.cast().map_err(decode_error)?;
    let (sender, events) = mpsc::channel();
    let armed = Arc::new(Mutex::new(false));
    let callback: IMFAsyncCallback = EventCallback {
        sender,
        generator: generator.clone(),
        armed: Arc::clone(&armed),
    }
    .into();
    unsafe {
        *armed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        generator
            .BeginGetEvent(&callback, None)
            .map_err(decode_error)?;
        transform
            .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
            .map_err(decode_error)?;
        transform
            .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
            .map_err(decode_error)?;
    }

    Ok(Box::new(MftDecoder {
        transform,
        generator,
        callback,
        events,
        armed,
        device,
        context,
        staging: None,
        width: info.width(),
        height: info.height(),
        codec,
        config,
        awaiting_keyframe: true,
        input_credits: 0,
        scratch: Vec::new(),
        rgba: Vec::new(),
    }))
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

/// Sets the compressed input media type from the track metadata.
fn configure_input(
    transform: &IMFTransform,
    info: &VideoTrackInfo,
    subtype: windows::core::GUID,
) -> paleo::Result<()> {
    let input_type = unsafe { MFCreateMediaType() }.map_err(decode_error)?;
    unsafe {
        input_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(decode_error)?;
        input_type
            .SetGUID(&MF_MT_SUBTYPE, &raw const subtype)
            .map_err(decode_error)?;
        // MFSetAttributeSize/Ratio are header-only helpers; pack the pairs.
        let frame_size = (u64::from(info.width()) << 32) | u64::from(info.height());
        input_type
            .SetUINT64(&MF_MT_FRAME_SIZE, frame_size)
            .map_err(decode_error)?;
        let (numerator, denominator) = frame_rate_ratio(info.frame_rate());
        let frame_rate = (u64::from(numerator) << 32) | u64::from(denominator);
        input_type
            .SetUINT64(&MF_MT_FRAME_RATE, frame_rate)
            .map_err(decode_error)?;
        input_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(decode_error)?;
        transform
            .SetInputType(0, &input_type, 0)
            .map_err(decode_error)?;
    }
    Ok(())
}

/// Binds the D3D manager and selects NV12 output.
///
/// The manager must be bound before the output type so the MFT allocates
/// GPU-backed output samples.
fn configure_output(transform: &IMFTransform, manager: &IMFDXGIDeviceManager) -> paleo::Result<()> {
    let manager_unknown: IUnknown = manager.cast().map_err(decode_error)?;
    unsafe {
        transform
            .ProcessMessage(
                MFT_MESSAGE_SET_D3D_MANAGER,
                manager_unknown.as_raw() as usize,
            )
            .map_err(decode_error)?;
    }
    let output_type = unsafe { transform.GetOutputAvailableType(0, 0) }.map_err(decode_error)?;
    unsafe {
        output_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(decode_error)?;
        transform
            .SetOutputType(0, &output_type, 0)
            .map_err(decode_error)?;
    }
    let stream_info = unsafe { transform.GetOutputStreamInfo(0) }.map_err(decode_error)?;
    if stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
        return Err(paleo::Error::Decode(
            "the hardware MFT does not provide its own output samples".to_owned(),
        ));
    }
    Ok(())
}

/// A synchronous [`VideoDecoder`] over one asynchronous hardware MFT.
struct MftDecoder {
    transform: IMFTransform,
    generator: IMFMediaEventGenerator,
    callback: IMFAsyncCallback,
    events: Receiver<u32>,
    /// Whether one `BeginGetEvent` request is outstanding, shared with the
    /// callback so a flush never discards the last request without re-arming.
    armed: Arc<Mutex<bool>>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    codec: VideoCodec,
    config: Config,
    awaiting_keyframe: bool,
    /// Input slots the MFT has offered through `NeedInput` events.
    input_credits: u32,
    scratch: Vec<u8>,
    rgba: Vec<u8>,
}

impl VideoDecoder for MftDecoder {
    fn decode(&mut self, packet: &VideoPacket) -> paleo::Result<Vec<VideoFrame>> {
        let keyframe = self.packet_is_keyframe(packet.data());
        if self.awaiting_keyframe {
            if !keyframe {
                return Ok(Vec::new());
            }
            self.awaiting_keyframe = false;
        }

        let sets = self.config.parameter_sets();
        let mut scratch = std::mem::take(&mut self.scratch);
        let framed = annexb::packet_to_annexb(
            packet.data(),
            self.config.length_size(),
            &sets,
            keyframe,
            &mut scratch,
        );
        self.scratch = scratch;
        if !framed {
            return Err(paleo::Error::Decode(
                "a video packet has a broken NAL length prefix".to_owned(),
            ));
        }

        let mut out = Vec::new();
        // Gain an input slot, collecting pictures that arrive meanwhile.
        while self.input_credits == 0 {
            self.pump_event(&mut out)?;
        }
        self.input_credits -= 1;
        let scratch = std::mem::take(&mut self.scratch);
        let sample = create_sample(&scratch, packet.pts())?;
        self.scratch = scratch;
        loop {
            match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
                Ok(()) => break,
                Err(error) if error.code() == MF_E_NOTACCEPTING => {
                    // A stale credit after a reset; wait for a real slot.
                    self.pump_event(&mut out)?;
                }
                Err(error) => return Err(decode_error(error)),
            }
        }
        // Take pictures that are already ready; a reorder window may hold
        // this packet's picture for a later call or the final flush.
        while self.try_pump_event(&mut out)? {}
        Ok(out)
    }

    fn flush(&mut self) -> Vec<VideoFrame> {
        let mut out = Vec::new();
        if unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }.is_err() {
            return out;
        }
        loop {
            match self.wait_event() {
                Ok(kind) if kind == METransformHaveOutput.0 as u32 => match self.collect_output() {
                    Ok(Some(frame)) => out.push(frame),
                    Ok(None) => {}
                    Err(_) => break,
                },
                Ok(kind) if kind == METransformDrainComplete.0 as u32 => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        // Credits and queued events describe pre-drain data.
        self.input_credits = 0;
        self.discard_events();
        // The MFT accepts input again only after a fresh start-of-stream.
        let _ = unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        };
        out
    }

    fn reset(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        // Queued events are left in place: stale pictures collect as
        // `NEED_MORE_INPUT` and stale input credits retry on `NOTACCEPTING`,
        // while the fresh `NeedInput` raised by the start-of-stream must not
        // be discarded or the next decode would wait for a slot forever.
        self.input_credits = 0;
        self.awaiting_keyframe = true;
    }

    fn is_keyframe_data(&self, data: &[u8]) -> bool {
        self.packet_is_keyframe(data)
    }

    fn is_awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe
    }
}

impl MftDecoder {
    /// Reports whether a packet starts a random-access sequence.
    fn packet_is_keyframe(&self, data: &[u8]) -> bool {
        let length_size = self.config.length_size();
        match self.codec {
            VideoCodec::H264 => annexb::h264_is_keyframe(data, length_size),
            VideoCodec::Hevc => annexb::hevc_is_keyframe(data, length_size),
            _ => false,
        }
    }

    /// Waits for the next MFT event and re-arms the generator.
    fn wait_event(&mut self) -> paleo::Result<u32> {
        let kind = self.events.recv_timeout(EVENT_TIMEOUT).map_err(|_| {
            paleo::Error::Decode("the hardware decoder stalled waiting for an event".to_owned())
        })?;
        self.arm_event()?;
        Ok(kind)
    }

    /// Requests the next event delivery from the MFT.
    ///
    /// The gate is marked before the call and never held across it: an MFT
    /// may deliver a queued event synchronously from `BeginGetEvent`, and the
    /// callback takes the same gate.
    fn arm_event(&mut self) -> paleo::Result<()> {
        *self
            .armed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        let result = unsafe { self.generator.BeginGetEvent(&self.callback, None) };
        if result.is_err() {
            *self
                .armed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        }
        result.map_err(decode_error)
    }

    /// Drops stale events, keeping at least one event request outstanding.
    ///
    /// A drain may discard events that consumed the outstanding
    /// `BeginGetEvent`; without a fresh request the next decode would wait
    /// forever. The gate is shared with the callback, so a delivery cannot
    /// slip between the drain and the re-arm decision.
    fn discard_events(&mut self) {
        let mut armed = self
            .armed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while self.events.try_recv().is_ok() {}
        if *armed {
            return;
        }
        *armed = true;
        drop(armed);
        if unsafe { self.generator.BeginGetEvent(&self.callback, None) }.is_err() {
            *self
                .armed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        }
    }

    /// Handles one event, blocking until it arrives.
    fn pump_event(&mut self, out: &mut Vec<VideoFrame>) -> paleo::Result<()> {
        let kind = self.wait_event()?;
        self.dispatch_event(kind, out)
    }

    /// Handles one event when it is already queued, reporting whether one was.
    fn try_pump_event(&mut self, out: &mut Vec<VideoFrame>) -> paleo::Result<bool> {
        let Ok(kind) = self.events.try_recv() else {
            return Ok(false);
        };
        self.arm_event()?;
        self.dispatch_event(kind, out)?;
        Ok(true)
    }

    /// Credits input slots and collects decoded pictures.
    fn dispatch_event(&mut self, kind: u32, out: &mut Vec<VideoFrame>) -> paleo::Result<()> {
        if kind == METransformNeedInput.0 as u32 {
            self.input_credits += 1;
        } else if kind == METransformHaveOutput.0 as u32
            && let Some(frame) = self.collect_output()?
        {
            out.push(frame);
        }
        Ok(())
    }

    /// Takes one decoded picture, or `None` when the MFT has nothing ready.
    fn collect_output(&mut self) -> paleo::Result<Option<VideoFrame>> {
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER::default()];
        let mut status = 0u32;
        let result = unsafe {
            self.transform
                .ProcessOutput(0, &mut buffers, &raw mut status)
        };
        let buffer = &mut buffers[0];
        match result {
            Ok(()) => {}
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                self.renegotiate_output()?;
                return Ok(None);
            }
            Err(error) => return Err(decode_error(error)),
        }
        let Some(sample) = (unsafe { std::mem::ManuallyDrop::take(&mut buffer.pSample) }) else {
            unsafe { std::mem::ManuallyDrop::drop(&mut buffer.pEvents) };
            return Ok(None);
        };
        unsafe { std::mem::ManuallyDrop::drop(&mut buffer.pEvents) };
        let time = unsafe { sample.GetSampleTime() }.map_err(decode_error)?;
        let pts = Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(0) * 100);
        let frame = self.read_sample(&sample, pts)?;
        Ok(Some(frame))
    }

    /// Re-selects the NV12 output type after a format change.
    fn renegotiate_output(&mut self) -> paleo::Result<()> {
        let output_type =
            unsafe { self.transform.GetOutputAvailableType(0, 0) }.map_err(decode_error)?;
        unsafe {
            output_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(decode_error)?;
            self.transform
                .SetOutputType(0, &output_type, 0)
                .map_err(decode_error)?;
        }
        self.staging = None;
        Ok(())
    }

    /// Copies the decoded NV12 subresource to staging and converts it.
    fn read_sample(&mut self, sample: &IMFSample, pts: Duration) -> paleo::Result<VideoFrame> {
        let media_buffer: IMFMediaBuffer =
            unsafe { sample.GetBufferByIndex(0) }.map_err(decode_error)?;
        let dxgi: IMFDXGIBuffer = media_buffer.cast().map_err(decode_error)?;
        let mut raw: *mut core::ffi::c_void = ptr::null_mut();
        unsafe { dxgi.GetResource(&ID3D11Texture2D::IID, &raw mut raw) }.map_err(decode_error)?;
        if raw.is_null() {
            return Err(paleo::Error::Decode(
                "the decoded sample carries no D3D11 texture".to_owned(),
            ));
        }
        let texture = unsafe { ID3D11Texture2D::from_raw(raw) };
        let subresource = unsafe { dxgi.GetSubresourceIndex() }.map_err(decode_error)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&raw mut desc) };
        if desc.Width < self.width || desc.Height < self.height {
            return Err(paleo::Error::Decode(
                "the hardware surface is smaller than the track".to_owned(),
            ));
        }

        let staging = self.staging_texture(&desc)?;
        unsafe {
            self.context
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, &texture, subresource, None);
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
                .map_err(decode_error)?;
        }
        let width = usize::try_from(self.width).unwrap_or(0);
        let height = usize::try_from(self.height).unwrap_or(0);
        let stride = usize::try_from(mapped.RowPitch).unwrap_or(0);
        let plane = stride * usize::try_from(desc.Height).unwrap_or(0);
        let base = mapped.pData.cast::<u8>();
        if base.is_null() || plane == 0 {
            unsafe { self.context.Unmap(&staging, 0) };
            return Err(paleo::Error::Decode(
                "the hardware surface could not be mapped".to_owned(),
            ));
        }
        let y = unsafe { slice::from_raw_parts(base, plane) };
        let uv = unsafe { slice::from_raw_parts(base.add(plane), plane / 2) };
        convert::nv12_to_rgba(width, height, y, stride, uv, stride, &mut self.rgba);
        unsafe { self.context.Unmap(&staging, 0) };
        VideoFrame::new(pts, self.width, self.height, self.rgba.clone())
    }

    /// Returns the reused staging texture, recreating it on a size change.
    fn staging_texture(&mut self, source: &D3D11_TEXTURE2D_DESC) -> paleo::Result<ID3D11Texture2D> {
        if let Some(staging) = &self.staging {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { staging.GetDesc(&raw mut desc) };
            if desc.Width == source.Width && desc.Height == source.Height {
                return Ok(staging.clone());
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: source.Width,
            Height: source.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe {
            self.device
                .CreateTexture2D(&raw const desc, None, Some(&raw mut staging))
                .map_err(decode_error)?;
        }
        let staging = staging.ok_or_else(|| {
            paleo::Error::Decode("could not create the NV12 staging texture".to_owned())
        })?;
        self.staging = Some(staging.clone());
        Ok(staging)
    }
}

/// Bridges MFT events into the decoder's channel.
#[implement(IMFAsyncCallback)]
struct EventCallback {
    sender: Sender<u32>,
    generator: IMFMediaEventGenerator,
    armed: Arc<Mutex<bool>>,
}

impl IMFAsyncCallback_Impl for EventCallback_Impl {
    fn GetParameters(&self, flags: *mut u32, queue: *mut u32) -> windows::core::Result<()> {
        unsafe {
            if !flags.is_null() {
                *flags = 0;
            }
            if !queue.is_null() {
                *queue = 0;
            }
        }
        Ok(())
    }

    fn Invoke(&self, result: windows::core::Ref<'_, IMFAsyncResult>) -> windows::core::Result<()> {
        // The gate serializes delivery with the decoder's re-arm and flush
        // drain: the channel send is unbounded, so this never blocks long.
        let mut armed = self
            .armed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let event = unsafe { self.generator.EndGetEvent(result.ok()?) }?;
        *armed = false;
        let kind = unsafe { event.GetType() }?;
        // A closed channel means the decoder is gone; the MFT keeps running
        // until its transform is released.
        let _ = self.sender.send(kind);
        Ok(())
    }
}

/// Maps a Paleo codec to its Media Foundation subtype, when supported.
const fn codec_subtype(codec: VideoCodec) -> Option<windows::core::GUID> {
    match codec {
        VideoCodec::H264 => Some(MFVideoFormat_H264),
        VideoCodec::Hevc => Some(MFVideoFormat_HEVC),
        _ => None,
    }
}

/// Starts Media Foundation once for the process.
fn startup() -> paleo::Result<()> {
    let mut result = Ok(());
    MF_STARTUP.call_once(|| {
        result = unsafe { MFStartup(MF_VERSION, 0) }.map_err(decode_error);
    });
    result
}

/// Creates the D3D11 device the MFT decodes into, with video support and
/// multithread protection (the MFT uses it from its own worker threads).
fn create_device() -> paleo::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut device = None;
    let mut context = None;
    let mut chosen: D3D_FEATURE_LEVEL = D3D_FEATURE_LEVEL_11_0;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            Some(&raw mut chosen),
            Some(&raw mut context),
        )
    }
    .map_err(decode_error)?;
    let device =
        device.ok_or_else(|| paleo::Error::Decode("no D3D11 device was created".to_owned()))?;
    let context = context
        .ok_or_else(|| paleo::Error::Decode("no D3D11 device context was created".to_owned()))?;
    let multithread: ID3D10Multithread = device.cast().map_err(decode_error)?;
    // Some drivers refuse the protection toggle; the decode path still works
    // because the MFT drives its own video context. Treat it as best-effort.
    let _ = unsafe { multithread.SetMultithreadProtected(true) };
    Ok((device, context))
}

/// Binds the device to a DXGI device manager for the MFT.
fn bind_device(device: &ID3D11Device) -> paleo::Result<IMFDXGIDeviceManager> {
    let mut token = 0u32;
    let mut manager = None;
    unsafe { MFCreateDXGIDeviceManager(&raw mut token, &raw mut manager) }.map_err(decode_error)?;
    let manager = manager
        .ok_or_else(|| paleo::Error::Decode("no DXGI device manager was created".to_owned()))?;
    unsafe { manager.ResetDevice(device, token) }.map_err(decode_error)?;
    Ok(manager)
}

/// Enumerates the hardware async decoder MFTs on this machine.
///
/// No input/output type filter is applied: hardware decoders negotiate their
/// codecs dynamically and often register no static input types, so a filter
/// would wrongly exclude them. Selection happens by testing the input type on
/// each activated candidate instead. Every activation is unlocked for async
/// use first; a locked async MFT rejects every type negotiation with
/// `MF_E_TRANSFORM_ASYNC_LOCKED`.
fn enumerate_activates() -> windows::core::Result<Vec<IMFActivate>> {
    let mut activates: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT,
            None,
            None,
            &raw mut activates,
            &raw mut count,
        )?;
    }
    let mut out = Vec::new();
    if !activates.is_null() {
        for index in 0..count {
            let slot = unsafe { &mut *activates.add(usize::try_from(index).unwrap_or(0)) };
            if let Some(activate) = slot.take()
                && unsafe { activate.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }.is_ok()
            {
                out.push(activate);
            }
        }
        unsafe { CoTaskMemFree(Some(activates.cast())) };
    }
    Ok(out)
}

/// Tests whether a transform accepts the codec as input, without committing.
fn accepts_input(transform: &IMFTransform, subtype: windows::core::GUID) -> bool {
    let Ok(media_type) = (unsafe { MFCreateMediaType() }) else {
        return false;
    };
    unsafe {
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .is_ok()
            && media_type
                .SetGUID(&MF_MT_SUBTYPE, &raw const subtype)
                .is_ok()
            && transform
                .SetInputType(0, &media_type, MFT_SET_TYPE_TEST_ONLY.0 as u32)
                .is_ok()
    }
}

/// Wraps one Annex B packet into a timed Media Foundation sample.
fn create_sample(data: &[u8], pts: Duration) -> paleo::Result<IMFSample> {
    let length = u32::try_from(data.len())
        .map_err(|_| paleo::Error::Decode("a video packet is too large for a sample".to_owned()))?;
    let buffer = unsafe { MFCreateMemoryBuffer(length) }.map_err(decode_error)?;
    let mut pointer: *mut u8 = ptr::null_mut();
    unsafe {
        buffer
            .Lock(&raw mut pointer, None, None)
            .map_err(decode_error)?;
        if pointer.is_null() {
            let _ = buffer.Unlock();
            return Err(paleo::Error::Decode(
                "a sample buffer could not be locked".to_owned(),
            ));
        }
        ptr::copy_nonoverlapping(data.as_ptr(), pointer, data.len());
        buffer.Unlock().map_err(decode_error)?;
        buffer.SetCurrentLength(length).map_err(decode_error)?;
    }
    let sample = unsafe { MFCreateSample() }.map_err(decode_error)?;
    unsafe {
        sample.AddBuffer(&buffer).map_err(decode_error)?;
        let time = i64::try_from(pts.as_nanos() / 100).unwrap_or(i64::MAX);
        sample.SetSampleTime(time).map_err(decode_error)?;
    }
    Ok(sample)
}

/// Returns the frame-rate attribute ratio for a container frame rate.
fn frame_rate_ratio(frame_rate: Option<f64>) -> (u32, u32) {
    let Some(rate) = frame_rate.filter(|rate| rate.is_finite() && *rate > 0.0) else {
        return (30, 1);
    };
    let milli = (rate * 1000.0).round().clamp(1.0, f64::from(u32::MAX));
    // The clamp keeps the cast inside the u32 range.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let numerator = milli as u32;
    (numerator, 1000)
}

/// Maps a native failure into a decode error.
// `map_err` hands the error over by value.
#[allow(clippy::needless_pass_by_value)]
fn decode_error(error: windows::core::Error) -> paleo::Error {
    paleo::Error::Decode(format!("media foundation: {error}"))
}

#[cfg(test)]
mod mock;
