//! Build and validate immutable [`Weave`] graphs from named knots and ports.
//!
//! Named declarations use [`Composer`] to connect typed wires through
//! [`WeaveBuilder`]. Decoded definitions enter structural validation directly.
//! Both paths leave resource limits and execution to [`crate::Runtime::bind`]
//! and [`crate::Runtime::loom`] respectively.

pub(crate) mod builder;
pub(crate) mod composer;
pub(crate) mod error;
mod macros;
pub(crate) mod pattern;
pub(crate) mod validate;
pub(crate) mod weave;

#[cfg(feature = "serde-ron")]
pub(crate) mod serde_ron;

#[cfg(feature = "serde-json")]
pub(crate) mod serde_json_codec;

pub use builder::{slot_of, InputPort, KnotHandle, OutputPort, PatternInstance, WeaveBuilder};
pub use composer::{
    Bool, BoolWire, ComposeError, Composer, Count, CountWire, Level, LevelWire, MatchWires,
    NumericWireDomain, ThresholdWires, Wire, WireDomain,
};
pub use error::{BuildError, ValidationError};
pub use pattern::{Pattern, PatternDef, PatternExportDef};
pub use validate::{
    validate, validate_report, Budget, BudgetWarning, ResolvedPortDomains, ValidateReport,
};
pub use weave::{KnotDef, PortRefDef, ThreadDef, Weave, WeaveDef};

#[cfg(feature = "serde-ron")]
pub use serde_ron::{from_ron, to_ron, RonCodecError};

#[cfg(feature = "serde-json")]
pub use serde_json_codec::{from_json, to_json, JsonCodecError};
