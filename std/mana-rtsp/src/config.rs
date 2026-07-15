//! mana-rtsp/src/config.rs — RTSP codec, decode, and transport enums
//! ====================================================================
//! Canonical definitions shared across session, supervisor, and consumer
//! crates. Import from `mana_rtsp::config` or use the crate-level re-exports.

use serde::Deserialize;
/// RTSP transport protocol.
#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    #[default]
    Tcp,
    Udp,
}

/// Decode backend. Software is always available; Vaapi requires the
/// `vaapi` compile-time feature and libva + intel-media-driver at runtime.
#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Decode {
    #[default]
    Software,
    #[cfg(feature = "vaapi")]
    Vaapi,
}

/// Elementary stream codec expected from an RTSP source.
///
/// H.264 is fully implemented. H.265 is accepted in config for forward
/// compatibility — selecting it fails at session establish until a
/// `VideoDecoder` HEVC backend lands (see `STAFF.md`).
#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    #[default]
    H264,
    H265,
}

impl VideoCodec {
    pub fn sdp_encoding_name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::H265 => "H.265/HEVC",
        }
    }
}

/// Builder-style config for RtspSource.
#[derive(Debug, Clone)]
pub struct RtspSourceConfig {
    pub uri: String,
    pub width: u32,
    pub height: u32,
    pub pixel_format: String,
    pub transport: Transport,
    pub decode: Decode,
    pub codec: VideoCodec,
    pub iframes_only: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    pub error_window_size: usize,
    pub error_window_threshold: u32,
    pub notify_timeout_secs: u64,
    pub reconnect_backoff_max_secs: u64,
}
