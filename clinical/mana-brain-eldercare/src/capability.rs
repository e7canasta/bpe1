use alloc::boxed::Box;
use alloc::string::String;
use core::time::Duration;

use mana_brain_engine::SceneState;
use mana_fsm::capability::Capability;
use mana_fsm::fsm::{FsmId, StateMachine};
use mana_fsm::types::BBox;

use super::room::RoomOccupancy;

/// Configuration for the RoomOccupancy capability.
#[derive(Debug, Clone)]
pub struct RoomOccupancyConfig {
    pub person_detect_interval_ms: u64,
    pub model_id: String,
    pub stream_id: String,
    pub empty_timeout: Duration,
    pub bed_identification_timeout: Duration,
    pub bed_roi: Option<BBox>,
}

impl Default for RoomOccupancyConfig {
    fn default() -> Self {
        Self {
            person_detect_interval_ms: 2000,
            model_id: "person_detect".into(),
            stream_id: "default".into(),
            empty_timeout: Duration::from_secs(3),
            bed_identification_timeout: Duration::from_secs(3),
            bed_roi: None,
        }
    }
}

/// Factory that produces a [`RoomOccupancy`] FSM node implementing the kernel
/// [`Capability<SceneState>`] seam.
pub struct RoomOccupancyCapability {
    config: RoomOccupancyConfig,
}

impl RoomOccupancyCapability {
    pub fn new(config: RoomOccupancyConfig) -> Self {
        Self { config }
    }
}

impl Capability<SceneState> for RoomOccupancyCapability {
    fn build(&self, id: FsmId, _ctx: &mut SceneState) -> Option<Box<dyn StateMachine<SceneState>>> {
        let room = RoomOccupancy::new(
            id,
            self.config.person_detect_interval_ms,
            &self.config.model_id,
            &self.config.stream_id,
            self.config.empty_timeout,
            self.config.bed_identification_timeout,
            self.config.bed_roi,
        );
        Some(Box::new(room))
    }

    fn name(&self) -> &str {
        "room_occupancy"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_room_occupancy_fsm() {
        let cap = RoomOccupancyCapability::new(RoomOccupancyConfig {
            bed_identification_timeout: Duration::from_secs(2),
            ..RoomOccupancyConfig::default()
        });
        let mut ctx = SceneState::new();
        let fsm = cap.build(FsmId(0), &mut ctx);

        assert!(fsm.is_some());
        let fsm = fsm.unwrap();
        assert_eq!(fsm.name(), "room_occupancy");
        assert!(fsm.active());
        assert_eq!(fsm.state_display(), "Empty");
    }
}
