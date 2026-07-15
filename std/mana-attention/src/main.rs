//! mana-attention host — cierra el loop ClinicalState → reconcile → CtlCommand.
//!
//! ADR-016 D2/D3: MRP degenerado v1. Lee ClinicalState (keep-last), observa
//! Pulse de todos los perceptores, reconcilia deseado vs observado vía
//! `assumed_active` (D-027), y emite ACTIVATE/DEACTIVATE warm.
//!
//! Uso: mana-attention --config attention.toml --prefix visiona/room-1

#![forbid(unsafe_code)]

use anyhow::Context;
use mana_attention::{default_cadence_ms, parse_policy_toml, AttentionEngine};
use mana_bus::{SlicePublisher, SliceSubscriber};
use mana_types::alarm::{code as alarm_code, AlarmSeverity, AlarmV1};
use mana_types::clinical_state::ClinicalStateV1;
use mana_types::ctl::{CtlCommandV1, CtlReplyV1};
use mana_types::pulse::PulseSnapshotV1;
use std::time::Duration;

const MAX_PULSE_DRAIN: usize = 128;
const MAX_REPLY_DRAIN: usize = 16;
/// Default persistent-divergence escalation threshold (D4: physical ms).
/// Overridable via `divergence_alarm_ms` in the attention TOML; 0 disables.
const DEFAULT_DIVERGENCE_ALARM_MS: u64 = 30_000;

/// Alarm episode state: one alarm per divergence episode, reset on
/// convergence (SCADA: alarm on the condition's edge, not its level).
struct AlarmState {
    episode_alarmed: bool,
    sequence: u64,
}

fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt::try_init();

    let mut config_path: Option<String> = None;
    let mut prefix: Option<String> = None;
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                i += 1;
                if i >= args.len() {
                    anyhow::bail!("--config requires a file path");
                }
                config_path = Some(args[i].clone());
            }
            "--prefix" => {
                i += 1;
                if i >= args.len() {
                    anyhow::bail!("--prefix requires a namespace (e.g. visiona/room-1)");
                }
                prefix = Some(args[i].clone());
            }
            other => {
                anyhow::bail!(
                    "unknown argument '{other}' — usage: mana-attention --config <path> --prefix <prefix>"
                );
            }
        }
        i += 1;
    }
    let config_path =
        config_path.context("usage: mana-attention --config <path> --prefix <prefix>")?;
    let prefix = prefix.context("usage: mana-attention --config <path> --prefix <prefix>")?;

    let toml_str =
        std::fs::read_to_string(&config_path).context("failed to read attention config")?;
    let policy = parse_policy_toml(&toml_str).context("failed to parse attention policy TOML")?;

    // Pulse MUST init before constructing the engine: counters registered
    // pre-init are detached handles that never reach /Pulse (see
    // mana-pulse registry contract) — every attention.* counter would be
    // silently dead in production.
    let pulse_service = format!("{prefix}/Pulse");
    let _pulse = mana_pulse::init(env!("CARGO_PKG_NAME"), &pulse_service);

    let cadence_ms = policy.cadence_ms.unwrap_or_else(default_cadence_ms);
    let state_ttl_ms = policy.state_ttl_ms;
    let command_timeout_ms = policy.command_timeout_ms;
    let divergence_alarm_ms = policy
        .divergence_alarm_ms
        .unwrap_or(DEFAULT_DIVERGENCE_ALARM_MS);
    let mut engine = AttentionEngine::new(policy);
    engine.set_cadence_ms(cadence_ms);
    if let Some(ms) = state_ttl_ms {
        engine.set_state_ttl_ms(ms);
    }
    if let Some(ms) = command_timeout_ms {
        engine.set_command_timeout_ms(ms);
    }

    let node = mana_bus::current_node();

    let cs_topic = format!("{prefix}/ClinicalState");
    let pulse_topic = format!("{prefix}/Pulse");
    let reply_topic = format!("{prefix}/CtlReply");
    let cmd_topic = format!("{prefix}/CtlCommand");

    let cs_sub = SliceSubscriber::for_type::<ClinicalStateV1>(node, &cs_topic)
        .context("subscribe ClinicalState")?;
    let pulse_sub = SliceSubscriber::for_type::<PulseSnapshotV1>(node, &pulse_topic)
        .context("subscribe Pulse")?;
    let reply_sub = SliceSubscriber::for_type::<CtlReplyV1>(node, &reply_topic)
        .context("subscribe CtlReply")?;
    let cmd_pub = SlicePublisher::new_with_qos(
        node,
        &cmd_topic,
        std::mem::align_of::<CtlCommandV1>(),
        Some(std::mem::size_of::<CtlCommandV1>()),
        Default::default(),
    )
    .context("publish CtlCommand")?;
    let status_topic = format!("{prefix}/AttentionStatus");
    let status_pub = SlicePublisher::new_with_qos(
        node,
        &status_topic,
        std::mem::align_of::<mana_types::attention::AttentionStatusV1>(),
        Some(std::mem::size_of::<mana_types::attention::AttentionStatusV1>()),
        Default::default(),
    )
    .context("publish AttentionStatus")?;
    let alarm_topic = format!("{prefix}/Alarm");
    let alarm_pub = SlicePublisher::new_with_qos(
        node,
        &alarm_topic,
        std::mem::align_of::<AlarmV1>(),
        Some(std::mem::size_of::<AlarmV1>()),
        Default::default(),
    )
    .context("publish Alarm")?;
    let mut alarm_state = AlarmState {
        episode_alarmed: false,
        sequence: 0,
    };

    tracing::info!(%prefix, cadence_ms, divergence_alarm_ms, "mana-attention started");

    loop {
        if mana_pulse::is_shutdown_requested() {
            tracing::info!("shutdown requested — exiting");
            break;
        }

        let tick_start = std::time::Instant::now();
        let mut tick = mana_pulse::Tick::begin();

        drain_clinical_state(&cs_sub, &mut engine);
        drain_all_pulse(&pulse_sub, &mut engine);
        drain_replies(&reply_sub, &mut engine);
        engine.check_timeouts();
        engine.prune_stale_pulse(cadence_ms * 5);

        let result = engine.tick();
        publish_commands(&cmd_pub, &mut engine, &result);

        let status = engine.status(mana_types::now_ns());
        if let Err(e) = publish_pod(&status_pub, &status) {
            tracing::warn!(error = %e, "failed to publish AttentionStatus");
        }
        maybe_alarm_divergence(&alarm_pub, &engine, divergence_alarm_ms, &mut alarm_state);

        tick.produced();
        drop(tick);

        let elapsed_ms = tick_start.elapsed().as_millis() as u64;
        if elapsed_ms < cadence_ms {
            std::thread::sleep(Duration::from_millis(cadence_ms - elapsed_ms));
        }
    }

    Ok(())
}

fn drain_clinical_state(sub: &SliceSubscriber, engine: &mut AttentionEngine) {
    match sub.receive_latest() {
        Ok(Some(sample)) => match ClinicalStateV1::decode_state(sample.payload()) {
            Some(state) => {
                engine.update_clinical_state(Some(state as u8));
            }
            None => {
                tracing::warn!(
                    len = sample.payload().len(),
                    "ClinicalState decode failed — schema mismatch or corrupt payload"
                );
            }
        },
        Ok(None) => {
            // Quiet tick — no new sample. The engine's internal TTL handles
            // staleness; do NOT overwrite last_state with None (same bug
            // RC2-01 found in the gate: absence of a fresh sample is not
            // absence of state).
        }
        Err(e) => {
            tracing::warn!(error = %e, "ClinicalState receive error");
            engine.update_clinical_state(None);
        }
    }
}

fn drain_all_pulse(sub: &SliceSubscriber, engine: &mut AttentionEngine) {
    for _ in 0..MAX_PULSE_DRAIN {
        let sample = match sub.receive() {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "Pulse receive error");
                break;
            }
        };
        match bytemuck::try_from_bytes::<PulseSnapshotV1>(sample.payload()) {
            Ok(snapshot) => {
                // Attention publishes its own heartbeat on the same
                // {prefix}/Pulse service it drains — skip the echo so it
                // never enters `observed` as a fake perceptor.
                if mana_utils::source_id_to_str(&snapshot.source_id) == env!("CARGO_PKG_NAME") {
                    continue;
                }
                engine.observe_pulse(snapshot);
            }
            Err(e) => {
                tracing::warn!(error = %e, "Pulse decode error");
            }
        }
    }
}

fn drain_replies(sub: &SliceSubscriber, engine: &mut AttentionEngine) {
    for _ in 0..MAX_REPLY_DRAIN {
        let sample = match sub.receive() {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "CtlReply receive error");
                break;
            }
        };
        match bytemuck::try_from_bytes::<CtlReplyV1>(sample.payload()) {
            Ok(reply) => {
                let target = engine.process_reply(reply);
                if let Some(name) = target {
                    tracing::debug!(target = %name, "CtlReply processed");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "CtlReply decode error");
            }
        }
    }
}

fn publish_commands(
    pub_: &SlicePublisher,
    engine: &mut AttentionEngine,
    result: &mana_attention::TickResult,
) {
    let batches = [
        (&result.to_activate, CtlCommandV1::ACTIVATE, "ACTIVATE"),
        (
            &result.to_deactivate,
            CtlCommandV1::DEACTIVATE,
            "DEACTIVATE",
        ),
    ];
    for (targets, command, label) in batches {
        for target in targets {
            if let Some(prepared) = engine.enqueue_command(target, command) {
                match publish_pod(pub_, prepared.wire()) {
                    Ok(()) => engine.confirm_command(prepared),
                    Err(e) => {
                        // Dropping the token un-tracks the command; the next
                        // reconcile tick re-emits it.
                        tracing::warn!(%target, error = %e, "failed to publish {label}");
                    }
                }
            }
        }
    }
}

fn publish_pod<T: bytemuck::Pod>(pub_: &SlicePublisher, value: &T) -> anyhow::Result<()> {
    let len = std::mem::size_of::<T>();
    let mut sample = pub_.loan_slice(len).context("loan slice")?;
    sample
        .payload_mut()
        .copy_from_slice(bytemuck::bytes_of(value));
    sample.send().context("send")?;
    Ok(())
}

/// SCADA escalation: one Alarm per divergence episode, on the edge where
/// `diverging_for_ms` crosses the threshold. Convergence re-arms it. The
/// power-of-two warn in the engine keeps logging; this is the wire that
/// reaches a human.
fn maybe_alarm_divergence(
    pub_: &SlicePublisher,
    engine: &AttentionEngine,
    threshold_ms: u64,
    state: &mut AlarmState,
) {
    if threshold_ms == 0 {
        return; // explicitly disabled in config
    }
    match engine.diverging_for_ms() {
        Some(ms) if ms >= threshold_ms => {
            if state.episode_alarmed {
                return;
            }
            state.episode_alarmed = true;
            let alarm = AlarmV1::new(
                state.sequence,
                env!("CARGO_PKG_NAME"),
                AlarmSeverity::Warning,
                alarm_code::ATTENTION_DIVERGENCE,
                &format!(
                    "attention diverging for {}s — desired set not converging \
                     (perceptor ACKs missing or actuator down); monitoring may be \
                     running wider or narrower than policy",
                    ms / 1000
                ),
            );
            state.sequence += 1;
            if let Err(e) = publish_pod(pub_, &alarm) {
                tracing::error!(error = %e, "failed to publish divergence alarm");
            } else {
                tracing::warn!(
                    diverging_ms = ms,
                    threshold_ms,
                    "attention divergence alarm published"
                );
            }
        }
        Some(_) => {}
        None => {
            state.episode_alarmed = false;
        }
    }
}
