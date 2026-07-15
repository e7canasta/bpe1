/// Which edge of the bed ROI the head is near.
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

/// Check whether a head point (in normalised [0,1] coords) is near any edge
/// of the bed ROI.
///
/// All coordinates are in normalised [0,1] space — the same space the body
/// estimator outputs. No pixel conversion needed.
pub fn detect_head_edge(
    head_x: f32,
    head_y: f32,
    roi: [f32; 4], // [x, y, w, h] in normalised coords
    margin: f32,
) -> EdgePosition {
    let rx1 = roi[0];
    let ry1 = roi[1];
    let rx2 = roi[0] + roi[2];
    let ry2 = roi[1] + roi[3];

    if head_x < rx1 || head_x > rx2 || head_y < ry1 || head_y > ry2 {
        return EdgePosition::None;
    }

    if head_x - rx1 <= margin {
        return EdgePosition::Left;
    }
    if rx2 - head_x <= margin {
        return EdgePosition::Right;
    }
    if head_y - ry1 <= margin {
        return EdgePosition::Top;
    }
    if ry2 - head_y <= margin {
        return EdgePosition::Bottom;
    }

    EdgePosition::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_near_left_edge() {
        let roi = [0.2, 0.1, 0.6, 0.7];
        let e = detect_head_edge(0.22, 0.4, roi, 0.05);
        assert_eq!(e, EdgePosition::Left);
    }

    #[test]
    fn head_near_right_edge() {
        let roi = [0.2, 0.1, 0.6, 0.7];
        let e = detect_head_edge(0.78, 0.4, roi, 0.05);
        assert_eq!(e, EdgePosition::Right);
    }

    #[test]
    fn head_near_top_edge() {
        let roi = [0.2, 0.1, 0.6, 0.7];
        let e = detect_head_edge(0.5, 0.12, roi, 0.05);
        assert_eq!(e, EdgePosition::Top);
    }

    #[test]
    fn head_center_is_none() {
        let roi = [0.2, 0.1, 0.6, 0.7];
        let e = detect_head_edge(0.5, 0.4, roi, 0.05);
        assert_eq!(e, EdgePosition::None);
    }

    #[test]
    fn head_outside_roi_is_none() {
        let roi = [0.2, 0.1, 0.6, 0.7];
        let e = detect_head_edge(0.05, 0.05, roi, 0.05);
        assert_eq!(e, EdgePosition::None);
    }
}
