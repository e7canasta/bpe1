//! Stable wire types — the public uapi contract of the Mana platform.
//!
//! These types form the permanent ABI. The "don't break userspace" rule
//! applies: changing layout = MAJOR version bump with RFC (invariant #3,
//! `00-north-star.md`).
//!
//! Types graduate into this module from `staging/` when they have survived
//! one full EPIC without a layout change AND have >=2 consumers outside
//! their producer crate. Graduation is a PR with RFC; never automatic.
//!
//! See: ADR-001, `00-north-star.md` §5-invariants.

pub mod alarm;
pub mod attention;
pub mod bbox;
pub mod ctl;
pub mod detection;
pub mod entity;
pub mod event;
pub mod frame;
pub mod health;
pub mod pose;
pub mod pulse;
pub mod roi;
pub mod roi_cmd;
pub mod scene_msg;
pub mod segmentation;
pub mod tracked_detection;
pub mod world_event;
