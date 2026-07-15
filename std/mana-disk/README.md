# mana-disk — Disk space monitoring and retention policy

Filesystem primitives for deployment monitoring. This crate owns the `statvfs(2)`
unsafe block, the retention configuration types, and the oldest-first pruning
algorithm.

## What it owns

| Symbol | Role |
|--------|------|
| `DiskPolicy` | Full policy: headroom threshold + sacrifice order |
| `RetentionConfig` | Per-class storage limits (bags / clips / events) |
| `RetentionOrder` | Ordered list of artifact classes, first = sacrificed first |
| `HeadroomStatus` | Snapshot of free / total / healthy for a path |
| `check_headroom` | `statvfs(2)` → `Option<HeadroomStatus>` |
| `prune_oldest` | Oldest-first directory pruning (by mtime) |
| `disk_health_detail` | Human-readable low-disk diagnostic string |

## Invariant

Dependencies: `{serde, libc}`. Zero runtime policy (no scheduling, no alarm
publishing). The `statvfs` unsafe block is the only FFI in the crate — it is
minimal and carries a `// SAFETY:` comment.

## Disk-full policy

```
Monitoring survives. Evidence is sacrificed first.
Sacrifice order: bags → old clips → old events.
```

Each sacrifice step emits DEGRADED with a reason code — the operator sees the
class being sacrificed before the system goes truly critical.

## Quick start

```toml
[dependencies]
mana-disk = { path = "../mana-disk" }
```

```rust
use mana_disk::{DiskPolicy, RetentionConfig, RetentionOrder, check_headroom, disk_health_detail};
```
