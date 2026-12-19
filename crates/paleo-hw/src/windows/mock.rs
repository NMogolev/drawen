//! Integration test of the async MFT bridge against a mock hardware decoder.
//!
//! Real hardware MFTs are driver components a test cannot rely on, so this
//! module implements a minimal asynchronous MFT with the same contract:
//! `NeedInput`/`HaveOutput` events through `BeginGetEvent`/`EndGetEvent`,
//! DXGI-backed NV12 output samples, drain and flush messages. The production
//! [`MftDecoder`] runs against it unmodified, exercising the event re-arm
//! gate, input credits, staging readback, flush, and reset. The readback
//! needs a D3D11 device that can create NV12 textures; the tests skip when
//! the device cannot. WARP and the Microsoft Basic Display Adapter implement
//! no D3D11 video and refuse decoder bindings, but may still support NV12
//! textures with plain bindings, which the mock picture falls back to.

#![allow(clippy::ref_as_ptr, clippy::inline_always)]

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{E_NOTIMPL, S_OK};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaEvent, IMFMediaEventGenerator_Impl, IMFMediaType, IMFTransform_Impl,
    MF_E_NO_MORE_TYPES, MFCreateAsyncResult, MFCreateDXGISurfaceBuffer, MFCreateMediaEvent,
    MFT_INPUT_STREAM_INFO, MFT_MESSAGE_TYPE, MFT_OUTPUT_STREAM_INFO,
};
use windows::core::{GUID, Ref};

use super::*;

/// The side of the mock the COM methods mutate.
#[derive(Default)]
struct MockState {
    queued: VecDeque<IMFMediaEvent>,
    pending: VecDeque<IMFAsyncCallback>,
    input: Option<IMFSample>,
}

/// A one-stream asynchronous decoder that turns every input sample into the
/// same gray NV12 picture, keeping the input's timestamp.
#[implement(IMFTransform, IMFMediaEventGenerator)]
struct MockMft {
    texture: ID3D11Texture2D,
    state: Mutex<MockState>,
}

impl MockMft {
    /// Raises one event, delivering it to an armed request or queuing it.
    fn deliver(&self, kind: u32) {
        let event = unsafe { MFCreateMediaEvent(kind, &GUID::zeroed(), S_OK, None) }.unwrap();
        let mut state = self.state.lock().unwrap();
        if let Some(callback) = state.pending.pop_front() {
            // Invoke re-enters EndGetEvent; the lock must not be held.
            drop(state);
            let unknown: IUnknown = event.cast().unwrap();
            let result = unsafe { MFCreateAsyncResult(&unknown, &callback, None) }.unwrap();
            let _ = unsafe { callback.Invoke(&result) };
        } else {
            state.queued.push_back(event);
        }
    }
}

fn not_impl<T>() -> windows::core::Result<T> {
    Err(windows::core::Error::new(
        E_NOTIMPL,
        "not implemented by the mock",
    ))
}

impl IMFMediaEventGenerator_Impl for MockMft_Impl {
    fn GetEvent(
        &self,
        _flags: windows::Win32::Media::MediaFoundation::MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
    ) -> windows::core::Result<IMFMediaEvent> {
        not_impl()
    }

    fn BeginGetEvent(
        &self,
        pcallback: Ref<IMFAsyncCallback>,
        _punkstate: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        let callback = pcallback.ok()?.clone();
        let event = self.state.lock().unwrap().queued.pop_front();
        match event {
            Some(event) => {
                let unknown: IUnknown = event.cast().unwrap();
                let result = unsafe { MFCreateAsyncResult(&unknown, &callback, None) }?;
                unsafe { callback.Invoke(&result) }?;
            }
            None => self.state.lock().unwrap().pending.push_back(callback),
        }
        Ok(())
    }

    fn EndGetEvent(&self, presult: Ref<IMFAsyncResult>) -> windows::core::Result<IMFMediaEvent> {
        let object = unsafe { presult.ok()?.GetObject() }?;
        object.cast()
    }

    fn QueueEvent(
        &self,
        _met: u32,
        _guidextendedtype: *const GUID,
        _hrstatus: windows::core::HRESULT,
        _pvvalue: *const windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
    ) -> windows::core::Result<()> {
        not_impl()
    }
}

impl IMFTransform_Impl for MockMft_Impl {
    fn GetStreamLimits(
        &self,
        input_min: *mut u32,
        input_max: *mut u32,
        output_min: *mut u32,
        output_max: *mut u32,
    ) -> windows::core::Result<()> {
        unsafe {
            for slot in [input_min, input_max, output_min, output_max] {
                if !slot.is_null() {
                    *slot = 1;
                }
            }
        }
        Ok(())
    }

    fn GetStreamCount(&self, inputs: *mut u32, outputs: *mut u32) -> windows::core::Result<()> {
        unsafe {
            *inputs = 1;
            *outputs = 1;
        }
        Ok(())
    }

    fn GetStreamIDs(
        &self,
        _input_size: u32,
        _input_ids: *mut u32,
        _output_size: u32,
        _output_ids: *mut u32,
    ) -> windows::core::Result<()> {
        not_impl()
    }

    fn GetInputStreamInfo(
        &self,
        _stream: u32,
        info: *mut MFT_INPUT_STREAM_INFO,
    ) -> windows::core::Result<()> {
        unsafe { *info = MFT_INPUT_STREAM_INFO::default() };
        Ok(())
    }

    fn GetOutputStreamInfo(&self, _stream: u32) -> windows::core::Result<MFT_OUTPUT_STREAM_INFO> {
        Ok(MFT_OUTPUT_STREAM_INFO {
            dwFlags: MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32,
            cbSize: 0,
            cbAlignment: 0,
        })
    }

    fn GetAttributes(&self) -> windows::core::Result<IMFAttributes> {
        not_impl()
    }

    fn GetInputStreamAttributes(&self, _stream: u32) -> windows::core::Result<IMFAttributes> {
        not_impl()
    }

    fn GetOutputStreamAttributes(&self, _stream: u32) -> windows::core::Result<IMFAttributes> {
        not_impl()
    }

    fn DeleteInputStream(&self, _stream: u32) -> windows::core::Result<()> {
        not_impl()
    }

    fn AddInputStreams(&self, _count: u32, _ids: *const u32) -> windows::core::Result<()> {
        not_impl()
    }

    fn GetInputAvailableType(
        &self,
        _stream: u32,
        index: u32,
    ) -> windows::core::Result<IMFMediaType> {
        if index > 0 {
            return Err(windows::core::Error::new(
                MF_E_NO_MORE_TYPES,
                "one input type",
            ));
        }
        let media_type = unsafe { MFCreateMediaType() }?;
        unsafe {
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            media_type.SetUINT64(&MF_MT_FRAME_SIZE, (64u64 << 32) | 64)?;
        }
        Ok(media_type)
    }

    fn GetOutputAvailableType(
        &self,
        _stream: u32,
        index: u32,
    ) -> windows::core::Result<IMFMediaType> {
        if index > 0 {
            return Err(windows::core::Error::new(
                MF_E_NO_MORE_TYPES,
                "one output type",
            ));
        }
        let media_type = unsafe { MFCreateMediaType() }?;
        unsafe {
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            media_type.SetUINT64(&MF_MT_FRAME_SIZE, (64u64 << 32) | 64)?;
        }
        Ok(media_type)
    }

    fn SetInputType(
        &self,
        _stream: u32,
        _media_type: Ref<IMFMediaType>,
        _flags: u32,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetOutputType(
        &self,
        _stream: u32,
        _media_type: Ref<IMFMediaType>,
        _flags: u32,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetInputCurrentType(&self, _stream: u32) -> windows::core::Result<IMFMediaType> {
        self.GetInputAvailableType(0, 0)
    }

    fn GetOutputCurrentType(&self, _stream: u32) -> windows::core::Result<IMFMediaType> {
        self.GetOutputAvailableType(0, 0)
    }

    fn GetInputStatus(&self, _stream: u32) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn GetOutputStatus(&self) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn SetOutputBounds(&self, _lower: i64, _upper: i64) -> windows::core::Result<()> {
        Ok(())
    }

    fn ProcessEvent(&self, _stream: u32, _event: Ref<IMFMediaEvent>) -> windows::core::Result<()> {
        Ok(())
    }

    fn ProcessMessage(
        &self,
        message: MFT_MESSAGE_TYPE,
        _param: usize,
    ) -> windows::core::Result<()> {
        let kind = message.0;
        if kind == MFT_MESSAGE_COMMAND_FLUSH.0 {
            let mut state = self.state.lock().unwrap();
            state.input = None;
            state.queued.clear();
        } else if kind == MFT_MESSAGE_COMMAND_DRAIN.0 {
            if self.state.lock().unwrap().input.is_some() {
                self.deliver(METransformHaveOutput.0 as u32);
            }
            self.deliver(METransformDrainComplete.0 as u32);
        } else if kind == MFT_MESSAGE_NOTIFY_START_OF_STREAM.0 {
            self.deliver(METransformNeedInput.0 as u32);
        }
        Ok(())
    }

    fn ProcessInput(
        &self,
        _stream: u32,
        psample: Ref<IMFSample>,
        _flags: u32,
    ) -> windows::core::Result<()> {
        let sample = psample.ok()?.clone();
        self.state.lock().unwrap().input = Some(sample);
        self.deliver(METransformHaveOutput.0 as u32);
        self.deliver(METransformNeedInput.0 as u32);
        Ok(())
    }

    fn ProcessOutput(
        &self,
        _flags: u32,
        _count: u32,
        outputs: *mut MFT_OUTPUT_DATA_BUFFER,
        status: *mut u32,
    ) -> windows::core::Result<()> {
        let input = self.state.lock().unwrap().input.take();
        let Some(input) = input else {
            return Err(windows::core::Error::new(
                MF_E_TRANSFORM_NEED_MORE_INPUT,
                "the mock holds no picture",
            ));
        };
        let time = unsafe { input.GetSampleTime() }?;
        let buffer =
            unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &self.texture, 0, false) }?;
        let sample = unsafe { MFCreateSample() }?;
        unsafe {
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            (*outputs).pSample = ManuallyDrop::new(Some(sample));
            *status = 0;
        }
        Ok(())
    }
}

/// A D3D11 device for the test: the hardware path when present, WARP otherwise.
fn test_device() -> (ID3D11Device, ID3D11DeviceContext) {
    if let Ok(pair) = create_device() {
        return pair;
    }
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut device = None;
    let mut context = None;
    let mut chosen: D3D_FEATURE_LEVEL = D3D_FEATURE_LEVEL_11_0;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            Some(&raw mut chosen),
            Some(&raw mut context),
        )
    }
    .unwrap();
    (device.unwrap(), context.unwrap())
}

/// A 64x64 NV12 texture of neutral gray (Y = U = V = 128), or `None` when
/// the device cannot create one.
///
/// The picture is only uploaded and copied, never bound to the pipeline or
/// a video decoder. Real decoder outputs carry `D3D11_BIND_DECODER`, but
/// WARP and the Microsoft Basic Display Adapter implement no D3D11 video
/// and refuse that flag while still supporting NV12 textures, so plainer
/// bindings are tried as a fallback. A device that refuses every binding
/// cannot run the readback tests, and they skip.
///
/// The planes are uploaded as one contiguous Y+UV block through
/// `UpdateSubresource`; NV12 initial-data arrays are driver-sensitive, while
/// this path is uniform across vendors.
fn gray_texture(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Option<ID3D11Texture2D> {
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: 64,
        Height: 64,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    for bind in [
        D3D11_BIND_DECODER.0 as u32,
        D3D11_BIND_SHADER_RESOURCE.0 as u32,
        0,
    ] {
        desc.BindFlags = bind;
        if unsafe { device.CreateTexture2D(&raw const desc, None, Some(&raw mut texture)) }.is_ok()
        {
            break;
        }
    }
    let texture = texture?;
    let mut data = vec![128u8; 64 * 64];
    data.extend_from_slice(&vec![128u8; 64 * 32]);
    unsafe {
        context.UpdateSubresource(&texture, 0, None, data.as_ptr().cast(), 64, 64 * 64);
    }
    Some(texture)
}

/// Feeds one sample through the production credit and event machinery.
fn feed(decoder: &mut MftDecoder, data: &[u8], pts: Duration, out: &mut Vec<VideoFrame>) {
    let sample = create_sample(data, pts).unwrap();
    while decoder.input_credits == 0 {
        decoder.pump_event(out).unwrap();
    }
    decoder.input_credits -= 1;
    loop {
        match unsafe { decoder.transform.ProcessInput(0, &sample, 0) } {
            Ok(()) => break,
            Err(error) if error.code() == MF_E_NOTACCEPTING => decoder.pump_event(out).unwrap(),
            Err(error) => panic!("ProcessInput failed: {error}"),
        }
    }
    while decoder.try_pump_event(out).unwrap() {}
}

/// Builds a decoder over the mock, wired exactly like [`open`], or `None`
/// when the device cannot create an NV12 texture.
fn mock_decoder() -> Option<MftDecoder> {
    startup().unwrap();
    let (device, context) = test_device();
    let texture = gray_texture(&device, &context)?;
    let manager = bind_device(&device).unwrap();
    let mock = MockMft {
        texture,
        state: Mutex::new(MockState::default()),
    };
    let transform: IMFTransform = mock.into();
    let input_type = unsafe { MFCreateMediaType() }.unwrap();
    unsafe {
        input_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .unwrap();
        input_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .unwrap();
        input_type
            .SetUINT64(&MF_MT_FRAME_SIZE, (64u64 << 32) | 64)
            .unwrap();
        transform.SetInputType(0, &input_type, 0).unwrap();
    }
    configure_output(&transform, &manager).unwrap();
    let generator: IMFMediaEventGenerator = transform.cast().unwrap();
    let (sender, events) = mpsc::channel();
    let armed = Arc::new(Mutex::new(false));
    let callback: IMFAsyncCallback = EventCallback {
        sender,
        generator: generator.clone(),
        armed: Arc::clone(&armed),
    }
    .into();
    unsafe {
        *armed.lock().unwrap() = true;
        generator.BeginGetEvent(&callback, None).unwrap();
        transform
            .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
            .unwrap();
        transform
            .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
            .unwrap();
    }
    let config = Config::Avc(AvcConfig::parse(&[1, 66, 0, 30, 0xFF, 0xE0, 0]).unwrap());
    Some(MftDecoder {
        transform,
        generator,
        callback,
        events,
        armed,
        device,
        context,
        staging: None,
        width: 64,
        height: 64,
        codec: VideoCodec::H264,
        config,
        awaiting_keyframe: false,
        input_credits: 0,
        scratch: Vec::new(),
        rgba: Vec::new(),
    })
}

#[test]
fn gray_texture_readback() {
    let (device, context) = test_device();
    let Some(texture) = gray_texture(&device, &context) else {
        eprintln!("skipping: this D3D11 device cannot create an NV12 texture");
        return;
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&raw mut desc) };
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: desc.Width,
        Height: desc.Height,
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
        device
            .CreateTexture2D(&raw const staging_desc, None, Some(&raw mut staging))
            .unwrap();
    }
    let staging = staging.unwrap();
    unsafe { context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &texture, 0, None) };
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
            .unwrap();
    }
    let stride = mapped.RowPitch as usize;
    let base = mapped.pData.cast::<u8>();
    let plane = stride * desc.Height as usize;
    let y0 = unsafe { *base };
    let uv0 = unsafe { *base.add(plane) };
    let uv1 = unsafe { *base.add(plane + 1) };
    unsafe { context.Unmap(&staging, 0) };
    assert_eq!(y0, 128, "luma plane");
    assert_eq!(uv0, 128, "chroma U");
    assert_eq!(uv1, 128, "chroma V");
}

#[test]
fn async_bridge_decodes_flushes_and_resets() {
    let Some(mut decoder) = mock_decoder() else {
        eprintln!("skipping: this D3D11 device cannot create an NV12 texture");
        return;
    };
    let packet = [0u8, 0, 0, 2, 0x65, 0];

    let mut frames = Vec::new();
    for index in 0..8u64 {
        feed(
            &mut decoder,
            &packet,
            Duration::from_millis(index * 40),
            &mut frames,
        );
    }
    assert_eq!(frames.len(), 8, "one picture per input sample");
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(frame.pts(), Duration::from_millis(index as u64 * 40));
        assert_eq!((frame.width(), frame.height()), (64, 64));
        for px in frame.pixels().as_chunks::<4>().0 {
            let spread = i32::from(px[0]).max(i32::from(px[1])).max(i32::from(px[2]))
                - i32::from(px[0]).min(i32::from(px[1])).min(i32::from(px[2]));
            assert!(spread <= 3, "neutral gray stays neutral: {px:?}");
            assert!((60..200).contains(&px[0]), "gray lands mid-range: {px:?}");
        }
    }
    assert!(
        decoder.staging.is_some(),
        "the staging texture is kept for reuse"
    );

    // Drain with nothing pending, then keep decoding on the fresh stream.
    assert!(decoder.flush().is_empty());
    let mut after = Vec::new();
    feed(
        &mut decoder,
        &packet,
        Duration::from_millis(1000),
        &mut after,
    );
    assert_eq!(after.len(), 1, "decode resumes after a drain");
    assert_eq!(after[0].pts(), Duration::from_millis(1000));

    // Reset mid-stream: stale credits and events are discarded, and the
    // bridge must re-arm its event request or the next decode stalls.
    decoder.reset();
    assert!(decoder.is_awaiting_keyframe());
    decoder.awaiting_keyframe = false;
    let mut resumed = Vec::new();
    feed(
        &mut decoder,
        &packet,
        Duration::from_millis(2000),
        &mut resumed,
    );
    feed(
        &mut decoder,
        &packet,
        Duration::from_millis(2040),
        &mut resumed,
    );
    assert_eq!(resumed.len(), 2, "decode resumes after a reset");
    assert_eq!(resumed[1].pts(), Duration::from_millis(2040));
    assert!(decoder.flush().is_empty());
}
