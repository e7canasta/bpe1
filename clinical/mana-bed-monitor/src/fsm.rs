//! Room-level bed-monitoring state machine.
//! ======================================================================
//! Pure, allocation-free-ish FSM that consumes a per-frame room observation
//! (derived from /Scene) and emits state-change + alert events. No transport,
//! no I/O — unit-tested against the real records/01 timeline.
//!
//! Clinical intent (see mana-scene-spatial for how roles are assigned upstream):
//!   • ≥2 personas en la sala        → ASISTIDA  ("habitación asistida")
//!   • 1 persona, es POI en cama     → RESIDENTE ("residente en cama")
//!   • el residente (solo) POI→Active→ ALERTA   ("residente intentando levantarse")
//!
//! Roles arrive already debounced by scene₀'s PoiLock hysteresis, so this FSM
//! trusts POI↔Active transitions without re-filtering frame-by-frame; the small
//! confirm windows below only guard cold-start and sensor dropouts.

use mana_types::entity::TRACK_STATUS_LOST;
use mana_types::scene_msg::{EntityRole, SceneMsgV1, MAX_SCENE_ENTITIES};

/// Tunables (from `[bed_monitor]` TOML). Frame counts, not seconds — the
/// pipeline runs ~1 Hz, so a couple of frames is a second or two.
#[derive(Debug, Clone, Copy)]
pub struct BedMonitorCfg {
    /// Cold-start: a lone POI must hold this many consecutive frames before we
    /// call the occupant the resident (when we never witnessed the Active→POI
    /// settle). A witnessed Active→POI edge confirms immediately regardless.
    pub resident_confirm_frames: u32,
    /// A lone resident must read Active this many consecutive frames before we
    /// fire the get-up alert. PoiLock already debounced the role, so 1 is sane.
    pub getup_confirm_frames: u32,
    /// Consecutive 0-person frames before declaring the room EMPTY (rides out
    /// brief detector dropouts so we don't "lose" a resident who's still in bed).
    pub empty_confirm_frames: u32,
}

impl Default for BedMonitorCfg {
    fn default() -> Self {
        Self {
            resident_confirm_frames: 3,
            getup_confirm_frames: 1,
            empty_confirm_frames: 3,
        }
    }
}

/// Room occupancy / bed state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomState {
    /// Startup / post-restart: no observation yet. Never claim the room was
    /// "empty" before we have actually seen a 0-person frame — otherwise a
    /// monitor that boots into an occupied room fabricates an Empty→X edge.
    Unknown,
    /// No person in the room.
    Empty,
    /// Exactly one person, not (yet) confirmed as the resident-in-bed.
    Occupied,
    /// Exactly one person, confirmed resident, currently POI in the bed.
    ResidentInBed,
    /// Two or more persons present — the resident is being assisted.
    Assisted,
}

impl RoomState {
    /// Spanish operator-facing label.
    pub fn label_es(self) -> &'static str {
        match self {
            RoomState::Unknown => "sin determinar",
            RoomState::Empty => "habitación vacía",
            RoomState::Occupied => "habitación ocupada",
            RoomState::ResidentInBed => "residente en cama",
            RoomState::Assisted => "habitación asistida",
        }
    }
}

/// Edge alerts (things that must page a caregiver), distinct from steady state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BedAlert {
    /// The lone resident left the bed (POI → Active) — trying to get up.
    ResidentTryingToGetUp,
}

impl BedAlert {
    pub fn label_es(self) -> &'static str {
        match self {
            BedAlert::ResidentTryingToGetUp => "residente intentando levantarse",
        }
    }
}

/// What the FSM emits for a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BedEvent {
    StateChanged { from: RoomState, to: RoomState },
    Alert(BedAlert),
}

/// Per-frame view of the room, distilled from a SceneMsgV1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomObservation {
    /// Persons present (class_id == 0, excluding LOST tracks).
    pub n_present: u32,
    /// Role of the single occupant when `n_present == 1`, else `None`.
    pub lone_role: Option<EntityRole>,
}

impl RoomObservation {
    /// Distil a /Scene message into a room observation.
    ///
    /// Counts confirmed/coasting person tracks; a LOST track (farewell frame,
    /// already leaving the frame) is not counted as present.
    pub fn from_scene(msg: &SceneMsgV1) -> Self {
        let n = (msg.entity_count as usize).min(MAX_SCENE_ENTITIES);
        let mut n_present = 0u32;
        let mut last_role = EntityRole::Furniture;
        for e in &msg.entities[..n] {
            if e.class_id != 0 || e.status == TRACK_STATUS_LOST {
                continue;
            }
            n_present += 1;
            last_role = EntityRole::from_u8(e.role);
        }
        let lone_role = (n_present == 1).then_some(last_role);
        Self {
            n_present,
            lone_role,
        }
    }
}

/// Room bed-monitoring FSM. One instance per camera/room.
#[derive(Debug)]
pub struct BedMonitor {
    cfg: BedMonitorCfg,
    state: RoomState,
    /// Is the current lone occupant the confirmed resident? Persists while the
    /// person stays in the room (survives Occupied↔ResidentInBed), cleared when
    /// the room empties.
    resident_confirmed: bool,
    /// Role the lone occupant held last tick — detects the Active→POI edge.
    prev_lone_role: Option<EntityRole>,
    poi_streak: u32,
    active_streak: u32,
    empty_streak: u32,
}

impl BedMonitor {
    pub fn new(cfg: BedMonitorCfg) -> Self {
        Self {
            cfg,
            state: RoomState::Unknown,
            resident_confirmed: false,
            prev_lone_role: None,
            poi_streak: 0,
            active_streak: 0,
            empty_streak: 0,
        }
    }

    pub fn state(&self) -> RoomState {
        self.state
    }

    /// Advance the FSM by one observation. Emits at most one StateChanged and at
    /// most one Alert per tick (returned into `out`, cleared first).
    pub fn observe(&mut self, obs: RoomObservation, out: &mut heapless_events::Events) {
        out.clear();
        let prev_state = self.state;
        let mut next = self.state;

        match obs.n_present {
            0 => {
                self.empty_streak += 1;
                self.active_streak = 0;
                self.poi_streak = 0;
                if self.empty_streak >= self.cfg.empty_confirm_frames {
                    next = RoomState::Empty;
                    self.resident_confirmed = false;
                }
            }
            1 => {
                self.empty_streak = 0;
                let role = obs.lone_role.unwrap_or(EntityRole::PersonActive);
                match role {
                    EntityRole::PersonPoi => {
                        self.poi_streak += 1;
                        self.active_streak = 0;
                        let witnessed_settle =
                            self.prev_lone_role == Some(EntityRole::PersonActive);
                        if !self.resident_confirmed
                            && (witnessed_settle
                                || self.poi_streak >= self.cfg.resident_confirm_frames)
                        {
                            self.resident_confirmed = true;
                        }
                        next = if self.resident_confirmed {
                            RoomState::ResidentInBed
                        } else {
                            RoomState::Occupied
                        };
                    }
                    // Active or Suppressed: the lone occupant is not in bed.
                    _ => {
                        self.active_streak += 1;
                        self.poi_streak = 0;
                        if self.state == RoomState::ResidentInBed
                            && self.resident_confirmed
                            && self.active_streak >= self.cfg.getup_confirm_frames
                        {
                            out.push(BedEvent::Alert(BedAlert::ResidentTryingToGetUp));
                            next = RoomState::Occupied;
                        } else if self.state != RoomState::ResidentInBed {
                            // Not (yet) a resident leaving bed — plain occupancy.
                            next = RoomState::Occupied;
                        }
                        // else: still inside the get-up confirm window — hold
                        // ResidentInBed until the streak crosses the threshold.
                    }
                }
            }
            _ => {
                // ≥2 persons: assisted. Keep resident_confirmed so that when the
                // companion leaves and the resident is POI again we resume
                // ResidentInBed without re-confirming.
                self.active_streak = 0;
                self.poi_streak = 0;
                self.empty_streak = 0;
                next = RoomState::Assisted;
            }
        }

        self.prev_lone_role = obs.lone_role;

        if next != prev_state {
            self.state = next;
            out.push(BedEvent::StateChanged {
                from: prev_state,
                to: next,
            });
        }
    }
}

/// Tiny fixed-capacity event buffer — a tick produces at most an alert plus a
/// state change, so 2 slots suffice and we avoid a per-tick heap allocation on
/// the clinical hot path.
pub mod heapless_events {
    use super::BedEvent;

    const CAP: usize = 2;

    #[derive(Debug, Default)]
    pub struct Events {
        buf: [Option<BedEvent>; CAP],
        len: usize,
    }

    impl Events {
        pub fn clear(&mut self) {
            self.buf = [None; CAP];
            self.len = 0;
        }
        pub fn push(&mut self, e: BedEvent) {
            if self.len < CAP {
                self.buf[self.len] = Some(e);
                self.len += 1;
            }
        }
        pub fn iter(&self) -> impl Iterator<Item = &BedEvent> {
            self.buf[..self.len].iter().filter_map(|e| e.as_ref())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(n: u32, role: Option<EntityRole>) -> RoomObservation {
        RoomObservation {
            n_present: n,
            lone_role: role,
        }
    }

    fn poi() -> RoomObservation {
        obs(1, Some(EntityRole::PersonPoi))
    }
    fn active() -> RoomObservation {
        obs(1, Some(EntityRole::PersonActive))
    }

    /// Collect the events of a single observe() call.
    fn step(fsm: &mut BedMonitor, o: RoomObservation) -> Vec<BedEvent> {
        let mut ev = heapless_events::Events::default();
        fsm.observe(o, &mut ev);
        ev.iter().copied().collect()
    }

    #[test]
    fn cold_start_lone_poi_becomes_resident_after_confirm() {
        let mut fsm = BedMonitor::new(BedMonitorCfg::default()); // confirm = 3
        assert_eq!(step(&mut fsm, poi()).len(), 1); // Empty→Occupied
        assert_eq!(fsm.state(), RoomState::Occupied);
        step(&mut fsm, poi()); // streak 2, still Occupied
        assert_eq!(fsm.state(), RoomState::Occupied);
        let ev = step(&mut fsm, poi()); // streak 3 → resident
        assert_eq!(fsm.state(), RoomState::ResidentInBed);
        assert!(matches!(
            ev[0],
            BedEvent::StateChanged {
                to: RoomState::ResidentInBed,
                ..
            }
        ));
    }

    #[test]
    fn witnessed_active_to_poi_confirms_resident_immediately() {
        let mut fsm = BedMonitor::new(BedMonitorCfg::default());
        step(&mut fsm, active()); // Occupied (walking in)
        assert_eq!(fsm.state(), RoomState::Occupied);
        step(&mut fsm, poi()); // Active→POI edge → resident at once
        assert_eq!(fsm.state(), RoomState::ResidentInBed);
    }

    #[test]
    fn resident_going_active_fires_get_up_alert() {
        let mut fsm = BedMonitor::new(BedMonitorCfg::default());
        step(&mut fsm, active());
        step(&mut fsm, poi()); // ResidentInBed
        assert_eq!(fsm.state(), RoomState::ResidentInBed);
        let ev = step(&mut fsm, active()); // POI→Active while alone
        assert!(ev.contains(&BedEvent::Alert(BedAlert::ResidentTryingToGetUp)));
        assert_eq!(fsm.state(), RoomState::Occupied);
        // Alert is an edge: a second Active frame must not re-fire.
        let ev2 = step(&mut fsm, active());
        assert!(!ev2.iter().any(|e| matches!(e, BedEvent::Alert(_))));
    }

    #[test]
    fn cold_start_with_people_reports_from_unknown_not_empty() {
        // Regression: a monitor that boots (or restarts) into an occupied room
        // must NOT fabricate an "Empty → Assisted" edge — it never saw empty.
        let mut fsm = BedMonitor::new(BedMonitorCfg::default());
        assert_eq!(fsm.state(), RoomState::Unknown);
        let ev = step(&mut fsm, obs(3, None));
        assert_eq!(fsm.state(), RoomState::Assisted);
        assert!(matches!(
            ev[0],
            BedEvent::StateChanged {
                from: RoomState::Unknown,
                to: RoomState::Assisted,
            }
        ));
    }

    #[test]
    fn second_person_makes_room_assisted() {
        let mut fsm = BedMonitor::new(BedMonitorCfg::default());
        step(&mut fsm, active());
        step(&mut fsm, poi());
        let ev = step(&mut fsm, obs(2, None));
        assert_eq!(fsm.state(), RoomState::Assisted);
        assert!(matches!(
            ev[0],
            BedEvent::StateChanged {
                to: RoomState::Assisted,
                ..
            }
        ));
    }

    #[test]
    fn companion_leaves_resident_resumes_without_reconfirm() {
        let mut fsm = BedMonitor::new(BedMonitorCfg::default());
        step(&mut fsm, active());
        step(&mut fsm, poi()); // resident confirmed
        step(&mut fsm, obs(2, None)); // assisted
        let ev = step(&mut fsm, poi()); // companion gone, resident still POI
        assert_eq!(fsm.state(), RoomState::ResidentInBed);
        assert!(matches!(
            ev[0],
            BedEvent::StateChanged {
                to: RoomState::ResidentInBed,
                ..
            }
        ));
    }

    #[test]
    fn empty_needs_debounce_and_clears_resident() {
        let mut fsm = BedMonitor::new(BedMonitorCfg::default()); // empty confirm = 3
        step(&mut fsm, active());
        step(&mut fsm, poi());
        assert_eq!(fsm.state(), RoomState::ResidentInBed);
        step(&mut fsm, obs(0, None)); // dropout 1
        step(&mut fsm, obs(0, None)); // dropout 2 — still holding
        assert_eq!(fsm.state(), RoomState::ResidentInBed);
        step(&mut fsm, obs(0, None)); // dropout 3 → Empty
        assert_eq!(fsm.state(), RoomState::Empty);
        assert!(!fsm.resident_confirmed);
    }

    /// End-to-end replay of the records/01 timeline described by the operator:
    /// long lone-POI stretch → lone-Active → two persons.
    #[test]
    fn records_01_timeline_replay() {
        let mut fsm = BedMonitor::new(BedMonitorCfg::default());
        let mut alerts = 0;
        let mut assisted = false;

        // frames 96..=420: lone POI in bed (~55 scenes at 6-frame stride).
        for _ in 0..40 {
            step(&mut fsm, poi());
        }
        assert_eq!(fsm.state(), RoomState::ResidentInBed);

        // frame 426: lone Active (left the bed zone).
        for e in step(&mut fsm, active()) {
            if e == BedEvent::Alert(BedAlert::ResidentTryingToGetUp) {
                alerts += 1;
            }
        }

        // frames 432/438: two persons in the room.
        for e in step(&mut fsm, obs(2, None)) {
            if let BedEvent::StateChanged {
                to: RoomState::Assisted,
                ..
            } = e
            {
                assisted = true;
            }
        }

        assert_eq!(alerts, 1, "exactly one get-up alert on the POI→Active edge");
        assert!(
            assisted,
            "room becomes assisted when the second person appears"
        );
    }
}
