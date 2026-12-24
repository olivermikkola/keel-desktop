//! Opt-in check of Pictures: installs the pinned engine into KEEL_CHECK_DATA
//! (finished downloads there are kept), draws a picture and stops another.
use anyhow::{ensure, Context, Result};
use keel_core::images::{ImageJobStatus, ImageService};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> Result<()> {
    let data = PathBuf::from(std::env::var("KEEL_CHECK_DATA").context("Set KEEL_CHECK_DATA")?);
    let workspace = data.join("workspace");
    std::fs::create_dir_all(&workspace)?;
    let tool = keel_core::picture_setup::pictures();
    let (_keep, cancel) = tokio::sync::watch::channel(false);
    let before = Instant::now();
    tool.install(&data, cancel, |_| {}).await?;
    let status = tool.status(&data);
    ensure!(status.installed, "Not installed");
    println!("installed in {:.0?}: {status:?}", before.elapsed());

    let request = |prompt: &str, size: u32| {
        serde_json::from_value(serde_json::json!({
            "backend": "keel", "prompt": prompt, "width": size, "height": size, "steps": 4
        }))
    };
    let service = ImageService::new(&data)?;
    for prompt in [
        "A red bicycle by a lake",
        "Punainen polkupyörä järven rannalla",
    ] {
        let before = Instant::now();
        let job = service
            .start(&workspace, request(prompt, 1024)?, move |job| {
                println!(
                    "  {:.0?} {:?} {:?}",
                    before.elapsed(),
                    job.status,
                    job.progress
                );
            })
            .await?;
        let done = wait(&service, &job.id).await;
        ensure!(done.status == ImageJobStatus::Succeeded, "{:?}", done.error);
        println!(
            "{prompt}: {:?} in {:.0?}",
            done.artifact_path,
            before.elapsed()
        );
    }

    let job = service
        .start(&workspace, request("A quiet forest", 1024)?, |_| {})
        .await?;
    tokio::time::sleep(Duration::from_secs(6)).await;
    let stopped = service.cancel(&job.id).await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    println!("stopped: {:?} {:?}", stopped.status, stopped.error);
    Ok(())
}

async fn wait(service: &ImageService, id: &str) -> keel_core::images::ImageJob {
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Some(job) = service.list().await.into_iter().find(|job| job.id == id) {
            if job.status != ImageJobStatus::Running {
                return job;
            }
        }
    }
}
