# mana-brain-core

Core FSM engine library for the `mana-brain` service.

## Module Map

```
mana-brain-core
├── bridge/          Data-plane abstraction (mana-bus → mpsc)
│   ├── result_reader   Zero-alloc LRU cache for perception results
│   └── spec_publisher  Publishes perception DAG spec via Zenoh
├── config/          Layered TOML configuration
│   ├── mod           ServiceConfig loader (base/ → overlay/)
│   ├── fsm           FSM timing and model/stream mappings
│   ├── rois          Region-of-interest definitions (AABB + polygon)
│   ├── merger        File-level TOML merge machinery
│   └── url_serde     URL serde helper
├── degradation      Failure-tracking counters with recovery windows
├── service/         Superloop orchestrator (PLC scan cycle)
│   ├── mod           BrainService struct, FSM tree construction
│   ├── lifecycle     Mode transitions, watchdog, data-plane heartbeat
│   ├── run           5-phase superloop: TIMERS→EVALUATE→SAMPLE→FEED→COMPOSITES→PUBLISH
│   └── zenoh         Command processing, partial config, event publishing
├── states/          FSM system: machine types, blackboard, tree, timers
│   ├── mod           Re-exports, SceneEvent enum
│   ├── types         Domain primitives: BBox, Keypoint, Posture, Location
│   ├── events        SceneEvent enum: StateChange, Alert, SystemStatus
│   ├── guard         Guard + GuardPolicy for perception scheduling
│   ├── fsm           StateMachine trait, FsmId
│   ├── hsm           HierarchicalState trait + LCA feed routing
│   ├── scene_context Blackboard: capabilities, detection, events, zones, timers
│   ├── detection     Result freshness, guard cooldowns, person tracking
│   ├── event_buffer  Accumulates SceneEvents for batch publish
│   ├── spatial       Computational geometry (AABB, polygon clipping, point-in-poly)
│   ├── context       V2 types: TemporalContext, PersonState, Zone, ZoneRegistry
│   ├── room          RoomOccupancy FSM (cardinality → person tracking)
│   ├── resident      ResidentActivity FSM (posture, location, fall detection)
│   ├── bed/          BedState HSM (3-level: Occupied/Lying/Sitting → sub-states)
│   ├── rails         BedRails FSM (4-rail safety integrity truth table)
│   ├── tree/         FsmTree (priority DAG, DFS traversal, spec builder)
│   └── timers/       TimerRegistry with composite conditions
│       ├── conditions  Pre-built clinical conditions
│       └── well_known  Canonical TimerId values
├── types            SystemMode, HealthVector, StatusSnapshot, Capabilities
└── zenoh            ZenohBridge control-plane integration
```

## Dependencies

| Dependency | Usage |
|------------|-------|
| `tokio` | Async runtime, signals, timers, channels |
| `zenoh` 1.9 | Control plane (pub/sub/query/liveliness) |
| `serde` / `serde_json` | Serialization for config, status, events, commands |
| `arc-swap` | Lock-free atomic StatusSnapshot for queryable handler |
| `chrono` | Timestamps, time-of-day classification |
| `tracing` / `tracing-subscriber` | Structured logging |
| `toml` + `dotenvy` | Configuration loading |
| `uuid` | Event and trace IDs |
| `anyhow` | Error handling |
| `futures` | Async utilities |
| `ureq` | HTTP requests |

## Design Decisions

See [docs/adr/](../../docs/adr/) for Architecture Decision Records.
