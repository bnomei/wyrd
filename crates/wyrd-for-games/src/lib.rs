//! Engine-neutral signal-graph game logic for Wyrd.
//!
//! Author an immutable [`Weave`] and bind it to a [`Runtime`]. Each call to
//! [`Runtime::loom`] advances the graph once, even at the same host tick.
//! [`tick_once`] combines host sampling, one settle and output application.
//!
//! Use [`weave!`] for a complete graph or [`pattern!`] for a reusable fragment.
//! Enable `declarations` for named modules with typed inputs and outputs. Bind
//! once and call `eval` for each independent candidate, or choose `mode: persistent;`
//! to carry state across frames. A `view` block selects state and signal levels
//! without advancing the graph. For graphs built with [`Weave::compose`] or
//! loaded from data, declare a separate `view!` and bind it to the compiled plan.
//!
//! The crate root re-exports common types from [`core`], [`graph`] and
//! [`runtime`]. The implementation modules are private:
//!
//! ```compile_fail
//! use wyrd::runtime_impl::Runtime;
//! ```
//!
//! ```compile_fail
//! use wyrd::authoring::WeaveBuilder;
//! ```
//!
//! Start with the ordered, executable [`examples`], beginning at
//! [`examples::tier_a::a01_hello_invert`].

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;
extern crate no_std_compat as std;

#[cfg(feature = "declarations")]
#[doc(hidden)]
pub use wyrd_for_games_macros::__declare;

#[cfg(not(feature = "declarations"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __declare {
    ($($input:tt)*) => {
        compile_error!(
            "named weave!, pattern! and view! modules require the `declarations` feature"
        );
    };
}

/// Exported macros resolve engine types and allocation helpers here, even
/// with a renamed dependency or a `no_std` caller. Not for handwritten code.
#[doc(hidden)]
pub mod __private {
    pub use crate as api;
    #[cfg(feature = "declarations")]
    pub use crate::runtime_impl::runtime_state::view::{Selector, ViewLayout};
    #[cfg(feature = "declarations")]
    pub use crate::runtime_impl::{Evaluation, SenseBlock};
    pub use crate::std::string::String;
    pub use crate::std::vec::Vec;
    pub use alloc::format;
}

mod authoring;
mod foundation;
mod runtime_impl;

pub mod examples;

pub mod core {
    //! Shared signal, id, port, and knot-catalog vocabulary.
    //!
    //! This layer exposes types and helpers only — no weave authoring, bind, or
    //! settle. Pick exactly one compile-time numeric path (`signal-f32` or
    //! `signal-i32`) before building graphs or runtimes.

    pub use crate::foundation::signal_ops;
    pub use crate::foundation::{
        from_bool, from_count, from_level, is_truthy, port_domain, port_slot, ports_of, CalcOp,
        CompareOp, FlagPriority, HostTime, KnotId, KnotKind, NumericPath, PortDir, PortDomain,
        PortInfo, PortSlot, Seed, Signal, SignalDomain, ThreadId, TimerMode, ONE, ZERO,
    };
}

pub mod graph {
    //! Weave authoring, validation, patterns, and serialization codecs.
    //!
    //! Building a [`Weave`] or decoding it with `serde-ron` or `serde-json`
    //! checks graph structure. [`crate::Runtime::bind`] enforces the host's
    //! budget. Use [`validate_report`] to check limits and collect warnings
    //! without binding.

    #[cfg(feature = "serde-json")]
    pub use crate::authoring::{from_json, to_json, JsonCodecError};
    #[cfg(feature = "serde-ron")]
    pub use crate::authoring::{from_ron, to_ron, RonCodecError};
    pub use crate::authoring::{
        slot_of, validate, validate_report, Bool, BoolWire, Budget, BudgetWarning, BuildError,
        ComposeError, Composer, Count, CountWire, InputPort, KnotDef, KnotHandle, Level, LevelWire,
        MatchWires, NumericWireDomain, OutputPort, Pattern, PatternDef, PatternExportDef,
        PatternInstance, PortRefDef, ResolvedPortDomains, ThreadDef, ThresholdWires,
        ValidateReport, ValidationError, Weave, WeaveBuilder, WeaveDef, Wire, WireDomain,
    };
    pub use crate::runtime_impl::{
        EmitCommandManifest, RecipeManifest, SignalInManifest, SignalOutManifest,
    };
    /// JSON Schema traits and macros for recipe tooling.
    ///
    /// The `schema` feature also enables `std` and `serde`.
    #[cfg(feature = "schema")]
    pub use schemars::{schema_for, JsonSchema};
}

pub mod runtime {
    //! Runtime binding, host integration, and output collection.
    //!
    //! Resolve names once per [`Runtime`] and reuse the handles across frames.
    //! [`Runtime::restore`] preserves them; a new instance of the same
    //! [`CompiledWeave`] needs its own handles. Declared view readers can be
    //! shared by all instances of a plan, including its clones.

    #[cfg(feature = "declarations")]
    pub use crate::runtime_impl::runtime_state::view::{DelayQueue, Edges, Queues, ViewError};
    pub use crate::runtime_impl::{
        append_commands, outbox_to_commands, tick_once, BindError, BindOpts, BindRestoreError,
        CmdId, CompileOpts, CompiledWeave, Emit, HandleError, Host, HostCommand, HostPathId,
        KnotHandle, NullHost, Outbox, OutputHandle, PortWriter, PresetError, Recipe,
        RecipeEndpoint, RecipeError, RecipeInstance, RecipeResolveError, RestoreError, Runtime,
        RuntimePreset, RuntimePresetEntry, RuntimeState, RuntimeStateEntry, RuntimeStateReport,
        Scenario, ScenarioError, ScriptedHost, SenseId, SignalOutSample, StateRef,
        RUNTIME_STATE_FORMAT_VERSION,
    };
}

pub use foundation::signal_ops;
pub use foundation::{
    from_bool, from_count, from_level, is_truthy, port_domain, port_slot, ports_of, CalcOp,
    CompareOp, FlagPriority, HostTime, KnotId, KnotKind, NumericPath, PortDir, PortDomain,
    PortInfo, PortSlot, Seed, Signal, SignalDomain, ThreadId, TimerMode, ONE, ZERO,
};

pub use authoring::{
    slot_of, validate, validate_report, Bool, BoolWire, Budget, BudgetWarning, BuildError,
    ComposeError, Composer, Count, CountWire, InputPort, KnotDef, Level, LevelWire, MatchWires,
    NumericWireDomain, OutputPort, Pattern, PatternDef, PatternExportDef, PatternInstance,
    PortRefDef, ResolvedPortDomains, ThreadDef, ThresholdWires, ValidateReport, ValidationError,
    Weave, WeaveBuilder, WeaveDef, Wire, WireDomain,
};

/// JSON Schema traits and macros for serializable graph and recipe types.
/// Enable the opt-in `schema` feature before importing these exports.
#[cfg(feature = "schema")]
pub use schemars::{schema_for, JsonSchema};

#[cfg(feature = "serde-ron")]
pub use authoring::{from_ron, to_ron, RonCodecError};
#[cfg(feature = "serde-ron")]
pub use runtime_impl::{runtime_state_from_ron, runtime_state_to_ron, RuntimeStateRonCodecError};

#[cfg(feature = "serde-json")]
pub use authoring::{from_json, to_json, JsonCodecError};
#[cfg(feature = "serde-json")]
pub use runtime_impl::{
    runtime_state_from_json, runtime_state_to_json, RuntimeStateJsonCodecError,
};

#[cfg(feature = "declarations")]
pub use runtime::{DelayQueue, Edges, Queues, ViewError};

pub use runtime_impl::{
    append_commands, outbox_to_commands, tick_once, BindError, BindOpts, BindRestoreError, CmdId,
    CompileOpts, CompiledWeave, Emit, EmitCommandManifest, HandleError, Host, HostCommand,
    HostPathId, NullHost, Outbox, OutputHandle, PortWriter, PresetError, Recipe, RecipeEndpoint,
    RecipeError, RecipeInstance, RecipeManifest, RecipeResolveError, RestoreError, Runtime,
    RuntimePreset, RuntimePresetEntry, RuntimeState, RuntimeStateEntry, RuntimeStateReport,
    Scenario, ScenarioError, ScriptedHost, SenseId, SignalInManifest, SignalOutManifest,
    SignalOutSample, StateRef, RUNTIME_STATE_FORMAT_VERSION,
};
