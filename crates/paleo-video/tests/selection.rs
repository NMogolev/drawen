//! Selection tests for the optional hardware path.
//!
//! A hardware request must never turn a playable file into an error: the
//! selector either opens the platform decoder or falls back to software, and
//! both paths present the same pictures.
//!
//! Set `DRAWEN_FFMPEG` to an `ffmpeg` executable (or install `ffmpeg` on `PATH`)
//! to generate the fixture. Without it the tests are a no-op so the normal
//! suite never depends on an external encoder.

use std::path::Path;
use std::process::Command;

use paleo::{Event, Media, VideoDecoder, VideoFrame};
use paleo_video::{DecoderOptions, open_decoder, open_decoder_with};

fn ffmpeg() -> Option<std::ffi::OsString> {
    std::env::var_os("DRAWEN_FFMPEG").or_else(|| {
        Command::new("ffmpeg")
            .arg("-version")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|_| std::ffi::OsString::from("ffmpeg"))
    })
}

fn generate(ffmpeg: &std::ffi::OsString, clip: &Path) {
    let status = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=25:duration=1",
            "-c:v",
            "libx264",
            "-profile:v",
            "high",
            "-bf",
            "2",
            "-x264-params",
            "keyint=10:min-keyint=10:scenecut=0",
            "-pix_fmt",
            "yuv420p",
            "-an",
        ])
        .arg(clip)
        .status()
        .expect("ffmpeg starts");
    assert!(status.success(), "ffmpeg must generate {}", clip.display());
}

/// Feeds packets until the decoder presents a picture.
fn first_picture(media: &mut Media, decoder: &mut Box<dyn VideoDecoder>) -> VideoFrame {
    for _ in 0..60 {
        match media.next_event().expect("the clip demuxes") {
            Event::Video(packet) => {
                let frames = decoder.decode(&packet).expect("the packet decodes");
                if let Some(frame) = frames.into_iter().next() {
                    return frame;
                }
            }
            Event::Audio(_) => {}
            Event::EndOfStream => break,
        }
    }
    panic!("the clip must produce a picture");
}

#[test]
fn a_hardware_request_plays_wherever_software_plays() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: set DRAWEN_FFMPEG or install ffmpeg to run this test");
        return;
    };
    let clip =
        std::env::temp_dir().join(format!("paleo-video-selection-{}.mp4", std::process::id()));
    generate(&ffmpeg, &clip);

    let mut media = Media::open(&clip).expect("the clip opens");
    let info = media.info().video().expect("the clip has video").clone();

    // The plain selector stays software-only.
    let mut software = open_decoder(&info).expect("the software backend opens");
    let frame = first_picture(&mut media, &mut software);
    assert_eq!((frame.width(), frame.height()), (160, 90));

    // Default options select exactly the same path.
    let mut media = Media::open(&clip).expect("the clip reopens");
    let selected =
        open_decoder_with(&info, &DecoderOptions::new()).expect("default options open");
    assert!(!selected.is_hardware(), "the default path is software");
    let mut decoder = selected.into_decoder();
    let frame = first_picture(&mut media, &mut decoder);
    assert_eq!((frame.width(), frame.height()), (160, 90));

    // A hardware request either opens the platform decoder or falls back to
    // software; either way the clip plays.
    let mut media = Media::open(&clip).expect("the clip reopens");
    let selected = open_decoder_with(&info, &DecoderOptions::new().with_hardware(true))
        .expect("a hardware request never fails a playable codec");
    assert!(
        !selected.is_hardware() || cfg!(feature = "hardware"),
        "hardware is only reported when the build carries the backend"
    );
    let mut decoder = selected.into_decoder();
    let frame = first_picture(&mut media, &mut decoder);
    assert_eq!((frame.width(), frame.height()), (160, 90));

    let _ = std::fs::remove_file(clip);
}
