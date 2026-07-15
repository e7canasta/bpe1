//! Safe process-group wrappers
//! ==========================================================
//! Encapsulates the platform syscalls (prctl, setpgid, killpg)
//! needed for MP-0001 process-group guarantees. The supervisor
//! calls only safe functions from this module.
//!
//! "All unsafe blocks are confined to this file" — carry
//! #[allow(unsafe_code)] so the crate-level #![deny(unsafe_code)] in
//! lib.rs stays in force everywhere else.
#![allow(unsafe_code)]
//
// SAFETY INVARIANT: All unsafe blocks are confined to this file.
// pre_exec runs after fork(2) and before execve(2) in the child.
// Errors bubble through a pre-fork pipe back to the parent; the
// child must NOT heap-allocate (malloc is not async-signal-safe
// after fork if another thread held the arena lock).
//
// Signal delivery via killpg(2) is idempotent.
//
// KNOWN RACE: Between setpgid(0,0) in the child's pre_exec and the
// parent reading child_pgid(), both the parent and child race to
// call setpgid. The parent's Command::new().process_group(0) is not
// available in std::process::Command. In practice, the pre_exec
// closure runs in the child before execve(2) returns in the parent,
// so the parent's kill -0 / pgid probe may briefly see the old pgid.
// Mitigation: shutdown_all() signals the pgid it read; if stale, the
// signal is delivered to the old group (harmless, likely empty). The
// child still receives SIGTERM via its own PR_SET_PDEATHSIG handler
// if the parent exits abnormally.

use anyhow::Result;
use std::num::NonZeroI32;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Stdio;
use tokio::process::{Child, Command};

/// Signal constants for process-group signalling.
///
/// Encapsulates the `libc::SIG*` raw constants so consumers never need
/// to depend on `libc` directly.
#[derive(Debug, Clone, Copy)]
pub enum Signal {
    Term,
    Kill,
    Stop,
    Cont,
}

impl Signal {
    fn as_raw(self) -> i32 {
        match self {
            Signal::Term => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
            Signal::Stop => libc::SIGSTOP,
            Signal::Cont => libc::SIGCONT,
        }
    }
}

/// A process-group id proven valid (non-zero) at the type level.
///
/// A child is the leader of its own group via `setpgid(0,0)`, so its pgid
/// equals its pid — always > 0 for a live process. Wrapping it in a
/// `NonZeroI32` makes "you cannot signal an unknown group" a compile-time
/// guarantee instead of a `if pgid > 0` check duplicated at every call site
/// (one of which, if forgotten, would `killpg(0, …)` and signal the
/// supervisor's *own* group — a self-inflicted outage).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pgid(NonZeroI32);

impl Pgid {
    /// The raw process-group id, guaranteed non-zero.
    pub fn get(self) -> i32 {
        self.0.get()
    }
}

/// Spawn a child in its own process group with PDEATHSIG set.
///
/// - `PR_SET_PDEATHSIG`: kernel delivers SIGTERM to child when parent dies
/// - `setpgid(0,0)`: child becomes leader of a new process group
///
/// If `pdeathsig_required` is true, a `prctl` failure (e.g. blocked by seccomp)
/// causes the child to abort before exec — the spawn returns an error. When
/// false, `PR_SET_PDEATHSIG` is best-effort: failure logs a warning but the
/// child proceeds.
///
/// Both operations are idempotent and cannot observe parent state.
///
/// # Parent-death detection: two-tier (pdeathsig + pidfd)
///
/// Two mechanisms coexist because they serve different roles:
///
/// | Mechanism | Kernel req | Race-free? | Purpose |
/// |-----------|-----------|------------|---------|
/// | `PR_SET_PDEATHSIG` | Linux ≥ 2.6 | No (TOCTOU: parent between fork and prctl) | **Immediate cleanup**: kernel delivers SIGTERM if the parent dies while the prctl is already set. No supervisor code required after spawn. |
/// | `PidFd` (`pidfd_open`) | Linux ≥ 5.3 | Yes (fd identifies the **exact** incarnation) | **Supervisor-managed liveness**: the supervisor polls the pidfd to know whether a child has exited without relying on the recyclable PID. Used in health-check and restart decision loops. |
///
/// The `pdeathsig` protects the "parent died before the supervisor could even
/// open the pidfd" window — the signal fires autonomously. The `pidfd` protects
/// the "PID was recycled between our probe and the action" window — the fd is
/// incarnation-stable. Together they eliminate the dead zone where neither alone
/// would suffice.
///
/// The `pdeathsig_required` flag controls whether failure to set the signal
/// aborts the spawn (set `true` for critical components, `false` for best-effort).
pub fn spawn_in_process_group(
    binary: &str,
    args: &[String],
    pdeathsig_required: bool,
    oom_score_adj: i32,
    rlimit_memory_bytes: Option<u64>,
    envs: &std::collections::HashMap<String, String>,
) -> Result<(Child, bool)> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // kill_on_drop is the safety net: if the supervisor crashes (panic,
    // SIGKILL, OOM) without explicitly terminating children, tokio sends
    // SIGKILL when the `Child` handle is dropped. This is intentionally
    // redundant with the managed terminate/kill paths in watchdog and
    // shutdown — the duplicate SIGKILL on an already-dead process is a
    // harmless no-op, and the guarantee that children don't outlive the
    // supervisor is worth the occasional double-kill in the logs.

    for (k, v) in envs {
        cmd.env(k, v);
    }
    if !envs.is_empty() {
        tracing::debug!(count = envs.len(), ?envs, "forwarding env vars to child");
    }

    // Resolve relative paths (e.g. model_path in launch configs) against the
    // workspace root so the pipeline works regardless of the caller's CWD.
    // Without this, `mana-launch` run from /tmp would resolve
    // "models/public/foo.onnx" to /tmp/models/... instead of $MANA_HOME/models/.
    if let Ok(home) = std::env::var("MANA_HOME") {
        cmd.current_dir(&home);
    }

    // Pipe to detect setrlimit rejection in the parent. The child writes
    // a single byte (0 = limit applied, errno otherwise) into the pipe
    // in pre_exec. The parent reads it after spawn().
    let check_rlimit = rlimit_memory_bytes.is_some();
    let rlimit_pipe = if check_rlimit {
        let mut fds = [0i32; 2];
        // SAFETY: pipe(2) creates two file descriptors. fds is a
        // stack-allocated [i32; 2] — safe to pass.
        #[allow(unsafe_code)]
        {
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                tracing::warn!("pipe(2) failed — rlimit check disabled for this spawn");
                None
            } else {
                Some((fds[0], fds[1])) // (read_fd, write_fd)
            }
        }
    } else {
        None
    };

    // SAFETY: pre_exec runs in the child between fork(2) and execve(2).
    // Only async-signal-safe operations are legal here — no malloc, no locks.
    // Both prctl(2) and setpgid(2) are async-signal-safe. Error construction
    // uses from_raw_os_error (stack-only i32, no heap allocation).
    #[allow(unsafe_code)]
    let child = unsafe {
        let oom_val = format!("{oom_score_adj}\n").into_bytes();
        let rlimit_write_fd = rlimit_pipe.map(|(_, w)| w);
        cmd.pre_exec(move || {
            let prctl_rc = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            if pdeathsig_required && prctl_rc != 0 {
                // SAFETY: from_raw_os_error stores an i32 on the stack — no
                // heap allocation, safe in the forked child.
                return Err(std::io::Error::from_raw_os_error(libc::EPERM));
            }
            // ADR-001 audit (Linux kernel): set the per-child virtual-memory
            // cap via setrlimit(RLIMIT_AS). A runaway component (e.g. inference
            // loading a corrupt model, unbounded decoder allocation) will hit the
            // cap and receive SIGSEGV from the kernel BEFORE the global OOM killer
            // fires. The global OOM killer is not deterministic — it may pick the
            // alarm-path supervisor or clinical engine instead of the offender.
            //
            // SAFETY: setrlimit(2) is async-signal-safe — legal in the forked
            // child between fork(2) and execve(2). Uses a stack-allocated repr(C)
            // struct (no heap allocation).
            if let Some(bytes) = rlimit_memory_bytes {
                let limit = libc::rlimit {
                    rlim_cur: bytes,
                    rlim_max: bytes,
                };
                let rc = libc::setrlimit(libc::RLIMIT_AS, &limit);
                if let Some(wfd) = rlimit_write_fd {
                    let result: u8 = if rc == 0 {
                        0
                    } else {
                        std::io::Error::last_os_error().raw_os_error().unwrap_or(1) as u8
                    };
                    libc::write(wfd, &result as *const u8 as *const libc::c_void, 1);
                    libc::close(wfd);
                }
            }
            if libc::setpgid(0, 0) != 0 {
                // SAFETY: last_os_error() reads errno via __errno_location()
                // and wraps it in an Os(code) repr — no heap allocation.
                return Err(std::io::Error::last_os_error());
            }
            // Set OOM score — done in the child so it affects only this
            // component, not the parent supervisor (which has its own).
            // Uses raw syscalls because pre_exec runs in a malloc-hostile
            // forked context; open(2) + write(2) + close(2) are signal-safe.
            {
                let path = b"/proc/self/oom_score_adj\0";
                let fd = libc::open(path.as_ptr() as *const libc::c_char, libc::O_WRONLY);
                if fd >= 0 {
                    libc::write(fd, oom_val.as_ptr() as *const libc::c_void, oom_val.len());
                    libc::close(fd);
                }
            }
            Ok(())
        })
        .spawn()?
    };

    let rlimit_ok = if let Some((rfd, wfd)) = rlimit_pipe {
        // Close the write end in the parent — the child closed its copy
        // in pre_exec (or the kernel closed it on exec).
        #[allow(unsafe_code)]
        unsafe {
            libc::close(wfd);
        }
        // Poll for the child's rlimit result byte. pre_exec runs before
        // exec, so the child should have already written by the time
        // spawn() returns. Use a short timeout as defensive fallback.
        #[allow(unsafe_code)]
        let ok = unsafe {
            let mut pfd = libc::pollfd {
                fd: rfd,
                events: libc::POLLIN,
                revents: 0,
            };
            if libc::poll(&mut pfd, 1, 200) > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let mut buf = [1u8; 1];
                libc::read(rfd, buf.as_mut_ptr() as *mut libc::c_void, 1) == 1 && buf[0] == 0
            } else {
                false
            }
        };
        #[allow(unsafe_code)]
        unsafe {
            libc::close(rfd);
        }
        ok
    } else {
        true
    };

    Ok((child, rlimit_ok))
}

/// The child's process-group id (its pid, since it leads its own group via
/// `setpgid(0,0)`). `None` if the child has already exited — `Child::id`
/// returns `None` once reaped, and there is nothing left to signal.
pub fn child_pgid(child: &Child) -> Option<Pgid> {
    let id = child.id()?;
    NonZeroI32::new(id as i32).map(Pgid)
}

/// Become a subreaper. When a child of a subreaper dies, the child's
/// descendants are reparented to this process instead of init. This
/// prevents orphan zombie accumulation across crash/restart cycles.
pub fn become_subreaper() -> Result<()> {
    // SAFETY: prctl(PR_SET_CHILD_SUBREAPER, 1) sets a per-process flag
    // on the calling thread. It has no side effects on other processes
    // and is idempotent (setting it twice is a no-op on Linux >= 3.4).
    #[allow(unsafe_code)]
    let rc = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

/// Send a signal to a process group, but first probe that the child
/// still exists via `kill(pid, 0)`. If the child has exited (ESRCH),
/// the signal is skipped — prevents signalling a recycled pid.
///
/// The [`Pgid`] argument is non-zero by construction, so there is no
/// `pgid > 0` guard to forget here — an invalid group simply cannot reach
/// `killpg`.
///
/// KNOWN TOCTOU: Between the `kill(pid,0)` probe and `killpg()`, the
/// kernel may recycle the PID. Mitigation: the recycled PID belongs
/// to a different process group (ours is set via setpgid in pre_exec),
/// so the killpg targets the stale-but-harmless pgid of the original
/// group — now empty — rather than the recycled process. In the
/// unlikely event of a pgid collision (two concurrent mana-launch
/// instances), the window closes before the kernel wraps the 22-bit
/// PID space (~4M PIDs at default pid_max).
///
/// When the caller has a [`PidFd`], prefer the pidfd-based liveness
/// check — it is fully race-free.  This function exists for shutdown
/// paths where the child handle has already been consumed.   
pub fn signal_process_group_safe(pgid: Pgid, child_pid: u32, signal: Signal) {
    // SAFETY: kill(pid, 0) is the null-signal probe — POSIX guarantees
    // it does not modify the target process, only checks existence and
    // permission. Returns 0 if the PID exists, -1 with ESRCH if not.
    #[allow(unsafe_code)]
    let alive = unsafe { libc::kill(child_pid as i32, 0) == 0 };
    if !alive {
        tracing::debug!(
            pid = child_pid,
            pgid = pgid.get(),
            "child already exited, skipping signal"
        );
        return;
    }
    // SAFETY: killpg(pgid, signal) sends to the entire process group. The
    // pgid is a `Pgid` — a pid obtained from setpgid(0,0) in the child's
    // pre_exec — so it belongs to our subreaper hierarchy. Signal delivery
    // is idempotent: signalling an already-dead group is a no-op (ESRCH).
    #[allow(unsafe_code)]
    unsafe {
        libc::killpg(pgid.get(), signal.as_raw())
    };
}

/// Reap orphaned grandchildren that were reparented to us via
/// `PR_SET_CHILD_SUBREAPER`, **without** stealing the exit status of the
/// children that `tokio::process` is waiting on. Call periodically from the
/// health-check loop.
///
/// This is the subtle part: the supervisor shares the process-wide SIGCHLD
/// with tokio's own reaper, which reaps each supervised `Child` by *specific*
/// pid. A blanket `waitpid(-1)` would race it — we could collect a supervised
/// child's zombie first, leaving tokio's `wait()`/`try_wait()` to fail with
/// `ECHILD`, the real exit status lost and the freed pid eligible for
/// recycling while tokio still thinks it owns it.
///
/// So we never blind-reap. We *peek* the next waitable child with
/// `WNOWAIT` (which leaves it reapable) and only actually reap it when
/// `is_managed` reports it is **not** one of tokio's. A managed pid at the
/// head stops the sweep: tokio reaps it on this same SIGCHLD, so any
/// grandchild queued behind it is collected on the next tick — bounded,
/// one-tick latency, never a stolen status.
///
/// Bounded at 64 iterations to prevent CPU spin if thousands of children
/// accumulate.
pub fn reap_orphans(is_managed: impl Fn(u32) -> bool) {
    for _ in 0..64 {
        // SAFETY: zero-initialise siginfo_t before waitid. With WNOHANG and no
        // waitable child, waitid returns 0 and leaves si_pid untouched, so we
        // must pre-zero it to detect "nothing waitable" (si_pid == 0).
        #[allow(unsafe_code)]
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };

        // SAFETY: waitid(P_ALL, …, WEXITED|WNOHANG|WNOWAIT) peeks an exited
        // child without reaping it (WNOWAIT). Non-blocking (WNOHANG). Writes
        // only into the stack-local `info`.
        #[allow(unsafe_code)]
        let rc = unsafe {
            libc::waitid(
                libc::P_ALL,
                0,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc != 0 {
            // -1: ECHILD (no children — normal for an idle supervisor) or
            // EINTR (signal). Either way nothing to peek right now.
            break;
        }

        // SAFETY: si_pid() reads the pid field of the siginfo union. After a
        // successful WEXITED waitid it is the initialised, valid field.
        #[allow(unsafe_code)]
        let pid: i32 = unsafe { info.si_pid() };
        if pid == 0 {
            // No child currently in a waitable state.
            break;
        }
        if is_managed(pid as u32) {
            // tokio owns this one — leave the zombie for tokio's reaper.
            // WNOWAIT didn't consume it, so we can't advance past it here;
            // stop and let the next tick (after tokio reaps it) continue.
            break;
        }

        // Not tokio's — reap it for real now that we know it is safe.
        let mut status: i32 = 0;
        // SAFETY: waitpid(pid, …, WNOHANG) reaps the specific peeked orphan.
        #[allow(unsafe_code)]
        let reaped = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if reaped > 0 {
            tracing::debug!(pid = reaped, status, "reaped orphan grandchild");
        } else {
            // Lost the race to reap it (already gone) — move on.
            break;
        }
    }
}

// ── pidfd (Linux ≥ 5.3) — race-free process-liveness check ─────
//
// A bare PID is recyclable: between `kill(pid,0)` → "dead" and
// `cleanup_dead_nodes()`, the kernel may reuse the same PID for an
// unrelated process.  A pidfd (obtained via `pidfd_open(2)`) is a
// stable handle that refers to the **exact** process incarnation
// alive at open time — even after PID recycling, the fd only signals
// exit for the original process.  This eliminates the TOCTOU window
// that the supervisor's SHM-segment cleanup currently papers over
// with `kill -0` probes.

/// A stable, race-free reference to a specific spawned process.
///
/// Internally an `OwnedFd` wrapping the file descriptor from
/// [`pidfd_open(2)`](https://man7.org/linux/man-pages/man2/pidfd_open.2.html).
/// `Drop` closes the fd.
pub struct PidFd(OwnedFd);

impl PidFd {
    /// Open a pidfd for `pid`.  Returns `None` when the process has
    /// already exited (`ESRCH`) or the kernel predates 5.3 (`ENOSYS`).
    /// The fd is opened with `PIDFD_NONBLOCK` — `poll` semantics are
    /// used instead of blocking reads.
    pub fn open(pid: u32) -> Option<Self> {
        // SAFETY: pidfd_open is a pure syscall — no side effects beyond
        // allocating a file descriptor.  We own the returned fd.
        #[allow(unsafe_code)]
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as i32, 0u32) };
        if fd < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::ESRCH {
                tracing::debug!(pid, "pidfd_open: process already exited");
            } else if err == libc::ENOSYS {
                tracing::warn!("pidfd_open not available (kernel < 5.3) — fallback to PID probe");
            } else {
                tracing::warn!(pid, err, "pidfd_open failed");
            }
            return None;
        }
        // SAFETY: fd is a valid file descriptor returned by pidfd_open.
        #[allow(unsafe_code)]
        let owned = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        Some(Self(owned))
    }

    /// Returns `true` when the target process has exited.
    ///
    /// Uses `poll(POLLIN)` — the pidfd becomes readable exactly once,
    /// when the process exits.  After that, the fd stays readable
    /// forever, so this is an idempotent probe (safe to call after the
    /// child has already been reaped).
    pub fn is_dead(&self) -> bool {
        let mut pfd = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll(2) with a stack-allocated pollfd — no heap, no
        // side effects.  Timeout 0: non-blocking, returns immediately.
        #[allow(unsafe_code)]
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        rc == 1 && (pfd.revents & libc::POLLIN) != 0
    }
}
