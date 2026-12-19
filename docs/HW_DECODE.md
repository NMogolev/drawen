# Hardware video decoding

Paleo's default video path is pure Rust: `paleo-video` maps a track's codec to
a software decoder crate. This document defines the optional hardware path:
one new low-level crate, `paleo-hw`, that implements the existing
[`paleo::VideoDecoder`] contract on the platform decoders of all three targets
Drawen supports — Windows, Linux, and macOS — and a selection layer that falls
back to software without changing playback behavior.

## Goals

- Hardware decode is an option, not a dependency of the default build. A build
  without the `hardware` feature behaves byte-for-byte as before.
- The `VideoDecoder` contract is unchanged: synchronous, single-threaded from
  the caller's point of view, RGBA pictures out. Platform asynchrony stays
  inside `paleo-hw`.
- Every failure to probe, open, or configure a hardware decoder falls back to
  the software backend. The application learns which path is active through
  `PlayerInfo`, never through a black frame.
- Widgets keep their contract: no platform APIs in widget code. `Video` asks
  for a session; the session asks the player; the player asks `paleo-video`.

## Platform backends

| Platform | API | Codecs (driver-dependent) | Output surface |
| --- | --- | --- | --- |
| Windows | Media Foundation hardware MFT + D3D11 | H.264, HEVC (VP9/AV1 later) | NV12 `ID3D11Texture2D` |
| Linux | VA-API through runtime-loaded `libva` | H.264 (HEVC/VP9/AV1 fall back to software) | NV12 `VASurface` |
| macOS | VideoToolbox `VTDecompressionSession` | H.264, HEVC | `CVPixelBuffer` (420v) |

All three follow the same shape:

1. **Probe.** Enumerate the platform's decoder capabilities for the track's
   codec without opening a session. A probe answers "can this machine decode
   this codec in hardware", which is a driver question, not a build question.
2. **Open.** Create the platform session from `VideoTrackInfo`: dimensions,
   frame rate, and the container configuration record (`avcC`, `hvcC`, `av1C`).
3. **Decode.** Feed one `VideoPacket`, collect the pictures that are ready.
   Reorder windows mean a packet can produce zero pictures, exactly as the
   software backends do.
4. **Convert.** Read the decoded surface back and convert to tightly packed
   RGBA with the same color math as `paleo-h264` (limited-range BT.601 below
   720 lines, BT.709 at or above). Readback is the first milestone; zero-copy
   is a later one (below).
5. **Reset and flush.** Seek maps to the platform flush plus a fresh
   start-of-stream, and the decoder returns to the awaiting-keyframe state.
   End of stream maps to the platform drain.

### Windows: Media Foundation

- `MFTEnumEx` with `MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT` and **no
  input/output type filters**: hardware MFTs negotiate codecs dynamically, and
  type filters wrongly exclude them. Each candidate is activated and tested
  with `SetInputType(TEST_ONLY)` for the track's codec instead.
- Every activation sets `MF_TRANSFORM_ASYNC_UNLOCK = 1` **before**
  `ActivateObject`; a locked async MFT rejects every type negotiation with
  `MF_E_TRANSFORM_ASYNC_LOCKED`.
- `MFCreateDXGIDeviceManager` binds a D3D11 device created with
  `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` and multithread protection.
- Hardware MFTs are asynchronous. `paleo-hw` implements `IMFAsyncCallback` and
  bridges `METransformNeedInput` / `METransformHaveOutput` events through a
  bounded channel; `decode` feeds one sample and collects outputs until the
  MFT asks for input again. The caller never sees a callback thread.
- One `BeginGetEvent` request is outstanding at a time, tracked by an `armed`
  flag shared with the callback. The flag is never held across
  `BeginGetEvent`: an MFT may deliver a queued event synchronously from that
  call, and a held lock would deadlock the re-entrant callback. Every received
  event re-arms; a failed arm clears the flag.
- MP4 packets arrive with length-prefixed NAL units; the backend converts them
  to Annex B and prepends the parameter sets from `avcC`/`hvcC` on keyframes,
  which is the framing every hardware MFT accepts.
- Output samples carry an `IMFDXGIBuffer`; the backend copies the decoder
  subresource into a staging texture, maps it, and converts NV12 to RGBA.
- Flush drains the event channel (with a conditional re-arm) and issues
  `MFT_MESSAGE_COMMAND_FLUSH`; reset only restarts the stream messages and
  keeps queued events — a stale `HaveOutput` answers `NEED_MORE_INPUT` and a
  stale input credit is retried, while discarding the fresh post-start
  `NeedInput` would stall the session.

### Linux: VA-API

- `libva` and `libva-drm` are loaded at runtime (`libloading`), so a build
  never links them and a machine without them simply probes "unavailable".
- The display comes from a DRM render node (`/dev/dri/renderD*`), not from X11
  or Wayland: decoding works headless and under any compositor.
- The supported subset is progressive 4:2:0 8-bit H.264. Streams the software
  parser already refuses (MBAFF, FMO, SP/SI, >8-bit, non-4:2:0) plus POC type
  1, field coding, and transform-bypass are rejected at open, so the session
  falls back to software instead of misdecoding. HEVC, VP9, and AV1 probe
  unavailable for now.
- VA-API decodes macroblocks but leaves the bitstream plumbing to the caller.
  `paleo-hw` parses slice headers and derives POC, the DPB, reference lists,
  and adaptive marking with the same algorithms as the software decoder
  (parameter sets come from its pinned parser), then fills the `va.h` picture,
  slice, weight, and IQ-matrix buffers exactly like FFmpeg's `vaapi_h264.c`.
  The layouts and fills are plain data with no FFI, so their tests run on
  every host.
- The profile is matched to the SPS (`vaQueryConfigEntrypoints` +
  `vaGetConfigAttributes` for VLD with YUV420 render targets), with the common
  profile fallbacks; one surface pool is sized to the DPB plus the reorder
  window, and one `vaBeginPicture`/`vaRenderPicture`/`vaEndPicture` submission
  carries every slice of a picture, followed by `vaSyncSurface`.
- Output order mirrors the software backend: a depth-4 reorder window assigns
  the smallest unassigned container pts to the earliest `PicOrderCnt`.
- `vaDeriveImage` reads the NV12 surface zero-copy; drivers that cannot derive
  an NV12 image fall back to `vaCreateImage` + `vaGetImage`. The crop is
  applied during conversion, which matches the other backends.
- Seek: destroy and recreate the context (the cheap, driver-safe flush; the
  surface pool survives) and return to awaiting-keyframe.

### macOS: VideoToolbox

- Probe is `VTIsHardwareDecodeSupported` for the codec's Core Media fourcc.
- `CMVideoFormatDescription` is built from the `avcC`/`hvcC` parameter sets;
  `VTDecompressionSessionCreate` requires the hardware decoder and requests
  420v (limited-range NV12) output.
- Packets keep the length-prefixed framing MP4 carries (Annex B packets are
  rewritten into it) and become `CMBlockBuffer`/`CMSampleBuffer` values with
  the pts attached as a nanosecond `CMTime`.
- Frames are submitted synchronously and settled with
  `VTDecompressionSessionWaitForAsynchronousFrames` before the outputs are
  drained, so the callback only retains each `CVPixelBuffer` into a
  mutex-guarded collection — no event channel is needed because the session
  is quiet by the time the caller collects.
- `CVPixelBufferLockBaseAddress` reads the two NV12 planes; conversion matches
  the other backends.
- Seek: VideoToolbox has no flush call, so the session is settled,
  invalidated, and released, queued outputs are dropped, and `decode` builds
  a fresh session on the next keyframe; the decoder returns to
  awaiting-keyframe.

## Selection and fallback

`paleo-video` grows one optional feature, `hardware`, and one entry point:

```rust
pub struct DecoderOptions { /* with_hardware(bool) builder */ }
pub struct SelectedDecoder { /* is_hardware(), into_decoder() */ }
pub fn open_decoder_with(info: &VideoTrackInfo, options: &DecoderOptions)
    -> Result<SelectedDecoder>;
```

With hardware requested the selector probes `paleo-hw` first and opens it when
the probe succeeds; any probe or open failure falls through to the software
match. `open_decoder` keeps its current meaning: software only. The selection
reports which path produced the decoder so a player can surface it without
inspecting the decoder itself.

`paleo-player` exposes the choice as `PlayerOptions::with_hardware_acceleration`
(default `false`, opt-in) and reports the active path through
`PlayerInfo::is_hardware_video`. A mid-stream hardware failure surfaces as a
decode error like any other decoder failure; the session is selected once at
open, so a driver that dies mid-playback keeps reporting its error until the
file is reopened.

## Frugality and threading

- One hardware session per player, created lazily on the first open with the
  option set; probing allocates nothing persistent.
- The event bridge is a bounded channel; a stalled driver times out into a
  decode error instead of hanging the UI thread forever.
- Staging textures and surface pools are sized to the reorder window and
  reused across frames; nothing grows with playback time.
- `MFStartup` runs once per process behind `Once`; the VA-API handle and the
  VideoToolbox session are owned by the decoder and released on drop.

## Zero-copy roadmap (later milestone)

Readback costs one GPU→CPU copy per frame. The servo interop crates already
show the shared-texture path for each platform: D3D11 NT handles on Windows,
Vulkan dmabuf/EGL on Linux, IOSurface on macOS. A later milestone presents the
decoder's NV12 surface as a backend-neutral shared texture that the `wgpu`
backend samples directly, with the software renderer keeping the readback
path. The `VideoDecoder` contract stays RGBA for the CPU path; the shared
texture is an additional capability, not a replacement.

## Milestones

1. Design (this document) and the `paleo-hw` crate boundary.
2. Windows Media Foundation backend (H.264, HEVC) — implemented. The async
   bridge is verified end to end by a mock async MFT integration test (decode,
   pts preservation, flush, reset, staging reuse) plus an NV12 readback test,
   because a machine whose driver installs no hardware decode MFT cannot run
   the live path; probe/open there fall back to software by design. Both
   tests need a D3D11 device that can create NV12 textures. The mock picture
   falls back from decoder bindings to plain ones, because WARP and the
   Microsoft Basic Display Adapter implement no D3D11 video yet may still
   support NV12 textures; a device that refuses every binding skips the
   tests instead of failing.
3. Selection in `paleo-video` and `paleo-player`, `PlayerInfo` reporting —
   implemented behind the opt-in `hardware` feature, with ffmpeg-gated
   selection tests and a verified software fallback on machines without a
   hardware decode MFT.
4. Linux VA-API backend (H.264) — implemented and cross-checked against
   `x86_64-unknown-linux-gnu`; the bitstream bookkeeping and buffer fills are
   host-tested against the software decoder's algorithms and FFmpeg's fills.
   Live verification needs a Linux machine with a VA-API driver.
5. macOS VideoToolbox backend — implemented and cross-checked against
   `x86_64-apple-darwin`; live verification needs a Mac.
6. Zero-copy presentation into the GPU backends.
