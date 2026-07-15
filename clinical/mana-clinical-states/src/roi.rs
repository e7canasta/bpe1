//! Local ROI types — extracted from mana-brain-core config for use by
//! the pure FSM state machines. No zenoh/chrono/std::time deps.
//!
//! In mana-412 the clinical node converts `SceneFrame` into these types
//! directly; the brain-core service layer is not involved.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RoiDef {
    pub id: String,
    pub camera: String,
    #[serde(default)]
    pub kind: RoiKind,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polygon: Option<Vec<[u32; 2]>>,
}

impl RoiDef {
    #[must_use]
    pub fn as_bbox(&self) -> mana_fsm::types::BBox {
        mana_fsm::types::BBox {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
            conf: 0.0,
        }
    }

    #[must_use]
    pub fn polygon_or_aabb(&self) -> Vec<[u32; 2]> {
        if let Some(p) = &self.polygon {
            p.clone()
        } else {
            let x2 = self.x + self.w;
            let y2 = self.y + self.h;
            vec![[self.x, self.y], [x2, self.y], [x2, y2], [self.x, y2]]
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum RoiKind {
    Bed,
    Entry,
    Bathroom,
    Chair,
    Walkway,
    Rail,
    #[default]
    Custom,
}
