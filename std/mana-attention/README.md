# mana-attention — MRP degenerado v1

Traduce estado clínico → set activo de perceptores con tabla TOML, reconcilia
deseado vs observado (CtlReply/Pulse), y emite CtlCommand ACTIVATE/DEACTIVATE
warm. No sabe de procesos ni pid ni launch.

## Arquitectura (ADR-016 D2/D3)

```
brain ──(ClinicalState)──► mana-attention ──(CtlCommand)──► perceptores
                              ↑                                 │
                              └──(CtlReply/Pulse observe)──────┘
```

## API pública

La API se divide en dos capas: **algoritmo** (sin infraestructura, testeable en
unit) y **wiring** (IO boundary — el host/binario llama a estas para conectar
el bus).

### Capa de algoritmo (zero infra)

| Símbolo | Rol |
|---------|-----|
| `AttentionPolicy` | Tabla TOML: ClinicalState → set de perceptores + grace_secs + fail_mode |
| `AttentionEngine` | Motor: `compute_desired()`, `reconcile_delta()`, `reconcile_with_hysteresis()`, `tick()` |
| `TickResult` | Salida del tick: to_activate, to_deactivate, committed, current_desired |
| `parse_policy_toml()` | Parsear `[policy]` TOML → `AttentionPolicy` |
| `default_cadence_ms()` | Cadencia por defecto (1000 ms) |
| `FailMode` | Estrategia ante ClinicalState ausente (hoy solo `AllOn`) |

### Capa de wiring (IO boundary — el host conecta el bus acá)

Estos métodos del `AttentionEngine` no son necesarios para entender el
algoritmo; los usa el binario `mana-attention` para drenar topics del bus:

| Método | Conexión |
|--------|----------|
| `update_clinical_state(disc)` | Recibe `ClinicalStateV1` decodificado |
| `observe_pulse(snapshot)` | Recibe `PulseSnapshotV1` |
| `prune_stale_pulse(ms)` | Limpia perceptores sin pulso |
| `seed_assumed_from_pulse()` | Arranque frío: evita ráfaga ACTIVATE post-restart (D-027) |
| `enqueue_command()` / `confirm_command()` / `process_reply()` / `check_timeouts()` | Cola de CtlCommand → CtlReply |

### Contadores Pulse

| Nombre | Significado |
|--------|-------------|
| `attention.reconcile_ticks` | Ticks totales del loop |
| `attention.state_stale` | Ticks con ClinicalState vencido (warning power-of-two) |
| `attention.diverge_ticks` | Ticks donde se emitieron comandos (warning power-of-two, converge a 0) |
| `attention.commands_sent` / `.dropped` / `.timeouts` | Salud de la cola de comandos |
| `attention.replies_ack` / `.replies_fail` | Salud de las respuestas |

## Política TOML

```toml
[policy]
idle = ["occupancy", "pose", "edge", "exit", "head-edge"]
monitoring = ["occupancy", "pose", "edge", "exit", "head-edge"]
exit_attempt = ["occupancy", "pose", "edge", "exit", "head-edge"]
empty = ["occupancy"]

grace_secs = 10
fail_mode = "all-on"
```

La invariante D6 se chequea estáticamente en `mana-launch --check`:
> Ningún ClinicalState puede tener un set activo vacío. Nunca apagás el sentido que te despierta.

## Anti-flapping (C2.3)

`grace_secs` es histéresis pura: el set deseado debe permanecer estable ese tiempo
antes de emitir comandos. Grace gatea **cambios** del set deseado, nunca
**reparación**: un perceptor muerto se re-activa en cada tick, no una vez por
grace. Default 10 s.

## Fail-open all-on (C2.4)

ClinicalState ausente, stale (TTL expirado) o no mapeado → todos los perceptores
activos. El cerebro caído prende todo, nunca apaga.

## D-027: `assumed_active` (no confla ready con activado)

El engine trackea el modo de activación vía ACKs de CtlReply, no vía Pulse
(liveness). Un perceptor warm-deactivated que pulsa Ready no genera
DEACTIVATE infinito. En arranque frío, `seed_assumed_from_pulse()` siembra
el set desde el Pulse observado para evitar ráfaga de ACTIVATE.

## Quick start

```toml
[dependencies]
mana-attention = { workspace = true }
```

```rust
use mana_attention::{AttentionEngine, AttentionPolicy, parse_policy_toml, default_cadence_ms};

let policy = parse_policy_toml(include_str!("attention.toml"))?;
let mut engine = AttentionEngine::new(policy);

// alimentar estado clínico
engine.update_clinical_state(Some(ClinicalState::Monitoring as u8));

// correr un tick de reconcile
let result = engine.tick();
for target in &result.to_activate {
    // publicar CtlCommand::ACTIVATE en el bus
}
```

Ver `examples/reconcile.rs` para un demo sintético sin bus.
