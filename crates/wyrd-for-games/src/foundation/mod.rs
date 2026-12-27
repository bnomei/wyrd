//! Signal encoding, graph indices and the [`KnotKind`] port catalog shared
//! by authoring, validation and execution.
//!
//! Select exactly one wire representation: `signal-f32` or `signal-i32`.

pub(crate) mod ids;
pub(crate) mod kind;
pub(crate) mod ports;
pub(crate) mod signal;

pub use ids::{HostTime, KnotId, PortSlot, Seed, ThreadId};
pub use kind::{CalcOp, CompareOp, FlagPriority, KnotKind, NumericPath, SignalDomain, TimerMode};
pub use ports::{port_domain, port_slot, ports_of, PortDir, PortDomain, PortInfo};
pub use signal::{from_bool, from_count, from_level, is_truthy, Signal, ONE, ZERO};

/// Arithmetic on raw [`Signal`] values, without a graph domain.
///
/// On `signal-i32`, multiplication and division assume Q16 levels, not
/// unscaled counts. Use [`KnotKind::Calc`] for domain-aware graph arithmetic.
pub mod signal_ops {
    pub use super::signal::{div, mul, sat_add, sat_sub};
}
