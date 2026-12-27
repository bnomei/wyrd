//! A [`Recipe`] pairs graph construction with host endpoint resolution.
//! A [`RecipeManifest`] describes the endpoints without binding a runtime.

use std::string::String;
use std::vec::Vec;

use crate::authoring::{BuildError, KnotDef, Weave, WeaveDef};
use crate::foundation::{KnotKind, NumericPath, SignalDomain};
use crate::runtime_impl::error::{RecipeError, RecipeResolveError};
use crate::runtime_impl::{BindOpts, Runtime};

#[cfg(feature = "schema")]
use schemars::JsonSchema;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// A reusable graph with statically named, runtime-resolved ports.
///
/// `Ports` is application-defined and normally contains dense handle types such
/// as [`crate::SenseId`], [`crate::HostPathId`], and [`crate::CmdId`].
pub trait Recipe: Sized {
    /// Typed runtime handles required by this recipe's host.
    type Ports;

    /// Construct this recipe's validated weave.
    fn weave() -> Result<Weave, BuildError>;

    /// Resolve this recipe's typed ports from its freshly bound runtime.
    ///
    /// Implementations should use [`Runtime::required_sense`],
    /// [`Runtime::required_path`], and [`Runtime::required_command`] so a
    /// missing or incompatible endpoint retains its contextual name.
    fn resolve_ports(runtime: &Runtime) -> Result<Self::Ports, RecipeResolveError>;

    /// Build, bind, and resolve this recipe using default bind options.
    fn bind() -> Result<RecipeInstance<Self>, RecipeError> {
        Self::bind_with(BindOpts::default())
    }

    /// Build, bind, and resolve this recipe with explicit runtime bind options.
    fn bind_with(opts: BindOpts) -> Result<RecipeInstance<Self>, RecipeError> {
        let runtime = Runtime::bind(Self::weave()?, opts)?;
        let ports = Self::resolve_ports(&runtime)?;
        Ok(RecipeInstance { runtime, ports })
    }

    /// Build the weave and list its endpoints without checking bind limits
    /// or running [`Self::resolve_ports`].
    fn manifest() -> Result<RecipeManifest, RecipeError> {
        Ok(RecipeManifest::from_owned_weave(Self::weave()?))
    }
}

/// One bound [`Recipe`] with its runtime and typed resolved ports.
pub struct RecipeInstance<R: Recipe> {
    runtime: Runtime,
    ports: R::Ports,
}

impl<R: Recipe> RecipeInstance<R> {
    /// Borrow the executable runtime for advanced host integration.
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    /// Advance or restore the runtime in place. Replacing it leaves the
    /// resolved handles in [`Self::ports`] tied to the old instance.
    pub fn runtime_mut(&mut self) -> &mut Runtime {
        &mut self.runtime
    }

    /// Borrow the recipe's typed, runtime-owned ports.
    pub fn ports(&self) -> &R::Ports {
        &self.ports
    }

    /// Borrow the handles while sampling or advancing their runtime.
    /// This neither starts a frame nor copies the port bundle.
    pub fn split_mut(&mut self) -> (&R::Ports, &mut Runtime) {
        (&self.ports, &mut self.runtime)
    }

    /// Split this instance into its runtime and typed ports.
    pub fn into_parts(self) -> (Runtime, R::Ports) {
        (self.runtime, self.ports)
    }
}

/// Host endpoints in name order, not execution order. Each endpoint knot
/// has an entry, even when several share a path or command name.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct RecipeManifest {
    /// Validated weave id.
    pub weave_id: String,
    /// Numeric path declared by the weave.
    pub numeric: NumericPath,
    /// Host-writable `SignalIn` endpoints, ordered by knot id.
    pub signal_inputs: Vec<SignalInManifest>,
    /// Host-applied `SignalOut` endpoints, ordered by path then knot id.
    pub signal_outputs: Vec<SignalOutManifest>,
    /// Host-applied `EmitCommand` endpoints, ordered by name then knot id.
    pub emit_commands: Vec<EmitCommandManifest>,
}

// Both extraction paths must report the same endpoints. Only the owned
// path can take the names from the weave instead of cloning them.
macro_rules! collect_endpoints {
    ($manifest:ident, $knots:expr, $string:path) => {
        for KnotDef { id, kind } in $knots {
            match kind {
                KnotKind::SignalIn { domain } => $manifest.signal_inputs.push(SignalInManifest {
                    knot: $string(id),
                    domain: *domain,
                }),
                KnotKind::SignalOut { path, domain } => {
                    $manifest.signal_outputs.push(SignalOutManifest {
                        knot: $string(id),
                        path: $string(path),
                        domain: *domain,
                    })
                }
                KnotKind::EmitCommand { name } => {
                    $manifest.emit_commands.push(EmitCommandManifest {
                        knot: $string(id),
                        name: $string(name),
                    })
                }
                _ => {}
            }
        }
    };
}

impl RecipeManifest {
    /// Extract a manifest from an already validated weave.
    pub fn from_weave(weave: &Weave) -> Self {
        let mut manifest = Self::empty(String::from(weave.id()), weave.numeric());
        collect_endpoints!(manifest, weave.knots(), String::clone);
        manifest.sorted()
    }

    fn from_owned_weave(weave: Weave) -> Self {
        fn take_name(name: &mut String) -> String {
            core::mem::take(name).into_boxed_str().into_string()
        }
        let WeaveDef {
            id,
            numeric,
            mut knots,
            ..
        } = weave.into();
        let mut manifest = Self::empty(id.into_boxed_str().into_string(), numeric);
        collect_endpoints!(manifest, &mut knots, take_name);
        manifest.sorted()
    }

    fn empty(weave_id: String, numeric: NumericPath) -> Self {
        Self {
            weave_id,
            numeric,
            signal_inputs: Vec::new(),
            signal_outputs: Vec::new(),
            emit_commands: Vec::new(),
        }
    }

    fn sorted(mut self) -> Self {
        self.signal_inputs
            .sort_unstable_by(|left, right| left.knot.cmp(&right.knot));
        self.signal_outputs.sort_unstable_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.knot.cmp(&right.knot))
        });
        self.emit_commands.sort_unstable_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.knot.cmp(&right.knot))
        });
        self
    }
}

/// A named host-writable `SignalIn` endpoint in a [`RecipeManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct SignalInManifest {
    /// Author knot id used to resolve the [`crate::SenseId`].
    pub knot: String,
    /// Required host signal domain.
    pub domain: SignalDomain,
}

/// A named host-applied `SignalOut` endpoint in a [`RecipeManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct SignalOutManifest {
    /// Author knot id associated with this output path.
    pub knot: String,
    /// Host path resolved to a [`crate::HostPathId`] after bind.
    pub path: String,
    /// Signal domain sent to the host.
    pub domain: SignalDomain,
}

/// A named host-applied `EmitCommand` endpoint in a [`RecipeManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct EmitCommandManifest {
    /// Author knot id associated with this command.
    pub knot: String,
    /// Command name resolved to a [`crate::CmdId`] after bind.
    pub name: String,
}
