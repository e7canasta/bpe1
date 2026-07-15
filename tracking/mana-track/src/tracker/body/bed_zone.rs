//! mana-track/src/tracker/body/bed_zone.rs — bed zone geometry (pure functions)
//!
//! BedZone encapsulates the trapezoid polygon that represents the bed in
//! normalized coordinates [0,1] together with the anatomical direction
//! (cabecera = headboard end, pies = footboard end).
//!
//! All methods are pure — they take geometry inputs and return geometry
//! outputs without any side effects or per-track state.

use mana_geometry::primitives::{point_in_polygon, Point};

#[derive(Debug, Clone)]
pub struct BedZone {
    pub polygon: Vec<Point>,
    pub cabecera: Point,
    pub pies: Point,
}

impl BedZone {
    /// Build from ordered CCW/CW vertices. The first edge (vertices[0]→[1])
    /// is the headboard side; the last edge (vertices[n-2]→[n-1]) is the
    /// footboard side.
    pub fn from_vertices(vertices: &[Point]) -> Result<Self, &'static str> {
        let n = vertices.len();
        if n < 4 {
            return Err("bed_zone needs ≥ 4 vertices (trapezoid)");
        }
        let head0 = vertices[0];
        let head1 = vertices[1];
        let foot0 = vertices[n - 2];
        let foot1 = vertices[n - 1];
        let cabecera = Point::new((head0.x + head1.x) * 0.5, (head0.y + head1.y) * 0.5);
        let pies = Point::new((foot0.x + foot1.x) * 0.5, (foot0.y + foot1.y) * 0.5);
        Ok(Self {
            polygon: vertices.to_vec(),
            cabecera,
            pies,
        })
    }

    /// Clamp a point to the nearest point inside the bed zone polygon.
    /// If already inside, return unchanged.
    #[inline]
    pub fn clamp(&self, px: f32, py: f32) -> (f32, f32) {
        if !px.is_finite() || !py.is_finite() {
            return (0.5, 0.5);
        }
        let p = Point::new(px, py);
        if point_in_polygon(p, &self.polygon) {
            return (px, py);
        }
        let n = self.polygon.len();
        let mut best_dist = f32::MAX;
        let mut best_pt = (px, py);
        for i in 0..n {
            let a = self.polygon[i];
            let b = self.polygon[(i + 1) % n];
            let (cx, cy) = Self::closest_point_on_segment(px, py, a.x, a.y, b.x, b.y);
            let dx = px - cx;
            let dy = py - cy;
            let dist2 = dx * dx + dy * dy;
            if dist2 < best_dist {
                best_dist = dist2;
                best_pt = (cx, cy);
            }
        }
        best_pt
    }

    /// Unit vector pointing from the footboard toward the headboard.
    #[inline]
    pub fn toward_headboard(&self) -> (f32, f32) {
        Self::normalize_or(
            self.cabecera.x - self.pies.x,
            self.cabecera.y - self.pies.y,
            (0.0, -1.0), // screen coords: default "up" = toward headboard
        )
    }

    /// Unit vector pointing from the headboard toward the footboard.
    #[inline]
    pub fn toward_feet(&self) -> (f32, f32) {
        Self::normalize_or(
            self.pies.x - self.cabecera.x,
            self.pies.y - self.cabecera.y,
            (0.0, 1.0), // screen coords: default "down" = toward footboard
        )
    }

    #[inline]
    fn normalize_or(dx: f32, dy: f32, fallback: (f32, f32)) -> (f32, f32) {
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-6 {
            fallback
        } else {
            (dx / len, dy / len)
        }
    }

    /// Project `(px, py)` onto the line segment `a→b`, clamped to endpoints.
    #[inline]
    pub fn closest_point_on_segment(
        px: f32,
        py: f32,
        ax: f32,
        ay: f32,
        bx: f32,
        by: f32,
    ) -> (f32, f32) {
        let abx = bx - ax;
        let aby = by - ay;
        let len2 = abx * abx + aby * aby;
        if len2 < 1e-12 {
            return (ax, ay);
        }
        let t = ((px - ax) * abx + (py - ay) * aby) / len2;
        let t = t.clamp(0.0, 1.0);
        (ax + t * abx, ay + t * aby)
    }
}
