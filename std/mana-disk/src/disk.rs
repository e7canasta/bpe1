//! Disk space monitoring and retention policy
//! =================================================================
//!
//! SAFETY: This module uses libc::statvfs, a single well-defined POSIX
//! FFI call, to query filesystem statistics. The unsafe blocks are minimal
//! and documented with SAFETY comments.
#![allow(unsafe_code)]
// Retention enforcement (resolve_max_bytes, prune_oldest) is called from
// individual producer crates in T2 (disk discipline). Currently wiring the
// supervisor-side monitoring.
//
// The supervisor monitors disk headroom on every health tick. When the
// filesystem hosting /var/lib/mana drops below a configurable threshold,
// it emits a DEGRADED signal. This is the operator-facing side of the
// disk-full policy.
//
// The retention enforcement (poda) is split into two parts:
// 1. Policy declaration — this module defines RetentionConfig
// 2. Mechanism — each artifact producer (bag, recorder, bed-monitor)
//    checks headroom before writing and self-podas. That code lives in
//    each producer crate; this module is the shared contract.
//
// Disk-full policy (written, tested):
//   Monitoring survives. Evidence is sacrificed first.
//   Sacrifice order: bags → old clips → old events.
//   Each sacrifice emits DEGRADED with a reason code.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

// ── Retention config ────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetentionConfig {
    /// Max total size in bytes for this artifact class.
    pub max_bytes: u64,
    /// Retention cap in GB (for TOML readability — converted to bytes on load).
    #[serde(default)]
    pub max_gb: Option<f64>,
    /// Primary path for this class.
    pub path: String,
}

impl RetentionConfig {
    pub fn resolve_max_bytes(&self) -> u64 {
        if let Some(gb) = self.max_gb {
            if self.max_bytes == 0 {
                (gb * 1_073_741_824.0) as u64
            } else {
                self.max_bytes
            }
        } else {
            self.max_bytes
        }
    }
}

/// Full disk policy — ordered by sacrifice priority (first = sacrificed first).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskPolicy {
    /// Minimum free bytes on the filesystem before the system is healthy.
    #[serde(default = "default_min_headroom_bytes")]
    pub min_headroom_bytes: u64,
    /// Minimum free GB — when set in TOML, overrides `min_headroom_bytes`.
    /// Converted to bytes on load via `resolve_min_headroom()`.
    #[serde(default)]
    pub min_headroom_gb: Option<f64>,
    /// Per-class retention limits, in sacrifice order.
    pub retention: RetentionOrder,
}

fn default_min_headroom_bytes() -> u64 {
    2 * 1_073_741_824 // 2 GB
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetentionOrder {
    pub bags: RetentionConfig,
    pub clips: RetentionConfig,
    pub events: RetentionConfig,
}

impl Default for DiskPolicy {
    fn default() -> Self {
        Self {
            min_headroom_bytes: 2 * 1_073_741_824, // 2 GB
            min_headroom_gb: None,
            retention: RetentionOrder {
                bags: RetentionConfig {
                    max_bytes: 5 * 1_073_741_824,
                    max_gb: Some(5.0),
                    path: "/var/lib/mana/bags".into(),
                },
                clips: RetentionConfig {
                    max_bytes: 2 * 1_073_741_824,
                    max_gb: Some(2.0),
                    path: "/var/lib/mana/clips".into(),
                },
                events: RetentionConfig {
                    max_bytes: 500_000_000,
                    max_gb: None,
                    path: "/var/lib/mana/events".into(),
                },
            },
        }
    }
}

impl DiskPolicy {
    /// Resolve the minimum headroom in bytes. If `min_headroom_gb` is set,
    /// it takes precedence over `min_headroom_bytes`.
    pub fn resolve_min_headroom(&self) -> u64 {
        if let Some(gb) = self.min_headroom_gb {
            (gb * 1_073_741_824.0) as u64
        } else {
            self.min_headroom_bytes
        }
    }
}

// ── Disk headroom check ─────────────────────────────────

/// Result of checking disk headroom at /var/lib/mana.
#[derive(Debug)]
pub struct HeadroomStatus {
    pub path: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub healthy: bool,
}

/// Check available space on the filesystem containing `path`.
/// Returns `None` if the path doesn't exist or statvfs fails.
#[must_use = "check_headroom returns a status snapshot — ignoring it means you skip disk monitoring"]
pub fn check_headroom(path: &str, min_free: u64) -> Option<HeadroomStatus> {
    let p = Path::new(path);
    if !p.exists() {
        return None;
    }

    // SAFETY: statvfs requires a zeroed stack-allocated struct. The
    // zeroed() call is safe — the struct is repr(C) and all bit-patterns
    // are valid for the FFI boundary. No heap allocation.
    #[allow(unsafe_code)]
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let cpath = std::ffi::CString::new(path).ok()?;
    // SAFETY: cpath is a valid null-terminated C string, stat is a stack-
    // allocated libc::statvfs. statvfs fills the struct — it has no side
    // effects on process state or memory outside the struct.
    #[allow(unsafe_code)]
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }

    let block_size = stat.f_bsize as u64;
    let free_bytes = stat.f_bavail.saturating_mul(block_size);
    let total_bytes = stat.f_blocks.saturating_mul(block_size);

    Some(HeadroomStatus {
        path: path.to_string(),
        free_bytes,
        total_bytes,
        healthy: free_bytes >= min_free,
    })
}

// ── Poda (oldest-first cleanup) ──────────────────────────

/// Simple oldest-first directory pruning. Deletes the oldest files in
/// `dir` until total size is under `max_bytes`. Only touches regular
/// files; directories are skipped. Returns the number of bytes freed.
pub fn prune_oldest(dir: &str, max_bytes: u64) -> u64 {
    let path = Path::new(dir);
    if !path.is_dir() {
        return 0;
    }

    // Collect (path, size, modified_time) for all regular files.
    let mut files: Vec<(std::path::PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut total_size: u64 = 0;

    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(meta) = p.metadata() {
                if meta.is_file() {
                    let size = meta.len();
                    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    files.push((p, size, mtime));
                    total_size += size;
                }
            }
        }
    }

    if total_size <= max_bytes {
        return 0;
    }

    // Sort by modification time — oldest first (sacrifice order).
    files.sort_by_key(|(_, _, mtime)| *mtime);

    let mut freed: u64 = 0;
    for (p, size, _) in &files {
        if total_size - freed <= max_bytes {
            break;
        }
        if fs::remove_file(p).is_ok() {
            freed += size;
        }
    }

    freed
}

// ── Supervisor integration ───────────────────────────────

/// Health-check helper: returns Ok(()) if headroom is sufficient,
/// or a DEGRADED detail string if space is low. Call from the
/// supervisor's health tick.
pub fn disk_health_detail(path: &str, min_free: u64) -> Option<String> {
    match check_headroom(path, min_free) {
        Some(status) if !status.healthy => {
            let free_gb = status.free_bytes as f64 / 1_073_741_824.0;
            let min_gb = min_free as f64 / 1_073_741_824.0;
            Some(format!(
                "disk low: {:.1} GB free, {:.1} GB required at {}",
                free_gb, min_gb, status.path
            ))
        }
        _ => None,
    }
}

// ── Tests ─────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn retention_config_resolves_gb() {
        let cfg = RetentionConfig {
            max_bytes: 0,
            max_gb: Some(2.0),
            path: "/tmp".into(),
        };
        assert_eq!(cfg.resolve_max_bytes(), 2_147_483_648);
    }

    #[test]
    fn retention_config_prefers_bytes() {
        let cfg = RetentionConfig {
            max_bytes: 1_000_000,
            max_gb: Some(2.0),
            path: "/tmp".into(),
        };
        assert_eq!(cfg.resolve_max_bytes(), 1_000_000);
    }

    #[test]
    fn disk_policy_defaults() {
        let policy = DiskPolicy::default();
        assert_eq!(policy.resolve_min_headroom(), 2_147_483_648);
        assert!(policy.retention.bags.resolve_max_bytes() > 0);
        assert!(policy.retention.clips.resolve_max_bytes() > 0);
    }

    #[test]
    fn prune_oldest_empty_dir() {
        let freed = prune_oldest("/tmp/nonexistent_mana_test_dir", 1024);
        assert_eq!(freed, 0);
    }

    #[test]
    fn prune_oldest_respects_limit() {
        let dir = std::env::temp_dir().join("mana_prune_test");
        let _ = fs::create_dir_all(&dir);

        // Create 3 files, 100 bytes each.
        for i in 0..3 {
            let path = dir.join(format!("test_{i}.dat"));
            let mut f = fs::File::create(&path).unwrap();
            f.write_all(&[i as u8; 100]).unwrap();
            // Spread mtimes so sort order is deterministic.
            std::thread::sleep(Duration::from_millis(10));
        }

        // With 200 byte limit and 300 bytes present, oldest file should be pruned.
        let freed = prune_oldest(dir.to_str().unwrap(), 200);
        assert!(freed >= 100);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_headroom_no_panic() {
        // Even on a nonexistent path, should return None not panic.
        let result = check_headroom("/nonexistent/path/for/test", 1024);
        assert!(result.is_none());
    }

    #[test]
    fn disk_health_detail_low_disk() {
        // /tmp always exists. Requiring 1 PB free is impossible — triggers low.
        let detail = disk_health_detail("/tmp", 1_000_000_000_000_000);
        assert!(detail.is_some());
        let msg = detail.unwrap();
        assert!(msg.contains("disk low"));
    }

    #[test]
    fn disk_health_detail_missing_path() {
        let detail = disk_health_detail("/nonexistent/path/for/test", 1024);
        assert!(detail.is_none());
    }
}
