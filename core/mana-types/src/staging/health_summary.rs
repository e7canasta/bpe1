use bytemuck::{Pod, Zeroable};

#[derive(Copy, Clone, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct HealthSummaryV1 {
    pub uptime_secs: u64,
    pub timestamp_secs: u64,
    pub min_disk_headroom_bytes: u64,
    pub schema_version: u32,
    pub restarts: u32,
    pub degradation_count: u32,
    pub blind_time_fraction: f32,
    pub mean_cadence_hz: f32,
    pub _pad: [u8; 4],
}

pub const HEALTH_SUMMARY_CURRENT_SCHEMA_VERSION: u32 = 1;
pub const HEALTH_SUMMARY_WIRE_SIZE: usize = std::mem::size_of::<HealthSummaryV1>();
