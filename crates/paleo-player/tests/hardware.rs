//! Tests for the optional hardware-acceleration path.
//!
//! Requesting hardware decode must never prevent playback: the player either
//! opens the platform decoder or falls back to software, and
//! [`PlayerInfo::is_hardware_video`] reports the active path honestly.
//!
//! Set `DRAWEN_FFMPEG` to an `ffmpeg` executable (or install `ffmpeg` on `PATH`)
//! to generate the fixture. Without it the tests are a no-op so the normal
//! suite never depends on an external encoder. No audio device is needed: the
//! wall clock drives these video-only playbacks deterministically.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use paleo_player::{Player, PlayerOptions, PlayerState};

/// One wall-clock step per update, roughly a 60 Hz frame loop.
const STEP: Duration = Duration::from_millis(16);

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

/// Runs the player for `span` of media time and collects the pts of every
/// newly presented picture.
fn collect_pictures(player: &mut Player, now: &mut Duration, span: Duration) -> Vec<Duration> {
    let start = player.position();
    let mut seen = Vec::new();
    for _ in 0..300 {
        *now = now.saturating_add(STEP);
        let update = player.update(*now).expect("update succeeds");
        if update.frame_changed() {
            seen.push(player.frame().expect("a changed frame exists").pts());
        }
        if player.position() >= start + span || update.state() == PlayerState::Ended {
            break;
        }
    }
    seen
}

#[test]
fn hardware_acceleration_never_prevents_playback() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: set DRAWEN_FFMPEG or install ffmpeg to run this test");
        return;
    };
    let clip =
        std::env::temp_dir().join(format!("paleo-player-hardware-{}.mp4", std::process::id()));
    generate(&ffmpeg, &clip);

    let mut player = Player::open_with(
        &clip,
        &PlayerOptions::new()
            .with_audio(false)
            .with_hardware_acceleration(true),
    )
    .expect("a hardware request opens a playable clip");
    assert!(player.info().has_video(), "video decodes on either path");
    assert!(
        !player.info().is_hardware_video() || cfg!(feature = "hardware"),
        "hardware is only reported when the build carries the backend"
    );

    player.play().expect("playback starts");
    let mut now = Duration::ZERO;
    let seen = collect_pictures(&mut player, &mut now, Duration::from_millis(500));
    assert!(
        seen.len() >= 5,
        "video presents pictures on the selected path, saw {seen:?}"
    );
    assert!(
        seen.windows(2).all(|pair| pair[1] > pair[0]),
        "pictures advance in presentation order, saw {seen:?}"
    );

    // A seek keeps the selected path playing.
    player
        .seek(Duration::from_millis(100))
        .expect("the seek succeeds");
    let after = collect_pictures(&mut player, &mut now, Duration::from_millis(300));
    assert!(
        after.len() >= 3,
        "video resumes after a seek on the selected path, saw {after:?}"
    );

    drop(player);
    let _ = std::fs::remove_file(clip);
}

#[test]
fn the_default_options_report_software_video() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: set DRAWEN_FFMPEG or install ffmpeg to run this test");
        return;
    };
    let clip =
        std::env::temp_dir().join(format!("paleo-player-software-{}.mp4", std::process::id()));
    generate(&ffmpeg, &clip);

    let player =
        Player::open_with(&clip, &PlayerOptions::new().with_audio(false)).expect("the clip opens");
    assert!(player.info().has_video());
    assert!(
        !player.info().is_hardware_video(),
        "the default path stays software even in a hardware build"
    );

    drop(player);
    let _ = std::fs::remove_file(clip);
}
