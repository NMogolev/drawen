//! Reproducible headless GPU frame benchmark for the ember executor.
//!
//! Run with `cargo run --release -p drawen-vulkan --example frame_benchmark`.
//! The scene and measurement harness mirror the software `frame_benchmark`
//! (same dense grid, 240 measured frames after warmup, median/p99/worst), so
//! the two executors can be compared on identical load. Machines without a
//! Vulkan loader or device skip instead of failing.
//!
//! Each `render` call waits for the previous submit before reusing its
//! recorder and buffers, so the reported times are the sustained CPU+GPU
//! cost of one frame — exactly what a window redraw pays. Presentation is
//! excluded: it needs a native surface and is measured by the windowed
//! examples instead.

use std::hint::black_box;
use std::time::{Duration, Instant};

use drawen_core::{Color, Point, Rect, Size};
use drawen_render::{DisplayList, FrameDamage, PaintContext};
use drawen_vulkan::VulkanRenderer;
use ember::Context;

const SAMPLES: usize = 240;

fn main() {
    let context = match Context::new() {
        Ok(context) => context,
        Err(error) if error.is_missing_vulkan() => {
            eprintln!("no Vulkan available on this machine; skipping");
            return;
        }
        Err(error) => {
            eprintln!("ember context failed: {error}");
            std::process::exit(1);
        }
    };
    println!("ember GPU frame benchmark ({SAMPLES} measured frames; p99 after warmup)");
    println!("device: {}\n", context.device_name());
    pipeline_cache_benchmark(&context);
    gpu_fill_benchmark(&context, 1_920, 1_080);
    gpu_fill_benchmark(&context, 3_840, 2_160);
    gpu_damage_benchmark(&context, 1_920, 1_080);
    gpu_damage_benchmark(&context, 3_840, 2_160);
}

/// Cold renderer creation compiles the five pipelines; warm creation seeds
/// them from the serialized cache blob. The blob travels in memory here so
/// the numbers isolate the driver cost, not the filesystem.
fn pipeline_cache_benchmark(context: &Context) {
    const ITERATIONS: usize = 5;
    let mut cold = Vec::with_capacity(ITERATIONS);
    let mut blob = Vec::new();
    for _ in 0..ITERATIONS {
        let started = Instant::now();
        let renderer = VulkanRenderer::new(context, 256, 192).expect("renderer is created");
        cold.push(started.elapsed());
        blob = renderer
            .pipeline_cache_data()
            .expect("pipeline cache serializes");
    }
    let mut warm = Vec::with_capacity(ITERATIONS);
    for _ in 0..ITERATIONS {
        let started = Instant::now();
        let renderer =
            VulkanRenderer::with_cache_data(context, 256, 192, &blob).expect("renderer is created");
        warm.push(started.elapsed());
        black_box(renderer.stats());
    }
    println!("renderer creation (256x192, {ITERATIONS} runs each)");
    println!(
        "  cold (empty cache)   median {:>10.2} us",
        microseconds(percentile(&cold, 50))
    );
    println!(
        "  warm ({} byte blob)  median {:>10.2} us\n",
        blob.len(),
        microseconds(percentile(&warm, 50))
    );
}

fn gpu_fill_benchmark(context: &Context, width: u32, height: u32) {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rect(
        Rect::new(
            Point::ZERO,
            fixed_size(u32_to_f32(width), u32_to_f32(height)),
        ),
        Color::rgba8(32, 96, 160, 255),
    );
    let mut renderer =
        VulkanRenderer::new(context, width, height).expect("benchmark target is created");
    renderer
        .render(&list, 1.0, FrameDamage::Full)
        .expect("fill renders");
    let samples = measure_with_stats(&mut renderer, |renderer| {
        renderer
            .render(&list, 1.0, FrameDamage::Full)
            .expect("fill renders");
    });
    let median = percentile(&samples.total, 50);
    let pixels_per_second = f64::from(width) * f64::from(height) / median.as_secs_f64();
    println!("ember fill {width}x{height}");
    print_breakdown(&samples);
    println!(
        "  median fill rate {:.2} Gpixel/s\n",
        pixels_per_second / 1e9
    );
}

fn gpu_damage_benchmark(context: &Context, width: u32, height: u32) {
    let list = grid_scene(width, height);
    let mut renderer =
        VulkanRenderer::new(context, width, height).expect("benchmark target is created");
    renderer
        .render(&list, 1.0, FrameDamage::Full)
        .expect("scene renders");

    let full = measure_with_stats(&mut renderer, |renderer| {
        renderer
            .render(&list, 1.0, FrameDamage::Full)
            .expect("scene renders");
    });
    // A single damaged cell, grown by the effect margin the runtime uses.
    let region = Rect::new(Point::new(400.0, 300.0), fixed_size(88.0, 88.0));
    let damaged = measure_with_stats(&mut renderer, |renderer| {
        renderer
            .render(&list, 1.0, FrameDamage::Region(region))
            .expect("scene renders");
    });
    let unchanged = measure(|| {
        renderer
            .render(&list, 1.0, FrameDamage::Unchanged)
            .expect("scene renders");
    });

    println!("ember damage {width}x{height} ({} commands)", list.len());
    println!("  full repaint");
    print_breakdown(&full);
    println!("  one damaged region");
    print_breakdown(&damaged);
    println!("  unchanged frame");
    print_timing(&unchanged);
    let speedup =
        percentile(&full.total, 50).as_secs_f64() / percentile(&damaged.total, 50).as_secs_f64();
    println!("  median region speedup {speedup:.1}x");
    println!("  note: 2-slot frame ring overlaps CPU prepare/encode with GPU execution\n");
}

/// The same dense grid the software benchmark uses: rounded fills plus
/// strokes on a 40px cell, giving the culler many commands to skip.
fn grid_scene(width: u32, height: u32) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    let cell = 40.0;
    let mut y = 0.0;
    while y < u32_to_f32(height) {
        let mut x = 0.0;
        while x < u32_to_f32(width) {
            let rect = Rect::new(
                Point::new(x + 2.0, y + 2.0),
                fixed_size(cell - 4.0, cell - 4.0),
            );
            paint.fill_rounded_rect(rect, 6.0, Color::rgba8(32, 96, 160, 255));
            paint.stroke_rounded_rect(rect, 6.0, 1.5, Color::rgba8(200, 220, 240, 255));
            x += cell;
        }
        y += cell;
    }
    list
}

struct FrameSamples {
    total: Vec<Duration>,
    cpu_prepare: Vec<Duration>,
    cpu_encode: Vec<Duration>,
    gpu: Vec<Duration>,
}

fn measure_with_stats(
    renderer: &mut VulkanRenderer,
    mut frame: impl FnMut(&mut VulkanRenderer),
) -> FrameSamples {
    for _ in 0..16 {
        frame(renderer);
    }
    let mut total = Vec::with_capacity(SAMPLES);
    let mut cpu_prepare = Vec::with_capacity(SAMPLES);
    let mut cpu_encode = Vec::with_capacity(SAMPLES);
    let mut gpu = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        frame(renderer);
        total.push(started.elapsed());
        let stats = renderer.stats();
        cpu_prepare.push(Duration::from_nanos(stats.last_cpu_prepare_ns));
        cpu_encode.push(Duration::from_nanos(stats.last_cpu_encode_ns));
        gpu.push(Duration::from_nanos(stats.last_gpu_ns));
    }
    FrameSamples {
        total,
        cpu_prepare,
        cpu_encode,
        gpu,
    }
}

fn print_breakdown(samples: &FrameSamples) {
    print_timing(&samples.total);
    println!(
        "  breakdown (median): cpu_prepare {:>7.2} us  cpu_encode {:>7.2} us  gpu {:>7.2} us",
        microseconds(percentile(&samples.cpu_prepare, 50)),
        microseconds(percentile(&samples.cpu_encode, 50)),
        microseconds(percentile(&samples.gpu, 50)),
    );
}

fn measure(mut frame: impl FnMut()) -> Vec<Duration> {
    for _ in 0..16 {
        frame();
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        frame();
        samples.push(started.elapsed());
    }
    samples
}

fn print_timing(samples: &[Duration]) {
    println!(
        "  median {:>8.2} us  p99 {:>8.2} us  worst {:>8.2} us",
        microseconds(percentile(samples, 50)),
        microseconds(percentile(samples, 99)),
        microseconds(*samples.iter().max().expect("samples are non-empty")),
    );
}

fn percentile(samples: &[Duration], percentile: usize) -> Duration {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let index = (percentile * (sorted.len() - 1)).div_ceil(100);
    sorted[index]
}

fn microseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000_000.0
}

fn fixed_size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("benchmark dimensions are finite")
}

fn u32_to_f32(value: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}
