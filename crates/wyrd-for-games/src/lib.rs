//! Engine-neutral signal-graph game logic for Wyrd.
//!
//! Author an immutable [`Weave`], bind it to dense ids with [`Runtime`], then
//! sample host senses and settle it once per frame. Use [`core`], [`graph`],
//! and [`runtime`] when an explicit layer namespace is clearer.
//!
//! Use [`weave!`] for a complete graph or [`pattern!`] for a reusable fragment.
//! Enable `declarations` for named modules with typed inputs and outputs. Bind
//! once and call `eval` for each independent candidate, or choose `mode: persistent;`
//! to carry state across frames. Use [`Weave::compose`] when host data determines
//! the graph's shape at run time.
//!
//! The crate root re-exports the common authoring and runtime vocabulary. The
//! layer modules provide the same contracts grouped by intent. Implementation
//! modules stay private so downstream code cannot depend on bind tables or
//! runtime storage details:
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
        compile_error!("named weave! and pattern! modules require the `declarations` feature");
    };
}

/// Engine path, typed sampling and evaluation handles, and allocation helpers
/// for exported macros.
///
/// Expansions work with renamed dependencies and `no_std + alloc` callers.
/// Handwritten code should use the crate root instead.
#[doc(hidden)]
pub mod __private {
    pub use crate as api;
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
        from_count, from_level, is_truthy, port_domain, port_slot, ports_of, CalcOp, CompareOp,
        FlagPriority, HostTime, KnotId, KnotKind, NumericPath, PortDir, PortDomain, PortInfo,
        PortSlot, Seed, Signal, SignalDomain, ThreadId, TimerMode, ONE, ZERO,
    };
}

pub mod graph {
    //! Weave authoring, validation, patterns, and serialization codecs.
    //!
    //! Author immutable [`Weave`] graphs with open string ids, validate structure
    //! and budgets, then hand the weave to [`crate::Runtime::bind`]. Optional
    //! `serde-ron`, `serde-json`, and `schema` features add load/save and JSON
    //! Schema tooling with validate-on-decode.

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
    /// Available only with the opt-in `schema` feature, which also enables
    /// `std` and `serde` while preserving default and no_std dependencies.
    #[cfg(feature = "schema")]
    pub use schemars::{schema_for, JsonSchema};
}

pub mod runtime {
    //! Runtime binding, host integration, and output collection.
    //!
    //! Lifecycle: bind a validated weave, sample host senses each frame, settle
    //! once with [`Runtime::loom`], apply [`Outbox`] effects, and optionally
    //! snapshot or restore continuation state. The hot path uses dense handles
    //! only — no engine types or string lookups after bind.

    pub use crate::runtime_impl::{
        append_commands, outbox_to_commands, tick_once, BindError, BindOpts, BindRestoreError,
        CmdId, CompileOpts, CompiledWeave, Emit, HandleError, Host, HostCommand, HostPathId,
        KnotHandle, NullHost, Outbox, PortWriter, PresetError, Recipe, RecipeEndpoint, RecipeError,
        RecipeInstance, RecipeResolveError, RestoreError, Runtime, RuntimePreset,
        RuntimePresetEntry, RuntimeState, RuntimeStateEntry, RuntimeStateReport, Scenario,
        ScenarioError, ScriptedHost, SenseId, SignalOutSample, RUNTIME_STATE_FORMAT_VERSION,
    };
}

pub use foundation::signal_ops;
pub use foundation::{
    from_count, from_level, is_truthy, port_domain, port_slot, ports_of, CalcOp, CompareOp,
    FlagPriority, HostTime, KnotId, KnotKind, NumericPath, PortDir, PortDomain, PortInfo, PortSlot,
    Seed, Signal, SignalDomain, ThreadId, TimerMode, ONE, ZERO,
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

pub use runtime_impl::{
    append_commands, outbox_to_commands, tick_once, BindError, BindOpts, BindRestoreError, CmdId,
    CompileOpts, CompiledWeave, Emit, EmitCommandManifest, HandleError, Host, HostCommand,
    HostPathId, NullHost, Outbox, PortWriter, PresetError, Recipe, RecipeEndpoint, RecipeError,
    RecipeInstance, RecipeManifest, RecipeResolveError, RestoreError, Runtime, RuntimePreset,
    RuntimePresetEntry, RuntimeState, RuntimeStateEntry, RuntimeStateReport, Scenario,
    ScenarioError, ScriptedHost, SenseId, SignalInManifest, SignalOutManifest, SignalOutSample,
    RUNTIME_STATE_FORMAT_VERSION,
};
