//! BedState HSM tests — split by clinical scenario.
//!
//! | File | Clinical domain |
//! |------|-----------------|
//! | `occupancy.rs` | empty↔occupied transitions, bed exit alert |
//! | `posture.rs` | lying/sitting/standing substate transitions |
//! | `edge.rs` | edge detection, sustained alert, getting-up progression |

mod edge;
mod occupancy;
mod posture;
