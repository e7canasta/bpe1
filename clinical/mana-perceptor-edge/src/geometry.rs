//! mana-perceptor-edge/src/geometry.rs — Edge detection math (pixel-space).
//!
//! Pure functions: edge position classification and ROI proximity checks
//! against the bed ROI defined in perceptor TOML.

use crate::config::BedRoiConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EdgePosition {
    Left,
    Right,
    Top,
    Bottom,
    #[default]
    None,
}

impl EdgePosition {
    pub fn label(self) -> &'static str {
        match self {
            EdgePosition::Left => "left",
            EdgePosition::Right => "right",
            EdgePosition::Top => "top",
            EdgePosition::Bottom => "bottom",
            EdgePosition::None => "none",
        }
    }
}

/// Check whether a person bbox is near any edge of the bed ROI.
pub fn detect_edge_proximity(
    person_x: u32,
    person_y: u32,
    person_w: u32,
    person_h: u32,
    roi: BedRoiConfig,
    margin: u32,
) -> EdgePosition {
    let px1 = person_x;
    let py1 = person_y;
    let px2 = person_x.saturating_add(person_w);
    let py2 = person_y.saturating_add(person_h);

    let rx1 = roi.x;
    let ry1 = roi.y;
    let rx2 = roi.x.saturating_add(roi.w);
    let ry2 = roi.y.saturating_add(roi.h);

    if px2 < rx1 || px1 > rx2 || py2 < ry1 || py1 > ry2 {
        return EdgePosition::None;
    }

    if px1.saturating_sub(rx1) <= margin {
        return EdgePosition::Left;
    }
    if rx2.saturating_sub(px2) <= margin {
        return EdgePosition::Right;
    }
    if py1.saturating_sub(ry1) <= margin {
        return EdgePosition::Top;
    }
    if ry2.saturating_sub(py2) <= margin {
        return EdgePosition::Bottom;
    }

    EdgePosition::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_detect_left() {
        let roi = BedRoiConfig {
            x: 200,
            y: 200,
            w: 600,
            h: 400,
        };
        let e = detect_edge_proximity(150, 300, 80, 150, roi, 80);
        assert_eq!(e, EdgePosition::Left);
    }

    #[test]
    fn edge_detect_right() {
        let roi = BedRoiConfig {
            x: 200,
            y: 200,
            w: 600,
            h: 400,
        };
        let e = detect_edge_proximity(720, 300, 80, 150, roi, 80);
        assert_eq!(e, EdgePosition::Right);
    }

    #[test]
    fn edge_detect_none_when_center() {
        let roi = BedRoiConfig {
            x: 200,
            y: 200,
            w: 600,
            h: 400,
        };
        let e = detect_edge_proximity(400, 300, 100, 150, roi, 80);
        assert_eq!(e, EdgePosition::None);
    }

    #[test]
    fn edge_detect_none_outside_roi() {
        let roi = BedRoiConfig {
            x: 200,
            y: 200,
            w: 600,
            h: 400,
        };
        let e = detect_edge_proximity(0, 0, 50, 50, roi, 80);
        assert_eq!(e, EdgePosition::None);
    }
}
