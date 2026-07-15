//! Probe an RTSP URL: DESCRIBE and print SDP video streams (no decode loop).
//!
//! ```bash
//! cargo run -p mana-rtsp --example rtsp_probe -- rtsp://localhost:8554/stream
//! ```
//! If no camera is reachable at the URL, prints a friendly message instead
//! of a stack trace — useful for quick connectivity checks.

use anyhow::Context;
use retina::client::{Session, SessionOptions};

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let uri = std::env::args()
        .nth(1)
        .context("usage: rtsp_probe <rtsp://...>")?;

    match probe(&uri).await {
        Ok(()) => Ok(()),
        Err(e) => {
            eprintln!(
                "rtsp_probe: {uri} — DESCRIBE failed\n\
                 cause: {e:#}\n\n\
                 This usually means the camera is unreachable or the URL is wrong.\n\
                 Check:\n  - Is the camera powered on and on the same network?\n  - Does rtsp://<ip>:<port>/<path> match the camera manual?\n  - Try ffplay {uri} to verify the stream is reachable."
            );
            Ok(())
        }
    }
}

async fn probe(uri: &str) -> anyhow::Result<()> {
    let url = url::Url::parse(uri).context("invalid RTSP URL")?;

    let session = Session::describe(
        url,
        SessionOptions::default().user_agent("mana-rtsp-probe".into()),
    )
    .await
    .context("DESCRIBE failed")?;

    println!("DESCRIBE ok — {} streams", session.streams().len());
    for (i, s) in session.streams().iter().enumerate() {
        println!(
            "  [{i}] media={} encoding={} fps={:?}",
            s.media(),
            s.encoding_name(),
            s.framerate()
        );
    }
    Ok(())
}
