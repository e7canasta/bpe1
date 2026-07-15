#![forbid(unsafe_code)]

use mana_annotate::{
    Annotator, BoxAnnotator, ColorLookup, Detections, LabelAnnotator, Position, RoundBoxAnnotator,
};
use mana_types::scene_msg::EntityRole;
use std::collections::HashMap;

pub type BoxTuple = (f32, f32, f32, f32, f32, u16);
pub type FrameBoxes = (u64, Vec<BoxTuple>, Vec<u32>);
pub type SceneEntityTuple = (f32, f32, f32, f32, f32, u16, u8, u64);
pub type SceneZoneTuple = (String, f32, f32, f32, f32);

#[non_exhaustive]
pub struct AnnotateState {
    last_entities: Vec<FrameBoxes>,
    last_detections: Vec<BoxTuple>,
    last_pose_keypoints: Vec<[[f32; 3]; 17]>,
    last_scene_zones: Vec<SceneZoneTuple>,
    last_scene_entities: Vec<SceneEntityTuple>,
    class_names: HashMap<u16, String>,
}

impl AnnotateState {
    pub fn new() -> Self {
        Self {
            last_entities: Vec::new(),
            last_detections: Vec::new(),
            last_pose_keypoints: Vec::new(),
            last_scene_zones: Vec::new(),
            last_scene_entities: Vec::new(),
            class_names: [
                (0, "person"),
                (56, "chair"),
                (57, "sillon"),
                (59, "bed"),
                (61, "sillon"),
            ]
            .into_iter()
            .map(|(k, v)| (k, v.to_string()))
            .collect(),
        }
    }

    pub fn push_entity_frame(&mut self, frame_id: u64, boxes: Vec<BoxTuple>, track_ids: Vec<u32>) {
        self.last_entities.push((frame_id, boxes, track_ids));
        if self.last_entities.len() > 4 {
            self.last_entities.remove(0);
        }
    }

    pub fn set_detections(&mut self, dets: Vec<BoxTuple>) {
        self.last_detections = dets;
    }

    pub fn set_pose_keypoints(&mut self, kps: Vec<[[f32; 3]; 17]>) {
        self.last_pose_keypoints = kps;
    }

    pub fn set_scene_zones(&mut self, zones: Vec<SceneZoneTuple>) {
        self.last_scene_zones = zones;
    }

    pub fn set_scene_entities(&mut self, entities: Vec<SceneEntityTuple>) {
        self.last_scene_entities = entities;
    }
}

impl Default for AnnotateState {
    fn default() -> Self {
        Self::new()
    }
}

pub fn render_annotated_frame(scene: &mut image::RgbImage, state: &AnnotateState) {
    let class_names = &state.class_names;

    if !state.last_detections.is_empty() {
        let det = Detections::new(&state.last_detections);
        BoxAnnotator::new()
            .with_color_lookup(ColorLookup::Class)
            .annotate(scene, &det);
        LabelAnnotator::new()
            .with_position(Position::BottomLeft)
            .with_class_names(class_names.clone())
            .annotate(scene, &det);
    }

    if let Some((_fid, boxes, ids)) = state.last_entities.last() {
        let det = Detections::new(boxes).with_tracker_ids(ids);
        let labels: Vec<String> = boxes
            .iter()
            .zip(ids.iter())
            .map(|((_cx, _cy, _w, _h, conf, class_id), id)| {
                let class_name = class_names.get(class_id).map(|s| s.as_str()).unwrap_or("?");
                format!("id:{} {} {:.0}%", id, class_name, conf * 100.0)
            })
            .collect();
        RoundBoxAnnotator::new()
            .with_color_lookup(ColorLookup::Track)
            .with_thickness(3)
            .annotate(scene, &det);
        LabelAnnotator::new()
            .with_position(Position::BottomLeft)
            .with_color_lookup(ColorLookup::Track)
            .with_labels(labels)
            .annotate(scene, &det);
    }

    for kps in &state.last_pose_keypoints {
        mana_annotate::annotate_poses(scene, kps, 0.3, image::Rgb([255, 68, 79]));
    }

    for (name, cx, cy, w, h) in &state.last_scene_zones {
        let zone_rgb = image::Rgb([100, 100, 100]);
        let fill_rgb = image::Rgb([80, 80, 80]);
        let label_str = name.clone();
        let (img_w, img_h) = (scene.width() as f32, scene.height() as f32);
        let x1 = ((cx - w / 2.0) * img_w).round() as i32;
        let y1 = ((cy - h / 2.0) * img_h).round() as i32;
        let rw = ((w * img_w).round() as u32).min(scene.width());
        let rh = ((h * img_h).round() as u32).min(scene.height());
        if rw > 0 && rh > 0 {
            let rx1 = x1.max(0);
            let ry1 = y1.max(0);
            mana_annotate::draw_filled_rect_alpha(scene, rx1, ry1, rw, rh, fill_rgb, 0.12);
            let rect = imageproc::rect::Rect::at(rx1, ry1).of_size(rw, rh);
            imageproc::drawing::draw_hollow_rect_mut(scene, rect, zone_rgb);
        }
        mana_annotate::draw_text_with_background(
            scene,
            &label_str,
            x1 + 4,
            y1 + 16,
            mana_annotate::calculate_optimal_text_scale((img_w as u32, img_h as u32)),
            image::Rgb([255, 255, 255]),
            Some(zone_rgb),
            4,
        );
    }

    if !state.last_scene_entities.is_empty() {
        let scene_boxes: Vec<BoxTuple> = state
            .last_scene_entities
            .iter()
            .map(|(cx, cy, w, h, conf, class_id, _, _)| (*cx, *cy, *w, *h, *conf, *class_id))
            .collect();
        let det = Detections::new(&scene_boxes);
        let labels: Vec<String> = state
            .last_scene_entities
            .iter()
            .map(|(_, _, _, _, _, _, role, track_id)| {
                let role_str = match EntityRole::from_u8(*role) {
                    EntityRole::Furniture => "Furn",
                    EntityRole::PersonActive => "Active",
                    EntityRole::PersonPoi => "POI",
                    EntityRole::PersonSuppressed => "Suppr",
                };
                format!("id:{} {}", track_id, role_str)
            })
            .collect();
        BoxAnnotator::new()
            .with_color_lookup(ColorLookup::Class)
            .with_thickness(2)
            .annotate(scene, &det);
        LabelAnnotator::new()
            .with_position(Position::BottomLeft)
            .with_class_names(class_names.clone())
            .with_labels(labels)
            .annotate(scene, &det);
    }

    let scale = mana_annotate::calculate_optimal_text_scale((scene.width(), scene.height()));
    let bar_h = (scale * 18.0) as i32;
    for py in (scene.height() as i32 - bar_h).max(0)..scene.height() as i32 {
        for px in 0..scene.width() as i32 {
            let pix = scene.get_pixel_mut(px as u32, py as u32);
            let bg = [10, 10, 20];
            let a = 0.7f32;
            pix[0] = (pix[0] as f32 * (1.0 - a) + bg[0] as f32 * a) as u8;
            pix[1] = (pix[1] as f32 * (1.0 - a) + bg[1] as f32 * a) as u8;
            pix[2] = (pix[2] as f32 * (1.0 - a) + bg[2] as f32 * a) as u8;
        }
    }
    let text_y = (scene.height() as i32 - bar_h / 2 - (scale * 4.0) as i32).max(0);
    let poi_count = state
        .last_scene_entities
        .iter()
        .filter(|(_, _, _, _, _, _, role, _)| EntityRole::from_u8(*role) == EntityRole::PersonPoi)
        .count();
    let active_count = state
        .last_scene_entities
        .iter()
        .filter(|(_, _, _, _, _, _, role, _)| {
            EntityRole::from_u8(*role) == EntityRole::PersonActive
        })
        .count();
    let bed_text = if poi_count > 0 {
        format!("Bed: OCCUPIED({poi_count})")
    } else {
        "Bed: empty".into()
    };
    let txt = format!(
        "Scene | Persons:{} in_bed:{} active:{} | {}",
        poi_count + active_count,
        poi_count,
        active_count,
        bed_text
    );
    mana_annotate::draw_text_with_background(
        scene,
        &txt,
        8,
        text_y,
        scale,
        image::Rgb([220, 220, 220]),
        None,
        4,
    );
}
