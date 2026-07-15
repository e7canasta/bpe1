//! Drain world0 zone occupancy events.

use mana_bus::SliceSubscriber;
use mana_pulse::CounterHandle;
use mana_types::world_event::{WorldEventType, WorldEventV1};

pub const MAX_DRAIN_EVENTS: u32 = 64;

#[derive(Debug, Default)]
pub struct WorldDrainResult {
    pub count: u32,
    pub got_events: bool,
}

pub fn drain_world_events(
    sub: &SliceSubscriber,
    zone_index: u8,
    occupied_tracks: &mut Vec<u64>,
    max_occupancy_tracks: u32,
    world_events: &CounterHandle,
    schema_rejected: &CounterHandle,
    drain_capped: &CounterHandle,
) -> WorldDrainResult {
    let mut drained: u32 = 0;
    let mut got_events = false;

    loop {
        if drained >= MAX_DRAIN_EVENTS {
            drain_capped.inc();
            tracing::warn!(
                drained = MAX_DRAIN_EVENTS,
                "drain_world_events cap hit — world0 may be flooding"
            );
            break;
        }

        let sample = match sub.receive() {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "/World receive error");
                break;
            }
        };
        drained += 1;
        got_events = true;

        let payload = sample.payload();
        let we: &WorldEventV1 = match bytemuck::try_from_bytes::<WorldEventV1>(payload) {
            Ok(we) => {
                if we.schema_version != WorldEventV1::CURRENT_SCHEMA_VERSION {
                    schema_rejected.inc();
                    continue;
                }
                we
            }
            Err(_) => {
                tracing::warn!("malformed /World payload");
                continue;
            }
        };

        world_events.inc();

        match we.event_type {
            WorldEventType::ZoneOccupied => {
                let occ = we
                    .zone_occupied()
                    .expect("ZoneOccupied discriminant already matched");
                if occ.zone_index == zone_index && !occupied_tracks.contains(&occ.track_id) {
                    if occupied_tracks.len() as u32 >= max_occupancy_tracks {
                        tracing::warn!(
                            track_id = occ.track_id,
                            len = occupied_tracks.len(),
                            max = max_occupancy_tracks,
                            "occupied_tracks at bound — world0 may have a tracking leak"
                        );
                    } else {
                        occupied_tracks.push(occ.track_id);
                    }
                }
            }
            WorldEventType::ZoneVacated => {
                let vac = we
                    .zone_vacated()
                    .expect("ZoneVacated discriminant already matched");
                if vac.zone_index == zone_index {
                    occupied_tracks.retain(|id| *id != vac.track_id);
                }
            }
            _ => {}
        }
    }

    WorldDrainResult {
        count: occupied_tracks.len() as u32,
        got_events,
    }
}
