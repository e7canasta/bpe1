//! Demonstrate the FrameDecoder trait — the main API of mana-video.
//!
//! ```bash
//! cargo run -p mana-video --example frame_decoder
//! ```
//!
//! Implements a minimal synthetic decoder (one frame every 100 ms) and
//! shows the consumer pattern: `next_frame()`, error matching, pixel access.

use mana_types::frame::{PixelFormat, RawFrameV1, RAW_FRAME_CURRENT_SCHEMA_VERSION};
use mana_video::{DecodedFrame, FrameDecoder, FrameDecoderError};
use std::time::Duration;

/// A synthetic decoder that produces `num_frames` frames of colored noise.
struct SyntheticDecoder {
    width: u32,
    height: u32,
    fps: u32,
    frame_id: u64,
    remaining: u64,
}

impl SyntheticDecoder {
    fn new(width: u32, height: u32, fps: u32, num_frames: u64) -> Self {
        Self {
            width,
            height,
            fps,
            frame_id: 0,
            remaining: num_frames,
        }
    }
}

impl FrameDecoder for SyntheticDecoder {
    async fn next_frame(&mut self) -> Result<DecodedFrame, FrameDecoderError> {
        if self.remaining == 0 {
            return Err(FrameDecoderError::EndOfStream);
        }

        // Simulate decode latency (real decoders take ~5-30 ms)
        tokio::time::sleep(Duration::from_millis(10)).await;

        let size = (self.width * self.height * 3) as usize;
        let mut pixels = Vec::with_capacity(size);
        for i in 0..size {
            pixels.push((self.frame_id.wrapping_add(i as u64) % 256) as u8);
        }

        let header = RawFrameV1 {
            frame_id: self.frame_id,
            timestamp_ns: (self.frame_id as i64 * 1_000_000_000 / self.fps as i64),
            width: self.width,
            height: self.height,
            pixel_format: PixelFormat::Rgb8 as u32,
            schema_version: RAW_FRAME_CURRENT_SCHEMA_VERSION,
            capture_mono_ns: 0,
            stride_bytes: 0,
            _pad: [0u8; 4],
            source_id: 0,
        };

        self.frame_id += 1;
        self.remaining -= 1;
        Ok(DecodedFrame { header, pixels })
    }

    fn width(&self) -> u32 {
        self.width
    }
    fn height(&self) -> u32 {
        self.height
    }
    fn pixel_format(&self) -> PixelFormat {
        PixelFormat::Rgb8
    }
    fn fps(&self) -> u32 {
        self.fps
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    println!("FrameDecoder demo — synthetic 640×480 @ 30 fps, 3 frames\n");

    let mut decoder = SyntheticDecoder::new(640, 480, 30, 3);

    loop {
        match decoder.next_frame().await {
            Ok(frame) => {
                let DecodedFrame { header, pixels } = frame;
                println!(
                    "frame {}: {}×{}  {} bytes  ({:.1} fps nominal)",
                    header.frame_id,
                    header.width,
                    header.height,
                    pixels.len(),
                    decoder.fps() as f32,
                );
                assert_eq!(pixels.len(), 640 * 480 * 3);
                assert_eq!(header.pixel_format, PixelFormat::Rgb8 as u32);
            }
            Err(FrameDecoderError::EndOfStream) => {
                println!("EndOfStream — source exhausted, exiting cleanly");
                break;
            }
            Err(e) => {
                anyhow::bail!("unexpected decode error: {e}");
            }
        }
    }

    println!("OK — FrameDecoder trait works as expected");
    Ok(())
}
