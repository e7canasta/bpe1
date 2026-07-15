//! # mana-process — Safe process-group wrappers
//!
//! Encapsulates the platform syscalls (`prctl`, `setpgid`, `killpg`,
//! `pidfd_open`) needed for MP-0001 process-group guarantees.
//!
//! ## Unsafe code policy
//!
//! This crate carries `#![allow(unsafe_code)]` at the module level.
//! **All** unsafe blocks in the codebase are confined to the process module.
//! Every unsafe block carries a `// SAFETY:` comment asserting the
//! caller-side invariants.
//!
//! ## Key types
//!
//! | Type | Role |
//! |------|------|
//! | [`Pgid`] | Process-group id proven non-zero at the type level |
//! | [`PidFd`] | Race-free, incarnation-stable reference to a child process |
//! | [`Signal`] | Typed signal constants — consumers never need `libc` |
//!
//! ## Key functions
//!
//! | Function | Role |
//! |----------|------|
//! | [`spawn_in_process_group`] | Spawn with PDEATHSIG + private process group |
//! | [`become_subreaper`] | Inherit orphaned grandchildren |
//! | [`signal_process_group_safe`] | Signal a process group with TOCTOU analysis |
//! | [`reap_orphans`] | Reap zombies with WNOWAIT race-avoidance |

mod process;
pub use process::*;
