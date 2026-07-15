//! mana-ingest/src/rtsp/decode/mod.rs — Video decode + scale pipeline
//! =======================================================================
//! The variation point between backends is "access unit → CPU-side AVFrame":
//!   - Software: send_packet → receive_frame (already CPU).
//!   - VA-API:   send_packet → receive_frame (GPU) → hwframe transfer → CPU.
//!
//! Both implement [`VideoDecoder`] and yield decoded frames through a callback.
//! The shared scale-and-publish step lives in [`Scaler`]; [`DecodePipeline`]
//! wires a decoder to a scaler so the session layer only calls `feed`.
//!
//! # Codec scope
//!
//! H.264 is implemented. H.265/HEVC is accepted in config (`VideoCodec::H265`)
//! but `build()` returns a clear fatal error until an HEVC backend is added —
//! implementors add a branch here and a software/vaapi decoder module.
mod software;
#[cfg(feature = "vaapi")]
mod vaapi;

use anyhow::Context;
use ffmpeg_next::util::frame::Video;
use mana_types::frame::RawFrameV1;

use crate::config::{Decode, VideoCodec};

use super::slot::FrameSink;

/// Decodes elementary-stream access units into CPU-side frames.
///
/// Named `VideoDecoder` (not H264-specific) so H.265 backends can plug in
/// without renaming the trait again.
pub trait VideoDecoder: Send {
    /// Decode one access unit, invoking `on_frame` for each decoded CPU frame
    /// produced (0..N frames per call).
    fn decode(
        &mut self,
        data: &[u8],
        on_frame: &mut dyn FnMut(&Video) -> anyhow::Result<()>,
    ) -> anyhow::Result<()>;
}

/// Construct the decode backend selected by config.
fn build(decode: Decode, codec: VideoCodec) -> anyhow::Result<Box<dyn VideoDecoder>> {
    match codec {
        VideoCodec::H264 => match decode {
            Decode::Software => Ok(Box::new(software::SoftwareDecoder::new(
                ffmpeg_next::codec::Id::H264,
            )?)),
            #[cfg(feature = "vaapi")]
            Decode::Vaapi => Ok(Box::new(vaapi::VaapiDecoder::new(
                ffmpeg_next::codec::Id::H264,
            )?)),
        },
        VideoCodec::H265 => anyhow::bail!(
            "H.265/HEVC decode is not yet implemented (codec=h265). \
             Extension point: implement VideoDecoder for HEVC in rtsp/decode/ \
             and wire it in build(). See STAFF.md."
        ),
    }
}

/// Lazily-initialised software scaler that converts decoded frames to the
/// target resolution + pixel format, then publishes them through a sink.
struct Scaler {
    inner: Option<ffmpeg_next::software::scaling::Context>,
    ff_pixel: ffmpeg_next::format::Pixel,
    target_width: u32,
    target_height: u32,
}

impl Scaler {
    fn new(ff_pixel: ffmpeg_next::format::Pixel, target_width: u32, target_height: u32) -> Self {
        Self {
            inner: None,
            ff_pixel,
            target_width,
            target_height,
        }
    }

    fn scale_and_publish(
        &mut self,
        decoded: &Video,
        frame_count: u64,
        sink: &dyn FrameSink,
    ) -> anyhow::Result<()> {
        let s = match self.inner {
            Some(ref mut s) => s,
            None => {
                self.inner = Some(
                    ffmpeg_next::software::scaling::Context::get(
                        decoded.format(),
                        decoded.width(),
                        decoded.height(),
                        self.ff_pixel,
                        self.target_width,
                        self.target_height,
                        ffmpeg_next::software::scaling::Flags::BILINEAR,
                    )
                    .context("create scaler")?,
                );
                self.inner
                    .as_mut()
                    .expect("scaler lazily initialised on first frame")
            }
        };

        let mut scaled = Video::empty();
        s.run(decoded, &mut scaled).context("scale")?;

        let mut pixels = sink.acquire_buf();
        mana_video::format::pack_frame_into(&mut pixels, &scaled, sink.pixel_format());
        let now_ns = mana_types::now_ns();

        let header = RawFrameV1 {
            frame_id: frame_count,
            timestamp_ns: now_ns,
            width: self.target_width,
            height: self.target_height,
            pixel_format: sink.pixel_format() as u32,
            schema_version: mana_types::frame::RAW_FRAME_CURRENT_SCHEMA_VERSION,
            // Live capture → boot-monotonic stamp for NTP-proof e2e/staleness/fusion.
            capture_mono_ns: mana_types::now_mono_boot_ns(),
            stride_bytes: 0,
            _pad: [0u8; 4],
            source_id: 0, // decoder — ingest stamps downstream
        };

        sink.publish(header, pixels);
        Ok(())
    }
}

/// A decoder paired with a scaler — the full "packet in, frame published out"
/// pipeline used by the RTSP session loop.
pub(crate) struct DecodePipeline {
    decoder: Box<dyn VideoDecoder>,
    scaler: Scaler,
}

impl DecodePipeline {
    pub(crate) fn new(
        decode: Decode,
        codec: VideoCodec,
        ff_pixel: ffmpeg_next::format::Pixel,
        target_width: u32,
        target_height: u32,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            decoder: build(decode, codec)?,
            scaler: Scaler::new(ff_pixel, target_width, target_height),
        })
    }

    /// Decode one access unit and publish every resulting frame.
    pub(crate) fn feed(
        &mut self,
        data: &[u8],
        frame_count: u64,
        sink: &dyn FrameSink,
    ) -> anyhow::Result<()> {
        // Split-borrow the fields so the decoder's `&mut self` does not conflict
        // with the scaler borrowed by the callback.
        let Self { decoder, scaler } = self;
        decoder.decode(data, &mut |frame| {
            scaler.scale_and_publish(frame, frame_count, sink)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::frame::PixelFormat;
    use std::cell::RefCell;

    /// Records what the pipeline publishes, with no shared-memory/atomics.
    struct TestSink {
        pf: PixelFormat,
        published: RefCell<Vec<(RawFrameV1, usize)>>,
    }

    impl FrameSink for TestSink {
        fn acquire_buf(&self) -> Vec<u8> {
            Vec::new()
        }
        fn publish(&self, header: RawFrameV1, pixels: Vec<u8>) {
            self.published.borrow_mut().push((header, pixels.len()));
        }
        fn pixel_format(&self) -> PixelFormat {
            self.pf
        }
    }

    /// Synthetic decoder: emits `frames` constant RGB24 frames, no ffmpeg codec.
    struct FakeDecoder {
        frames: usize,
        w: u32,
        h: u32,
    }

    impl VideoDecoder for FakeDecoder {
        fn decode(
            &mut self,
            _data: &[u8],
            on_frame: &mut dyn FnMut(&Video) -> anyhow::Result<()>,
        ) -> anyhow::Result<()> {
            for _ in 0..self.frames {
                let mut frame = Video::new(ffmpeg_next::format::Pixel::RGB24, self.w, self.h);
                for b in frame.data_mut(0).iter_mut() {
                    *b = 7;
                }
                on_frame(&frame)?;
            }
            Ok(())
        }
    }

    #[test]
    fn pipeline_publishes_one_packed_frame_per_decoded() {
        ffmpeg_next::init().expect("ffmpeg init");
        let (w, h) = (64u32, 48u32);
        let sink = TestSink {
            pf: PixelFormat::Rgb8,
            published: RefCell::new(Vec::new()),
        };
        let mut pipeline = DecodePipeline {
            decoder: Box::new(FakeDecoder { frames: 3, w, h }),
            scaler: Scaler::new(ffmpeg_next::format::Pixel::RGB24, w, h),
        };

        pipeline.feed(&[], 42, &sink).expect("feed");

        let published = sink.published.borrow();
        assert_eq!(published.len(), 3, "one publish per decoded frame");
        for (hdr, len) in published.iter() {
            assert_eq!(hdr.frame_id, 42);
            assert_eq!(hdr.width, w);
            assert_eq!(hdr.height, h);
            assert_eq!(hdr.pixel_format, PixelFormat::Rgb8 as u32);
            assert_eq!(*len, (w * h * 3) as usize, "tightly packed RGB24");
        }
    }

    #[test]
    fn build_rejects_h265_until_implemented() {
        let err = match build(Decode::Software, VideoCodec::H265) {
            Ok(_) => panic!("expected H.265 build to fail"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("H.265"), "{err}");
    }
}
