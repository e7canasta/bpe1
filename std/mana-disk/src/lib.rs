//! # mana-disk — Disk space monitoring and retention policy
//!
//! Filesystem primitives for deployment monitoring: headroom checks,
//! oldest-first pruning, and retention configuration.
//!
//! ## Unsafe code policy
//!
//! The `check_headroom` function uses `libc::statvfs` — a single,
//! well-defined POSIX FFI call.  The unsafe blocks are minimal and
//! carry `// SAFETY:` comments.
//!
//! ## Key types
//!
//! | Type | Role |
//! |------|------|
//! | [`RetentionConfig`] | Per-class storage limits |
//! | [`DiskPolicy`] | Full policy with sacrifice order |
//! | [`HeadroomStatus`] | Snapshot of free/used/total for a path |

mod disk;
pub use disk::*;
