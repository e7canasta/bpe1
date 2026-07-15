//! mana-component/src/graceful_shutdown.rs — SIGTERM/SIGINT handler
//!
//! Installs signal handlers that call `mana_pulse::shutdown()` on
//! SIGTERM and SIGINT. The `run()` loop checks this flag each iteration
//! and exits gracefully: enter_safe_state() → shutdown() → return.
//!
//! This module gates on `cfg(unix)` — on non-Unix platforms,
//! `install_handlers()` is a no-op and `run()` never receives the
//! shutdown signal. The supervisor's SIGKILL still works everywhere.
//!
//! RECONFIGURE and SNAPSHOT are handled through the iceoryx2 control
//! plane (/CtlCommand) — no POSIX signals involved. Each component's
//! ctl thread subscribes to the topic and sets the atomic request flags.

#[cfg(unix)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    static INSTALLED: AtomicBool = AtomicBool::new(false);

    extern "C" fn handle_signal(
        _signum: i32,
        _info: *mut libc::siginfo_t,
        _ctx: *mut libc::c_void,
    ) {
        // SAFETY: this is a signal handler — we can only call
        // async-signal-safe functions. `AtomicBool::store` is
        // lock-free and safe to call from a signal handler.
        mana_pulse::shutdown();
    }

    /// Install SIGTERM and SIGINT handlers. Idempotent — second call is a no-op.
    ///
    /// On signal reception, the handler calls [`mana_pulse::shutdown()`],
    /// which sets the SHUTDOWN flag. The [`super::run`] loop checks this flag
    /// each iteration and exits gracefully.
    ///
    /// Called automatically by [`super::run`] — manual call is only needed
    /// for standalone components (not using the `ManaComponent` trait).
    pub fn install_handlers() {
        if INSTALLED.swap(true, Ordering::AcqRel) {
            return;
        }
        // SAFETY: sigaction is async-signal-safe. The handlers only call
        // mana_pulse::shutdown() which sets an AtomicBool.
        // Handlers accept the full sa_sigaction signature (fn(i32, *mut siginfo_t, *mut c_void))
        // to match SA_SIGINFO contract — correct on all architectures, not just x86-64.
        #[allow(unsafe_code)]
        unsafe {
            // SAFETY: MaybeUninit::zeroed() produces a valid bit-pattern for
            // libc::sigaction on Linux (x86-64, aarch64).  std::mem::zeroed()
            // was the old approach but is technically UB per POSIX — sigaction
            // contains function pointers and zeroed isn't a guaranteed valid
            // representation.  Zeroed is the kernel's documented default state
            // before sigaction() is called, and we immediately pass &act to
            // sigaction() which overwrites irrelevant fields.
            let mut act: libc::sigaction = std::mem::MaybeUninit::zeroed().assume_init();
            act.sa_sigaction = handle_signal
                as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void)
                as usize;
            act.sa_flags = libc::SA_SIGINFO;
            libc::sigaction(libc::SIGTERM, &act, std::ptr::null_mut());
            libc::sigaction(libc::SIGINT, &act, std::ptr::null_mut());
        }
        tracing::info!("installed SIGTERM/SIGINT handlers — graceful shutdown enabled");
    }
}

#[cfg(not(unix))]
mod imp {
    /// No-op on non-Unix platforms.
    pub fn install_handlers() {}
}

pub use imp::install_handlers;
