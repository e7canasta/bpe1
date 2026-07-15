//! Demonstrate stride stripping with a synthetic ffmpeg frame (no media files).
//!
//! ```bash
//! cargo run -p mana-video --example pack_stride
//! ```

use mana_types::frame::PixelFormat;
use mana_video::format::pack_frame_into;

fn main() {
    ffmpeg_next::init().expect("ffmpeg init");
    let (w, h) = (10u32, 4u32);
    let mut frame = ffmpeg_next::util::frame::Video::new(ffmpeg_next::format::Pixel::RGB24, w, h);
    let tight = (w * 3) as usize;
    let stride = frame.stride(0);
    println!("synthetic RGB24 {w}x{h}: stride={stride} tight_row={tight}");

    for r in 0..h as usize {
        let row = &mut frame.data_mut(0)[r * stride..r * stride + tight];
        for b in row.iter_mut() {
            *b = r as u8;
        }
    }

    let mut dst = Vec::new();
    pack_frame_into(&mut dst, &frame, PixelFormat::Rgb8);
    assert_eq!(dst.len(), tight * h as usize);
    println!(
        "packed {} bytes (no stride padding) — first row sample: {:?}",
        dst.len(),
        &dst[..6.min(dst.len())]
    );
}
