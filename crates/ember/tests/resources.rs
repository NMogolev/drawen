//! M2 resource smoke tests: buffers, staging ring, textures, caches.
//!
//! Skips on machines without Vulkan, like the context test.

use ember::{
    AddressMode, Buffer, BufferUsage, Context, Filter, Format, Memory, SamplerCache, SamplerDesc,
    ShaderModule, StagingRing, Texture, TextureUsage,
};

fn context() -> Option<Context> {
    // Validation is opt-in (`EMBER_VALIDATION=1`); run these tests with it set
    // to double as a validation-layer audit of every resource path.
    match Context::new() {
        Ok(context) => Some(context),
        Err(error) if error.is_missing_vulkan() => {
            eprintln!("no Vulkan available on this machine; skipping");
            None
        }
        Err(error) => panic!("unexpected context error: {error}"),
    }
}

#[test]
fn host_visible_buffer_roundtrip() {
    let Some(context) = context() else { return };
    let mut buffer =
        Buffer::new(&context, 256, BufferUsage::STORAGE, Memory::Upload).expect("buffer");
    let data = [0xABu8; 128];
    buffer.write(64, &data).expect("write");
    let mut out = [0u8; 128];
    buffer.read(64, &mut out).expect("read");
    assert_eq!(out, data);
    assert!(buffer.write(200, &data).is_err());
    let device_only =
        Buffer::new(&context, 64, BufferUsage::VERTEX, Memory::Device).expect("device buffer");
    assert!(matches!(
        device_only.read(0, &mut out),
        Err(ember::Error::NotHostVisible)
    ));
}

#[test]
fn staged_buffer_upload() {
    let Some(context) = context() else { return };
    let mut ring = StagingRing::new(&context).expect("ring");
    let dst = Buffer::new(&context, 1024, BufferUsage::TRANSFER_DST, Memory::Device).expect("dst");
    let data: Vec<u8> = (0u8..=250).cycle().take(512).collect();
    ring.upload_buffer(dst.handle(), 128, &data)
        .expect("upload");
    let readback =
        Buffer::new(&context, 512, BufferUsage::TRANSFER_DST, Memory::Readback).expect("readback");
    ring.copy_buffer(dst.handle(), 128, readback.handle(), 0, 512)
        .expect("readback copy");
    ring.wait_idle().expect("wait");
    let mut out = [0u8; 512];
    readback.read(0, &mut out).expect("read");
    assert_eq!(out.as_slice(), data.as_slice());
    let stats = ring.stats();
    assert_eq!(stats.uploads, 2);
    assert_eq!(stats.bytes_uploaded, 512);
}

#[test]
fn texture_upload_and_readback() {
    let Some(context) = context() else { return };
    let mut ring = StagingRing::new(&context).expect("ring");
    let mut texture = Texture::new(
        &context,
        4,
        4,
        Format::Rgba8Unorm,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_SRC | TextureUsage::TRANSFER_DST,
    )
    .expect("texture");
    let pixels: Vec<u8> = (0..64).collect();
    texture.upload(&mut ring, &pixels).expect("upload");
    assert!(matches!(
        texture.upload(&mut ring, &pixels[..63]),
        Err(ember::Error::SizeMismatch)
    ));
    let readback =
        Buffer::new(&context, 64, BufferUsage::TRANSFER_DST, Memory::Readback).expect("readback");
    ring.copy_image_to_buffer(texture.handle(), 4, 4, readback.handle())
        .expect("readback copy");
    ring.wait_idle().expect("wait");
    let mut out = [0u8; 64];
    readback.read(0, &mut out).expect("read");
    assert_eq!(out.as_slice(), pixels.as_slice());
}

#[test]
fn texture_region_upload_preserves_surroundings() {
    let Some(context) = context() else { return };
    let mut ring = StagingRing::new(&context).expect("ring");
    let mut texture = Texture::new(
        &context,
        4,
        4,
        Format::Rgba8Unorm,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_SRC | TextureUsage::TRANSFER_DST,
    )
    .expect("texture");
    let pixels: Vec<u8> = (0..64).collect();
    texture.upload(&mut ring, &pixels).expect("full upload");
    // Overwrite the 2x2 region at (1,1) with 0xFF; the other 12 texels stay.
    let patch = [0xFFu8; 16];
    texture
        .upload_region(&mut ring, 1, 1, 2, 2, &patch)
        .expect("region upload");
    assert!(matches!(
        texture.upload_region(&mut ring, 3, 3, 2, 2, &patch),
        Err(ember::Error::InvalidSize)
    ));
    let readback =
        Buffer::new(&context, 64, BufferUsage::TRANSFER_DST, Memory::Readback).expect("readback");
    ring.copy_image_to_buffer(texture.handle(), 4, 4, readback.handle())
        .expect("readback copy");
    ring.wait_idle().expect("wait");
    let mut out = [0u8; 64];
    readback.read(0, &mut out).expect("read");
    let mut expected = pixels.clone();
    for y in 1..3 {
        for x in 1..3 {
            let offset = (y * 4 + x) * 4;
            expected[offset..offset + 4].copy_from_slice(&[0xFF; 4]);
        }
    }
    assert_eq!(out.as_slice(), expected.as_slice());
}

#[test]
fn batched_region_uploads_submit_once() {
    let Some(context) = context() else { return };
    let mut ring = StagingRing::new(&context).expect("ring");
    let mut texture = Texture::new(
        &context,
        4,
        4,
        Format::Rgba8Unorm,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_SRC | TextureUsage::TRANSFER_DST,
    )
    .expect("texture");
    let pixels = vec![0u8; 64];
    ring.set_batched(true);
    texture.upload(&mut ring, &pixels).expect("full upload");
    // Four 1x1 corner patches queued in the same batch.
    texture
        .upload_region(&mut ring, 0, 0, 1, 1, &[10, 20, 30, 255])
        .expect("tl");
    texture
        .upload_region(&mut ring, 3, 0, 1, 1, &[40, 50, 60, 255])
        .expect("tr");
    texture
        .upload_region(&mut ring, 0, 3, 1, 1, &[70, 80, 90, 255])
        .expect("bl");
    texture
        .upload_region(&mut ring, 3, 3, 1, 1, &[100, 110, 120, 255])
        .expect("br");
    assert!(ring.has_queued());
    assert_eq!(ring.stats().uploads, 0);
    ring.flush_batch().expect("flush");
    assert!(!ring.has_queued());
    assert_eq!(ring.stats().uploads, 1);
    ring.set_batched(false);

    let readback =
        Buffer::new(&context, 64, BufferUsage::TRANSFER_DST, Memory::Readback).expect("readback");
    ring.copy_image_to_buffer(texture.handle(), 4, 4, readback.handle())
        .expect("readback copy");
    ring.wait_idle().expect("wait");
    let mut out = [0u8; 64];
    readback.read(0, &mut out).expect("read");
    assert_eq!(&out[0..4], &[10, 20, 30, 255]);
    assert_eq!(&out[12..16], &[40, 50, 60, 255]);
    assert_eq!(&out[48..52], &[70, 80, 90, 255]);
    assert_eq!(&out[60..64], &[100, 110, 120, 255]);
}

#[test]
fn ring_wraps_and_recycles() {
    let Some(context) = context() else { return };
    let mut ring = StagingRing::with_capacity(&context, 1024).expect("ring");
    let dst = Buffer::new(&context, 512, BufferUsage::TRANSFER_DST, Memory::Device).expect("dst");
    let data = [7u8; 512];
    for _ in 0..8 {
        ring.upload_buffer(dst.handle(), 0, &data).expect("upload");
    }
    ring.wait_idle().expect("wait");
    let stats = ring.stats();
    assert_eq!(stats.wraps, 3, "two 512-byte uploads per pass: {stats:?}");
    assert_eq!(stats.uploads, 8);
    assert_eq!(stats.pending_batches, 0);
    assert_eq!(stats.used, 0);
}

#[test]
fn ring_reclaims_tail_incrementally_without_stalling() {
    let Some(context) = context() else { return };
    // 1024-byte ring; upload 512 bytes, let it finish, then upload 512 + 512
    // more: the third upload wraps around to offset 0, which was already freed
    // by `prune()` advancing `tail`, so it must wrap with zero stalls.
    let mut ring = StagingRing::with_capacity(&context, 1024).expect("ring");
    let dst = Buffer::new(&context, 1536, BufferUsage::TRANSFER_DST, Memory::Device).expect("dst");
    let first = [1u8; 512];
    let second = [2u8; 512];
    let third = [3u8; 512];
    ring.upload_buffer(dst.handle(), 0, &first).expect("first");
    ring.wait_idle().expect("first completes");
    assert_eq!(ring.stats().used, 0);

    ring.upload_buffer(dst.handle(), 512, &second)
        .expect("second");
    ring.upload_buffer(dst.handle(), 1024, &third)
        .expect("third wraps into reclaimed space");
    let stats = ring.stats();
    assert_eq!(stats.wraps, 1);
    assert_eq!(stats.stalls, 0, "reclaimed tail must avoid stalling: {stats:?}");

    let readback =
        Buffer::new(&context, 1536, BufferUsage::TRANSFER_DST, Memory::Readback).expect("readback");
    ring.copy_buffer(dst.handle(), 0, readback.handle(), 0, 1536)
        .expect("readback");
    ring.wait_idle().expect("wait");
    let mut out = vec![0u8; 1536];
    readback.read(0, &mut out).expect("read");
    assert_eq!(&out[0..512], &first);
    assert_eq!(&out[512..1024], &second);
    assert_eq!(&out[1024..1536], &third);
}

#[test]
fn oversized_upload_uses_dedicated_staging() {
    let Some(context) = context() else { return };
    let mut ring = StagingRing::with_capacity(&context, 1024).expect("ring");
    let dst = Buffer::new(&context, 4096, BufferUsage::TRANSFER_DST, Memory::Device).expect("dst");
    let data = vec![3u8; 4096];
    ring.upload_buffer(dst.handle(), 0, &data).expect("upload");
    ring.wait_idle().expect("wait");
    assert_eq!(ring.stats().bytes_uploaded, 4096);
    assert_eq!(ring.stats().wraps, 0);
}

#[test]
fn sampler_cache_evicts_and_counts() {
    let Some(context) = context() else { return };
    let mut cache = SamplerCache::with_budget(&context, 2);
    let a = SamplerDesc::default();
    let b = SamplerDesc {
        filter: Filter::Nearest,
        ..SamplerDesc::default()
    };
    let c = SamplerDesc {
        address: AddressMode::Repeat,
        ..SamplerDesc::default()
    };
    let first = cache.get(a).expect("sampler");
    assert_eq!(cache.get(a).expect("hit"), first);
    cache.get(b).expect("sampler");
    cache.get(c).expect("sampler");
    let stats = cache.stats();
    assert_eq!(stats.entries, 2);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 3);
    assert_eq!(stats.evictions, 1);
}

#[test]
fn shader_module_validates_spirv_shape() {
    let Some(context) = context() else { return };
    assert!(matches!(
        ShaderModule::from_spirv(&context, &[0u8; 3]),
        Err(ember::Error::InvalidSpirv)
    ));
    // A minimal valid module: header, OpCapability Shader, OpMemoryModel.
    let words: [u32; 10] = [
        0x0723_0203,
        0x0001_0000,
        0,
        1,
        0,
        0x0002_0011,
        1,
        0x0003_000E,
        0,
        1,
    ];
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
    ShaderModule::from_spirv(&context, &bytes).expect("minimal module");
}
