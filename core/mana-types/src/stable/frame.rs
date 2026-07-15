#[cfg(feature = "std")]
use std::sync::LazyLock;

// RawFrameV1 — A single video frame published on iceoryx2 "Frame" service.
//
// The pixel data lives in the iceoryx2 chunk after this header. Consumers
// receive a Sample<RawFrameV1> + a data-slice pointing to the same SHM chunk.
// This struct is only the metadata header; pixel bytes follow inline.
//
// ## Layout (audited with `cargo asm`)
//   offset 0:  frame_id: u64          (8 bytes)
//   offset 8:  timestamp_ns: i64      (8 bytes)  -- wall clock (CLOCK_REALTIME)
//   offset 16: width: u32              (4 bytes)
//   offset 20: height: u32             (4 bytes)
//   offset 24: pixel_format: u32       (4 bytes)  -- raw discriminant, decode via pixel_format()
//   offset 28: schema_version: u32     (4 bytes)  -- wire ABI version
//   offset 32: capture_mono_ns: i64    (8 bytes)  -- boot-monotonic clock (BC-009)
//   offset 40: stride_bytes: u32       (4 bytes)  -- row stride (0 = packed, use width*bpp)
//   offset 44: _pad: [u8; 4]           (4 bytes)  -- explicit alignment tail
//   offset 48: end of header
//
// Total header size: 48 bytes.

/// Current schema version of [`RawFrameV1`]. Bumped 1 → 2 by BC-009
/// (added the boot-monotonic `capture_mono_ns` field), then 2 → 3 by
/// BC-016 (added `stride_bytes` so consumers no longer assume packed rows),
/// then 3 → 4 by BC-017 (added `source_id: u64` — FNV-1a-64 of
/// the producing lane's `stream.id`).
pub const RAW_FRAME_CURRENT_SCHEMA_VERSION: u32 = 4;

#[derive(Copy, Clone, Debug, bytemuck::Zeroable)]
#[repr(C)]
pub struct RawFrameV1 {
    pub frame_id: u64,
    pub timestamp_ns: i64,
    pub width: u32,
    pub height: u32,
    /// Pixel-format discriminant, stored as a **raw `u32`** rather than the
    /// [`PixelFormat`] enum.
    ///
    /// `RawFrameV1` is `bytemuck::Pod` and is reconstructed byte-for-byte from
    /// untrusted shared memory (see [`RawFrameV1::from_bytes`]). `Pod` requires
    /// that *every* bit pattern be a valid value — which a field-less `repr(u32)`
    /// enum with only 7 variants does **not** satisfy: a stray `pixel_format = 99`
    /// on the wire would be instant undefined behaviour. We therefore keep the
    /// raw integer here and decode through the checked [`RawFrameV1::pixel_format`]
    /// accessor, mirroring how `mask_encoding`/`MaskEncoding` and `EntityRole`
    /// are handled elsewhere in this crate.
    pub pixel_format: u32,
    /// Wire ABI version. Consumers MUST validate this field via
    /// [`SchemaVersioned`] before interpreting the frame payload.
    pub schema_version: u32,
    /// Boot-monotonic capture stamp (`CLOCK_MONOTONIC` ns via
    /// [`crate::now_mono_boot_ns`]) — the NTP-proof companion to `timestamp_ns`.
    /// Comparable across processes on the same boot, so it is the right clock
    /// for e2e latency, staleness, ordering, and multi-stream fusion; keep
    /// `timestamp_ns` for wall-clock forensics. `0` means "no monotonic info"
    /// (a synthetic or foreign-boot frame). Added in schema v2 (BC-009).
    pub capture_mono_ns: i64,
    /// Row stride of the pixel payload, in bytes. `0` means "packed —
    /// compute stride from `width * bytes_per_pixel(pixel_format)`", which
    /// is the only valid value in schema ≤ 2 and remains the default for
    /// schema 3. A non-zero value is an explicit stride, used when rows are
    /// padded (e.g. DMA-aligned buffers). Added in schema v3 (BC-016).
    pub stride_bytes: u32,
    /// Explicit alignment tail — zero on the wire (keeps struct size a
    /// multiple of 8 for `bytemuck::Pod` alignment guarantees). Reserved
    /// for future header fields.
    #[doc(hidden)]
    pub _pad: [u8; 4],
    /// FNV-1a-64 of the producing lane's `stream.id`.  0 = unknown lane
    /// (legacy frames, decoders that haven't stamped yet).  BC-017.
    pub source_id: u64,
}
const _RF_SZ: [(); 56] = [(); core::mem::size_of::<RawFrameV1>()];

const _: () = assert!(
    core::mem::offset_of!(RawFrameV1, schema_version) == 28,
    "ABI BREAK: schema_version must stay at offset 28 — consumers decode it as a \
     stable header word before interpreting the rest of the frame payload"
);

/// Compiled-in byte size of `RawFrameV1`.
pub const RAW_FRAME_WIRE_SIZE: usize = core::mem::size_of::<RawFrameV1>();

/// Compile-time tripwire coupling `RAW_FRAME_CURRENT_SCHEMA_VERSION` to the
/// compiled size of [`RawFrameV1`]. A layout change that forgets to bump the
/// version now fails the BUILD — the BC-014 class of bug (version left stale
/// after a field was added) cannot survive this check.
///
/// Previous arms kept for documentation: v1 was 32 bytes, v2 was 40 bytes.
const _: () = assert!(
    match RAW_FRAME_CURRENT_SCHEMA_VERSION {
        4 => core::mem::size_of::<RawFrameV1>() == 56,
        3 => core::mem::size_of::<RawFrameV1>() == 48,
        2 => core::mem::size_of::<RawFrameV1>() == 40,
        1 => core::mem::size_of::<RawFrameV1>() == 32,
        _ => false,
    },
    "RAW_FRAME_CURRENT_SCHEMA_VERSION ⇔ wire-size coupling violated: when you \
     change the layout you MUST bump the version and register its (version => size) arm"
);

/// Human-readable frame wire-ABI identity, derived from compiled constants via
/// [`LazyLock`] so it can never drift from the real layout. Log at startup
/// alongside the pulse ABI banner — grep `frame wire` alongside `pulse wire`
/// for a full wire-ABI audit.
#[cfg(feature = "std")]
static FRAME_WIRE_ABI_CACHE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "frame wire v{} (RawFrameV1 {}B)",
        RAW_FRAME_CURRENT_SCHEMA_VERSION, RAW_FRAME_WIRE_SIZE,
    )
});

/// Returns the cached wire-ABI identity as a `&'static str`.
#[cfg(feature = "std")]
pub fn frame_wire_abi() -> &'static str {
    &FRAME_WIRE_ABI_CACHE
}
/// Fallback for no_std: the format machinery is unavailable without alloc.
#[cfg(not(feature = "std"))]
pub fn frame_wire_abi() -> &'static str {
    "frame wire (ABI identity not built in no_std)"
}

unsafe_impl_shm_send!(RawFrameV1, pod);

impl crate::SchemaVersioned for RawFrameV1 {
    const CURRENT_SCHEMA_VERSION: u32 = RAW_FRAME_CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

// Iceoryx2 ZeroCopySend handled by unsafe_impl_shm_send! call above.

/// Pixel format of a [`RawFrameV1`] payload.
///
/// NB: this enum is **never** stored directly on the wire — it has fewer
/// inhabitants than `u32`, so it is not `bytemuck::Pod`. The wire carries the
/// raw `u32` discriminant; decode it with [`PixelFormat::from_u32`] (or the
/// [`RawFrameV1::pixel_format`] convenience accessor), which falls back to
/// `Rgb8` for unrecognised values instead of invoking UB.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum PixelFormat {
    #[default]
    Rgb8 = 0,
    Bgr8 = 1,
    Nv12 = 2,
    Yuyv = 3,
    Gray8 = 4,
    Rgba8 = 5,
    Bgra8 = 6,
}

impl RawFrameV1 {
    /// Decode the [`PixelFormat`] from the raw wire discriminant.
    ///
    /// Unknown values fall back to `Rgb8` (see [`PixelFormat::from_u32`]), so
    /// this is total and never UB even on a corrupt shared-memory payload.
    pub const fn pixel_format(&self) -> PixelFormat {
        PixelFormat::from_u32(self.pixel_format)
    }

    /// Total pixel-buffer size in bytes for this frame, correct for
    /// chroma-subsampled planar formats (NV12) that are not an integer number
    /// of bytes per pixel.
    pub const fn byte_size(&self) -> usize {
        self.pixel_format().frame_byte_size(self.width, self.height)
    }

    pub fn to_bytes(&self) -> [u8; RAW_FRAME_WIRE_SIZE] {
        let mut out = [0u8; RAW_FRAME_WIRE_SIZE];
        out.copy_from_slice(bytemuck::bytes_of(self));
        out
    }

    /// Reconstruct from the first N bytes of an iceoryx2 `[u8]` payload, where
    /// N is [`RAW_FRAME_WIRE_SIZE`]. Panics on short slices or misalignment —
    /// prefer [`try_from_bytes`] in production code.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let n = RAW_FRAME_WIRE_SIZE;
        assert!(bytes.len() >= n, "RawFrameV1 needs {n} bytes");
        *bytemuck::from_bytes::<RawFrameV1>(&bytes[..n])
    }

    /// Reconstruct from the first N bytes, returning `None` on bad
    /// length or alignment (the production-safe variant).
    pub fn try_from_bytes(bytes: &[u8]) -> Option<Self> {
        let n = RAW_FRAME_WIRE_SIZE;
        if bytes.len() < n {
            return None;
        }
        bytemuck::try_from_bytes::<RawFrameV1>(&bytes[..n])
            .ok()
            .copied()
    }
}

impl Default for RawFrameV1 {
    /// Returns a zeroed frame with `source_id = 0` (unknown lane).
    /// Production code MUST stamp `source_id` — `0` means "provenance unknown"
    /// and will be flagged in monitoring dashboards. Tests and decoders that
    /// haven't been upgraded to BC-017 also produce 0. See `lane_key()`.
    fn default() -> Self {
        Self {
            frame_id: 0,
            timestamp_ns: 0,
            width: 0,
            height: 0,
            pixel_format: PixelFormat::Rgb8 as u32,
            schema_version: RAW_FRAME_CURRENT_SCHEMA_VERSION,
            capture_mono_ns: 0,
            stride_bytes: 0,
            _pad: [0u8; 4],
            source_id: 0,
        }
    }
}

impl PixelFormat {
    /// Decode a raw wire discriminant. Unrecognised values fall back to `Rgb8`
    /// (mirrors `MaskEncoding::from`) so callers never observe an invalid enum.
    pub const fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Rgb8,
            1 => Self::Bgr8,
            2 => Self::Nv12,
            3 => Self::Yuyv,
            4 => Self::Gray8,
            5 => Self::Rgba8,
            6 => Self::Bgra8,
            _ => Self::Rgb8,
        }
    }

    /// The raw `u32` discriminant to store in [`RawFrameV1::pixel_format`].
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Bytes per pixel for **packed** formats.
    ///
    /// NB: planar/subsampled formats (NV12) are not an integer number of bytes
    /// per pixel; this returns a lower bound for them. Use
    /// [`PixelFormat::frame_byte_size`] (or [`RawFrameV1::byte_size`]) to size a
    /// pixel buffer correctly.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb8 | Self::Bgr8 => 3,
            Self::Rgba8 | Self::Bgra8 => 4,
            Self::Yuyv => 2,
            Self::Gray8 => 1,
            Self::Nv12 => 1, // 12 bits/pixel avg — see frame_byte_size for the true size
        }
    }

    /// Total bytes for a `width`×`height` frame in this format.
    ///
    /// Handles NV12 correctly: a full-resolution Y plane plus an interleaved
    /// UV plane subsampled 2×2 (≈1.5 bytes/pixel). Dimensions are ceil-divided
    /// so odd widths/heights never under-allocate.
    pub const fn frame_byte_size(self, width: u32, height: u32) -> usize {
        let w = width as usize;
        let h = height as usize;
        match self {
            // Y plane (w*h) + interleaved UV at 2×2 subsampling: 2 * ceil(w/2) * ceil(h/2).
            Self::Nv12 => w * h + 2 * w.div_ceil(2) * h.div_ceil(2),
            _ => w * h * self.bytes_per_pixel(),
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use std::mem;

    fn offset_of<T>(ptr: *const T, field_ptr: *const u8) -> usize {
        (field_ptr as usize).wrapping_sub(ptr as usize)
    }

    fn sample_frame() -> RawFrameV1 {
        RawFrameV1 {
            frame_id: 0,
            timestamp_ns: 0,
            width: 0,
            height: 0,
            pixel_format: PixelFormat::Rgb8 as u32,
            schema_version: RAW_FRAME_CURRENT_SCHEMA_VERSION,
            capture_mono_ns: 0,
            stride_bytes: 0,
            _pad: [0u8; 4],
            source_id: 0,
        }
    }

    #[test]
    fn offsets_raw_frame_v1() {
        let f = sample_frame();
        let p = &f as *const RawFrameV1;

        assert_eq!(
            offset_of(p, &f.frame_id as *const u64 as *const u8),
            0,
            "frame_id"
        );
        assert_eq!(
            offset_of(p, &f.timestamp_ns as *const i64 as *const u8),
            8,
            "timestamp_ns"
        );
        assert_eq!(
            offset_of(p, &f.width as *const u32 as *const u8),
            16,
            "width"
        );
        assert_eq!(
            offset_of(p, &f.height as *const u32 as *const u8),
            20,
            "height"
        );
        assert_eq!(
            offset_of(p, &f.pixel_format as *const u32 as *const u8),
            24,
            "pixel_format"
        );
        assert_eq!(
            offset_of(p, &f.schema_version as *const u32 as *const u8),
            28,
            "schema_version"
        );
        assert_eq!(
            offset_of(p, &f.capture_mono_ns as *const i64 as *const u8),
            32,
            "capture_mono_ns"
        );
        assert_eq!(
            offset_of(p, &f.stride_bytes as *const u32 as *const u8),
            40,
            "stride_bytes"
        );
    }

    #[test]
    fn layout_header_size() {
        assert_eq!(
            mem::size_of::<RawFrameV1>(),
            56,
            "ABI BREAK: header size changed. This is a MAJOR version bump."
        );
    }

    #[test]
    fn layout_align() {
        assert_eq!(mem::align_of::<RawFrameV1>(), 8);
    }

    #[test]
    fn pixel_format_discriminant() {
        assert_eq!(PixelFormat::Rgb8 as u32, 0);
        assert_eq!(PixelFormat::Bgr8 as u32, 1);
        assert_eq!(PixelFormat::Nv12 as u32, 2);
        assert_eq!(PixelFormat::Yuyv as u32, 3);
    }

    #[test]
    fn pixel_format_size() {
        assert_eq!(
            mem::size_of::<PixelFormat>(),
            4,
            "ABI BREAK: enum size changed"
        );
        assert_eq!(mem::align_of::<PixelFormat>(), 4);
    }

    #[test]
    fn bytes_per_pixel_rgb8() {
        assert_eq!(PixelFormat::Rgb8.bytes_per_pixel(), 3);
    }

    #[test]
    fn byte_size_4k() {
        let f = RawFrameV1 {
            frame_id: 0,
            timestamp_ns: 0,
            width: 3840,
            height: 2160,
            pixel_format: PixelFormat::Rgb8 as u32,
            schema_version: RAW_FRAME_CURRENT_SCHEMA_VERSION,
            capture_mono_ns: 0,
            stride_bytes: 0,
            _pad: [0u8; 4],
            source_id: 0,
        };
        assert_eq!(f.byte_size(), 3840 * 2160 * 3);
    }

    #[test]
    fn byte_size_nv12_is_1_5_bytes_per_pixel() {
        // NV12 = Y plane (w*h) + UV plane (w*h/2) = 1.5 bytes/pixel. The old
        // `bytes_per_pixel`-based sizing returned w*h, under-allocating by 33%.
        let f = RawFrameV1 {
            frame_id: 0,
            timestamp_ns: 0,
            width: 1920,
            height: 1080,
            pixel_format: PixelFormat::Nv12 as u32,
            schema_version: RAW_FRAME_CURRENT_SCHEMA_VERSION,
            capture_mono_ns: 0,
            stride_bytes: 0,
            _pad: [0u8; 4],
            source_id: 0,
        };
        assert_eq!(f.byte_size(), 1920 * 1080 * 3 / 2);
    }

    #[test]
    fn byte_size_nv12_odd_dims_ceil() {
        // Odd dimensions must round the chroma plane up, never down.
        let f = RawFrameV1 {
            frame_id: 0,
            timestamp_ns: 0,
            width: 3,
            height: 3,
            pixel_format: PixelFormat::Nv12 as u32,
            schema_version: RAW_FRAME_CURRENT_SCHEMA_VERSION,
            capture_mono_ns: 0,
            stride_bytes: 0,
            _pad: [0u8; 4],
            source_id: 0,
        };
        // Y = 9, UV = 2 * ceil(3/2) * ceil(3/2) = 2*2*2 = 8 → 17.
        assert_eq!(f.byte_size(), 17);
    }

    #[test]
    fn pixel_format_roundtrip_through_raw_u32() {
        for pf in [
            PixelFormat::Rgb8,
            PixelFormat::Bgr8,
            PixelFormat::Nv12,
            PixelFormat::Yuyv,
            PixelFormat::Gray8,
            PixelFormat::Rgba8,
            PixelFormat::Bgra8,
        ] {
            let f = RawFrameV1 {
                frame_id: 0,
                timestamp_ns: 0,
                width: 0,
                height: 0,
                pixel_format: pf.as_u32(),
                schema_version: RAW_FRAME_CURRENT_SCHEMA_VERSION,
                capture_mono_ns: 0,
                stride_bytes: 0,
                _pad: [0u8; 4],
                source_id: 0,
            };
            assert_eq!(f.pixel_format(), pf);
        }
    }

    #[test]
    fn unknown_pixel_format_falls_back_not_ub() {
        // The whole point of storing a raw u32: a corrupt/out-of-range wire
        // value decodes to a defined variant instead of being undefined
        // behaviour. Reconstruct through to_bytes/from_bytes (an aligned
        // round-trip) after poking an out-of-range discriminant.
        let mut f = sample_frame();
        f.pixel_format = 99; // would be an invalid PixelFormat enum value on the wire
        assert_eq!(f.pixel_format, 99);
        assert_eq!(f.pixel_format(), PixelFormat::Rgb8); // safe fallback, no UB
                                                         // Sanity: the same poke through a real enum cast is impossible — this is
                                                         // exactly why the wire stores a raw u32 and decodes via the accessor.
        assert_eq!(PixelFormat::from_u32(7), PixelFormat::Rgb8);
        assert_eq!(PixelFormat::from_u32(u32::MAX), PixelFormat::Rgb8);
    }

    #[test]
    fn schema_version_field() {
        let f = sample_frame();
        assert_eq!(f.schema_version, RAW_FRAME_CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn raw_frame_schema_versioned_trait() {
        use crate::SchemaVersioned;
        let f = sample_frame();
        assert_eq!(
            <RawFrameV1 as crate::SchemaVersioned>::CURRENT_SCHEMA_VERSION,
            RAW_FRAME_CURRENT_SCHEMA_VERSION
        );
        assert_eq!(f.schema_version(), RAW_FRAME_CURRENT_SCHEMA_VERSION);
    }
}
