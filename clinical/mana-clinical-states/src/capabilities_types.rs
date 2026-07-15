//! Feature-flag capabilities — extracted from mana-brain-core types.
//!
//! In mana-412 these are derived from the clinical node's TOML rules
//! rather than from a brain-core service config.

use serde::Serialize;

/// Which spatial features the deployment has.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Capabilities {
    pub has_bed_roi: bool,
    pub has_entry_roi: bool,
    pub has_bathroom_roi: bool,
    pub has_rail_rois: bool,
}

impl Capabilities {
    #[must_use]
    pub fn has_stream(&self, _id: &str) -> bool {
        true
    }
}
