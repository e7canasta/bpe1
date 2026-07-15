//! Shared spatial math — AABB overlap, point-in-polygon (ray-casting),
//! Sutherland-Hodgman polygon clipping, and bbox-vs-polygon intersection.

use crate::types::BBox;
use alloc::vec::Vec;

/// Check whether two axis-aligned bounding boxes overlap.
#[must_use]
pub fn aabb_overlap(a: &BBox, b: &BBox) -> bool {
    let a_x2 = a.x + a.w;
    let a_y2 = a.y + a.h;
    let b_x2 = b.x + b.w;
    let b_y2 = b.y + b.h;
    a.x < b_x2 && a_x2 > b.x && a.y < b_y2 && a_y2 > b.y
}

/// Compute the area of the intersection rectangle of two AABBs (px²).
#[must_use]
pub fn intersection_area(a: &BBox, b: &BBox) -> f64 {
    if !aabb_overlap(a, b) {
        return 0.0;
    }
    let overlap_x = f64::from((a.x + a.w).min(b.x + b.w)) - f64::from(a.x.max(b.x));
    let overlap_y = f64::from((a.y + a.h).min(b.y + b.h)) - f64::from(a.y.max(b.y));
    overlap_x * overlap_y
}

/// Trait for types that have a bounding box (ROI definitions, BBox itself).
pub trait HasBBox {
    fn bbox(&self) -> &BBox;
}

impl HasBBox for BBox {
    fn bbox(&self) -> &BBox {
        self
    }
}

/// Point-in-polygon test via ray-casting.
/// Points are `(x,y)` tuples; returns `true` if the point lies inside the polygon.
#[must_use]
pub fn point_in_polygon(px: f32, py: f32, polygon: &[(f32, f32)]) -> bool {
    let n = polygon.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = polygon[i];
        let (xj, yj) = polygon[j];
        if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Sutherland-Hodgman polygon clipping — clips `subject` against `clip`.
/// Both are arrays of `(x, y)` vertex tuples.
#[must_use]
pub fn sutherland_hodgman(subject: &[(f32, f32)], clip: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut output = subject.to_vec();
    if clip.len() < 2 || output.is_empty() {
        return output;
    }
    let n = clip.len();
    for i in 0..n {
        if output.is_empty() {
            break;
        }
        let input = core::mem::take(&mut output);
        let (cx1, cy1) = clip[i];
        let (cx2, cy2) = clip[(i + 1) % n];
        let mut j = input.len() - 1;
        for k in 0..input.len() {
            let (sx, sy) = input[j];
            let (ex, ey) = input[k];
            let s_inside = inside_line(sx, sy, cx1, cy1, cx2, cy2);
            let e_inside = inside_line(ex, ey, cx1, cy1, cx2, cy2);
            if e_inside {
                if !s_inside {
                    if let Some(p) = intersect(sx, sy, ex, ey, cx1, cy1, cx2, cy2) {
                        output.push(p);
                    }
                }
                output.push((ex, ey));
            } else if s_inside {
                if let Some(p) = intersect(sx, sy, ex, ey, cx1, cy1, cx2, cy2) {
                    output.push(p);
                }
            }
            j = k;
        }
    }
    output
}

fn inside_line(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> bool {
    (x2 - x1) * (py - y1) - (y2 - y1) * (px - x1) >= 0.0
}

#[allow(clippy::too_many_arguments)]
fn intersect(
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    x3: f32,
    y3: f32,
    x4: f32,
    y4: f32,
) -> Option<(f32, f32)> {
    let d = (x1 - x2) * (y3 - y4) - (y1 - y2) * (x3 - x4);
    if d.abs() < 1e-10 {
        return None;
    }
    let t = ((x1 - x3) * (y3 - y4) - (y1 - y3) * (x3 - x4)) / d;
    Some((x1 + t * (x2 - x1), y1 + t * (y2 - y1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn b(x: u32, y: u32, w: u32, h: u32) -> BBox {
        BBox {
            x,
            y,
            w,
            h,
            conf: 0.9,
        }
    }

    #[test]
    fn overlapping_boxes() {
        assert!(aabb_overlap(&b(0, 0, 100, 100), &b(50, 50, 100, 100)));
    }

    #[test]
    fn disjoint_boxes() {
        assert!(!aabb_overlap(&b(0, 0, 50, 50), &b(100, 100, 50, 50)));
    }

    #[test]
    fn touching_boxes_overlap() {
        // Touching edges: b(0,0,50,50) right edge at x=50,
        // b(50,0,50,50) left edge at x=50. With strict >, they don't overlap.
        assert!(!aabb_overlap(&b(0, 0, 50, 50), &b(50, 0, 50, 50)));
    }

    #[test]
    fn contained_boxes_overlap() {
        assert!(aabb_overlap(&b(0, 0, 100, 100), &b(25, 25, 50, 50)));
    }

    #[test]
    fn zero_size_boxes() {
        // Zero-sized boxes at same position: b(10,10,0,0) right edge at x=10,
        // b(10,10,0,0) left edge at x=10. With strict >, they don't overlap.
        assert!(!aabb_overlap(&b(10, 10, 0, 0), &b(10, 10, 0, 0)));
    }

    #[test]
    fn point_inside_rectangle_polygon() {
        let rect = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        assert!(point_in_polygon(5.0, 5.0, &rect));
    }

    #[test]
    fn point_outside_rectangle_polygon() {
        let rect = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        assert!(!point_in_polygon(15.0, 5.0, &rect));
    }
}
