# mana-process — Safe process-group wrappers

Syscall-level primitives for MP-0001 process-group guarantees. This crate owns
every `unsafe` block that touches `prctl`, `setpgid`, `killpg`, `pidfd_open`,
and `waitid` — no other crate needs `#![allow(unsafe_code)]`.

## What it owns

| Symbol | Role |
|--------|------|
| `Pgid` | Process-group id proven non-zero at the type level |
| `PidFd` | Race-free, incarnation-stable child reference (Linux >= 5.3) |
| `Signal` | Typed signal constants (`Term`, `Kill`, `Stop`, `Cont`) |
| `spawn_in_process_group` | Spawn with PDEATHSIG + private process group + rlimit + OOM score |
| `child_pgid` | Extract pgid from a `tokio::process::Child` |
| `become_subreaper` | `prctl(PR_SET_CHILD_SUBREAPER)` |
| `signal_process_group_safe` | Signal a process group with `kill(pid,0)` TOCTOU probe |
| `reap_orphans` | Reap zombies with `WNOWAIT` race-avoidance (subreaper-safe) |

## Invariant

Dependencies: `{libc, anyhow, tracing, tokio(process)}`. Zero runtime policy
(no restart logic, no health checks, no bus types). Every `unsafe` block carries
a `// SAFETY:` comment. This crate stays a pure leaf — the kernel staff audits
it without opening the supervisor engine.

## Safety guarantees

- **Pgid is non-zero**: `killpg(0)` is a compile-time impossibility.
- **PidFd is incarnation-stable**: PID recycling is a non-issue for liveness checks.
- **TOCTOU is documented**: `signal_process_group_safe` has a known race window
  (probe→signal) and a kernel-backed mitigation (pgid collision probability
  across 22-bit PID space). The mitigation analysis is in the SAFETY docs.
- **Orphan reaping is race-free vs tokio**: `WNOWAIT` peeks without stealing
  exit status from `tokio::process::Child::wait()`.

## Quick start

```toml
[dependencies]
mana-process = { path = "../mana-process" }
```

```rust
use mana_process::{Pgid, PidFd, Signal, spawn_in_process_group, become_subreaper};
```
