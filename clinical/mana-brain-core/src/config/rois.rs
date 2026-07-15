//! Region-of-interest definitions — spatial zones mapped to cameras.
//!
//! Re-exported from `mana-clinical-states::roi` (canonical domain library).
//! Corresponds to `rois.toml` (`[[rois]]`).

pub use mana_clinical_states::roi::{RoiDef, RoiKind};

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Wrap {
        rois: Vec<RoiDef>,
    }

    #[test]
    fn deserializes_legacy_aabb_only_toml() {
        let txt = r#"
            [[rois]]
            id = "entry"
            kind = "entry"
            camera = "sub"
            x = 0
            y = 0
            w = 200
            h = 480
        "#;
        let w: Wrap = toml::from_str(txt).unwrap();
        assert_eq!(w.rois.len(), 1);
        assert_eq!(w.rois[0].id, "entry");
        assert!(w.rois[0].polygon.is_none());
    }

    #[test]
    fn deserializes_polygon_toml_from_define_rois_script() {
        // Exact format emitted by scripts/define_rois.py
        let txt = r#"
            [[rois]]
            id = "bed_main"
            kind = "bed"
            camera = "main"
            x = 140
            y = 360
            w = 640
            h = 420
            polygon = [
              [180, 380],
              [720, 360],
              [780, 760],
              [140, 780],
            ]

            [[rois]]
            id = "walk_l"
            kind = "walkway"
            camera = "main"
            x = 100
            y = 200
            w = 520
            h = 420
            polygon = [
              [100, 200],
              [600, 180],
              [620, 400],
              [400, 410],
              [380, 600],
              [80, 620],
            ]
        "#;
        let w: Wrap = toml::from_str(txt).expect("parses");
        assert_eq!(w.rois.len(), 2);
        let bed = &w.rois[0];
        assert_eq!(bed.kind, RoiKind::Bed);
        let poly = bed.polygon.as_ref().expect("bed has polygon");
        assert_eq!(poly.len(), 4);
        assert_eq!(poly[0], [180, 380]);
        let walk = &w.rois[1];
        assert_eq!(walk.polygon.as_ref().unwrap().len(), 6);
    }
}
