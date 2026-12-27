//! Bind a validated weave to a shared schedule and per-runtime state.
//!
//! [`Runtime::begin_frame`] clears effects but retains senses. Each
//! [`Runtime::loom`] advances state and appends to the frame's [`Outbox`].
//! Apply those effects before saving: checkpoints do not replay them.

pub(crate) mod bind;
pub(crate) mod choice;
pub(crate) mod error;
pub(crate) mod handles;
pub(crate) mod host;
pub(crate) mod kind_tag;
pub(crate) mod loom;
pub(crate) mod outbox;
pub(crate) mod recipe;
pub(crate) mod runtime_state;
pub(crate) mod scenario;
pub(crate) mod schedule;

pub use bind::{BindOpts, CompileOpts, CompiledWeave, Runtime};
pub use error::{
    BindError, BindRestoreError, HandleError, PresetError, RecipeEndpoint, RecipeError,
    RecipeResolveError, RestoreError, ScenarioError,
};
pub use handles::{CmdId, HostPathId, KnotHandle, OutputHandle, SenseId};
pub use host::{
    append_commands, outbox_to_commands, tick_once, Host, HostCommand, NullHost, ScriptedHost,
};
#[cfg(feature = "declarations")]
pub use loom::Evaluation;
#[cfg(feature = "declarations")]
pub use outbox::SenseBlock;
pub use outbox::{Emit, Outbox, PortWriter, SignalOutSample};
pub use recipe::{
    EmitCommandManifest, Recipe, RecipeInstance, RecipeManifest, SignalInManifest,
    SignalOutManifest,
};
#[cfg(feature = "serde-json")]
pub use runtime_state::{
    runtime_state_from_json, runtime_state_to_json, RuntimeStateJsonCodecError,
};
#[cfg(feature = "serde-ron")]
pub use runtime_state::{runtime_state_from_ron, runtime_state_to_ron, RuntimeStateRonCodecError};
pub use runtime_state::{
    RuntimePreset, RuntimePresetEntry, RuntimeState, RuntimeStateEntry, RuntimeStateReport,
    StateRef, RUNTIME_STATE_FORMAT_VERSION,
};
pub use scenario::Scenario;
