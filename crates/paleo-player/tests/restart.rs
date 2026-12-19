//! Regression tests for restarting and backward-seeking a playing video.
//!
//! After a finished clip is restarted, the pictures of the new decode epoch
//! must keep being presented instead of freezing on the first frame while the
//! clock runs on. The same applies to a backward seek during playback.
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

fn open(clip: &Path) -> Player {
    Player::open_with(clip, &PlayerOptions::new().with_audio(false))
        .expect("the clip opens without audio")
}

/// Plays to the end, advancing the wall clock one step per update.
fn play_to_end(player: &mut Player, now: &mut Duration) {
    player.play().expect("playback starts");
    for _ in 0..300 {
        *now = now.saturating_add(STEP);
        let update = player.update(*now).expect("update succeeds");
        if update.state() == PlayerState::Ended {
            return;
        }
    }
    panic!("a one-second clip must reach the end");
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
        if player.position() >= start + span {
            break;
        }
    }
    seen
}

#[test]
fn restarting_a_finished_video_keeps_presenting_pictures() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: set DRAWEN_FFMPEG or install ffmpeg to run this test");
        return;
    };
    let clip =
        std::env::temp_dir().join(format!("paleo-player-restart-{}.mp4", std::process::id()));
    generate(&ffmpeg, &clip);

    let mut player = open(&clip);
    let mut now = Duration::ZERO;
    // The report was about repeated restarts; every one of them must decode a
    // fresh epoch instead of freezing on the first picture.
    for restart in 0..3 {
        play_to_end(&mut player, &mut now);
        assert!(
            player.frame().expect("a picture was presented").pts() >= Duration::from_millis(800),
            "the clip played to its end"
        );

        player.play().expect("the finished clip restarts");
        let seen = collect_pictures(&mut player, &mut now, Duration::from_millis(600));
        assert!(
            seen.len() >= 5,
            "restart {restart}: video must keep presenting pictures, saw {seen:?}"
        );
        assert!(
            seen.windows(2).all(|pair| pair[1] > pair[0]),
            "restart {restart}: pictures advance in presentation order, saw {seen:?}"
        );
        assert!(
            seen[0] <= Duration::from_millis(80),
            "restart {restart}: the new epoch starts near zero, saw {seen:?}"
        );
        assert!(
            seen.iter().copied().max().unwrap_or_default() >= Duration::from_millis(400),
            "restart {restart}: video follows the playhead, saw {seen:?}"
        );
    }

    drop(player);
    let _ = std::fs::remove_file(clip);
}

#[test]
fn a_backward_seek_keeps_presenting_pictures() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: set DRAWEN_FFMPEG or install ffmpeg to run this test");
        return;
    };
    let clip =
        std::env::temp_dir().join(format!("paleo-player-backseek-{}.mp4", std::process::id()));
    generate(&ffmpeg, &clip);

    let mut player = open(&clip);
    let mut now = Duration::ZERO;
    player.play().expect("playback starts");
    while player.position() < Duration::from_millis(600) {
        now = now.saturating_add(STEP);
        player.update(now).expect("update succeeds");
        assert!(now < Duration::from_secs(5), "playback must advance");
    }

    player
        .seek(Duration::from_millis(100))
        .expect("the backward seek succeeds");
    let seen = collect_pictures(&mut player, &mut now, Duration::from_millis(300));
    assert!(
        seen.len() >= 3,
        "video must resume right after a backward seek, saw {seen:?}"
    );
    assert!(
        seen.iter().all(|pts| *pts >= Duration::from_millis(100)),
        "no pre-seek picture is replayed, saw {seen:?}"
    );
    assert!(
        seen.windows(2).all(|pair| pair[1] > pair[0]),
        "pictures advance in presentation order, saw {seen:?}"
    );

    drop(player);
    let _ = std::fs::remove_file(clip);
}

#[test]
fn a_paused_seek_between_pictures_shows_the_covering_preview() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: set DRAWEN_FFMPEG or install ffmpeg to run this test");
        return;
    };
    let clip =
        std::env::temp_dir().join(format!("paleo-player-pauseek-{}.mp4", std::process::id()));
    generate(&ffmpeg, &clip);

    let mut player = open(&clip);
    let mut now = Duration::ZERO;
    player.play().expect("playback starts");
    while player.position() < Duration::from_millis(600) {
        now = now.saturating_add(STEP);
        player.update(now).expect("update succeeds");
        assert!(now < Duration::from_secs(5), "playback must advance");
    }
    player.pause();

    // 100 ms lies between the 80 ms and 120 ms pictures: the covering picture
    // must replace the old placeholder as the scrubber preview.
    player
        .seek(Duration::from_millis(100))
        .expect("the paused seek succeeds");
    let update = player.update(now).expect("update succeeds");
    assert!(update.frame_changed(), "the seek preview is reported");
    assert_eq!(
        player.frame().expect("a preview picture is visible").pts(),
        Duration::from_millis(80),
        "the picture covering the target is shown"
    );

    // A target in the last GOP still shows its covering picture.
    player
        .seek(Duration::from_millis(850))
        .expect("the end-of-stream seek succeeds");
    let update = player.update(now).expect("update succeeds");
    assert!(
        update.frame_changed(),
        "the end-of-stream preview is reported"
    );
    assert_eq!(
        player.frame().expect("a preview picture is visible").pts(),
        Duration::from_millis(840),
        "the covering picture is shown in the last GOP"
    );

    drop(player);
    let _ = std::fs::remove_file(clip);
}
