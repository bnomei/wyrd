//! # D02: Checkpoints and authored starting state
//!
//! Take a checkpoint after the host applies the outbox and before the next
//! frame begins. Restoring the graph recovers the gate flag but leaves the
//! outbox empty. The game saves and restores its own world state separately.
//!
//! ```
//! use wyrd::{
//!     weave, BindOpts, FlagPriority, HostTime, KnotKind, Runtime, RuntimePreset,
//!     RuntimePresetEntry, RuntimeStateEntry, SignalDomain, ONE,
//! };
//!
//! let weave = weave! {
//!     id: "checkpoint-example";
//!     knots {
//!         open = KnotKind::signal_in(SignalDomain::Bool);
//!         gate = KnotKind::flag(FlagPriority::SetWins, false);
//!         count = KnotKind::counter();
//!         gate_out = KnotKind::signal_out("gate.open", SignalDomain::Bool);
//!     }
//!     threads {
//!         open.out -> gate.set;
//!         open.out -> count.inc;
//!         gate.out -> gate_out.in;
//!     }
//! }?;
//!
//! let mut runtime = Runtime::bind(weave.clone(), BindOpts::default())?;
//! let open = runtime.required_sense("open")?;
//! runtime.begin_frame(HostTime { tick: 42 });
//! runtime.port_writer().set_sense(open, ONE)?;
//! runtime.loom();
//! // The game applies `runtime.outbox()` here. Checkpoint only after that
//! // host work has completed and before the next `begin_frame`.
//! let checkpoint = runtime.snapshot();
//!
//! let restored = Runtime::bind_restored(weave.clone(), BindOpts::default(), &checkpoint)?;
//! let gate = restored.required_output("gate.open")?;
//! assert_eq!(restored.signal(gate)?, ONE);
//! assert!(restored.outbox().signals().is_empty());
//! assert_eq!(restored.snapshot(), checkpoint);
//!
//! let mut preset = RuntimePreset::new();
//! preset.push(RuntimePresetEntry::Flag { knot: "gate".into(), value: true });
//! preset.push(RuntimePresetEntry::Counter { knot: "count".into(), value: 3 });
//! let authored_start = Runtime::bind_with_preset(weave, BindOpts::default(), &preset)?;
//! // Audit the preset once, before the first settle.
//! assert!(authored_start.inspect_state().entries.iter().any(
//!     |entry| matches!(entry, RuntimeStateEntry::Counter { knot, value: 3 } if knot == "count")
//! ));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A checkpoint resumes a run. A preset starts a new one with chosen values,
//! here an open gate and a count of three. Presets cannot set delay buffers,
//! timer cursors, edge history, or RNG stream positions.
//! For repeated reads, select `count(count) -> total;` in a [`view!`](crate::view)
//! instead of building a diagnostic report every frame.
//!
//! Next: enable `declarations` for Tier E, or return to the [`examples`](crate::examples) index.
#![cfg_attr(
    feature = "declarations",
    doc = "Start with [E01: Dispatch a rescue crew](crate::examples::tier_e::e01_rescue_dispatch)."
)]
