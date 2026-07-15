//! Staging wire types — clinical domain in active evolution (EPIC-C/D).
//!
//! These types follow the same wire discipline as `stable/` (`#[repr(C)]`,
//! size asserts, `schema_version`) but carry a **different stability promise**:
//!
//! # Stability contract (ADR-001)
//!
//! | | `stable/` | `staging/` |
//! |---|---|---|
//! | Layout change | MAJOR + RFC (no break userspace) | Allowed in MINOR, with CHANGELOG note |
//! | `schema_version` | Mandatory, bump = major event | Mandatory (the mechanism is the same) |
//! | Size asserts | Required | Required |
//! | Consumers | Anyone, including future third parties | Workspace crates only; third parties at own risk |
//!
//! # Graduation to stable
//!
//! A type graduates from `staging/` to `stable/` when:
//! (a) It survived one full EPIC without a layout change, AND
//! (b) It has at least 2 consumers outside its producer crate.
//!
//! Graduation is a PR with RFC; never automatic.
//!
//! See: ADR-001, `00-north-star.md` §5-invariants, `SPEC.md` §uapi-stability-levels.

pub mod bed_event;
pub mod body;
pub mod clinical_signal;
pub mod clinical_state;
pub mod degraded;
pub mod health_summary;
