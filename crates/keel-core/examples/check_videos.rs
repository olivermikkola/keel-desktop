//! Opt-in check of Short Videos: installs the pinned FFmpeg into
//! KEEL_CHECK_DATA and makes a video from a picture with that program.
use anyhow::{ensure, Context, Result};
use std::path::PathBuf;

#[tokio::main]
async fn main() -> Result<()> {
    let data = PathBuf::from(std::env::var("KEEL_CHECK_DATA").context("Set KEEL_CHECK_DATA")?);
    let workspace = data.join("workspace");
    std::fs::create_dir_all(&workspace)?;
    let tool = keel_core::video_setup::videos();
    let (_keep, cancel) = tokio::sync::watch::channel(false);
    tool.install(&data, cancel, |_| {}).await?;
    println!("installed: {:?}", tool.status(&data));

    // The system's own FFmpeg would come first, and that is not what is checked.
    std::env::set_var("PATH", "");
    let ffmpeg = keel_core::video_setup::ffmpeg(&data).context("Not installed")?;
    ensure!(
        ffmpeg.contains("programs-"),
        "Used another FFmpeg: {ffmpeg}"
    );
    let picture = workspace.join("picture.png");
    let made = keel_core::appimage::std_command(&ffmpeg)
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .args(["testsrc=size=640x640", "-frames:v", "1", "-y"])
        .arg(&picture)
        .status()?;
    ensure!(made.success(), "No picture");

    let request = serde_json::from_value(serde_json::json!({
        "path": "check.mp4",
        "scenes": "image: picture.png\nsay: Hello from Keel\ntext: Hello\n\nimage: picture.png\nsay: Second scene\ntext: Äiti & 100 %",
        "use_tts": false
    }))?;
    let video = keel_core::video::render_short_video(&workspace, &data, &request).await?;
    let size = std::fs::metadata(workspace.join(&video.artifact_path))?.len();
    ensure!(size > 10_000, "The video is only {size} bytes");
    println!("made {} with {ffmpeg}: {size} bytes", video.artifact_path);
    Ok(())
}
