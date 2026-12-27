//! [`WeaveDef`] stores knots and named threads for editing and serialization.
//!
//! The immutable [`Weave`] retains those names alongside resolved edges so
//! budget checks and compilation need not look up thread endpoints again.
//! Only the definition is serialized. Decoding resolves the names anew.

use std::string::String;
use std::vec::Vec;

use crate::foundation::{KnotId, KnotKind, NumericPath, PortSlot};

use crate::ValidationError;

#[cfg(feature = "schema")]
use schemars::JsonSchema;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Serializable author reference to a named knot port.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct PortRefDef {
    /// Author knot id (must exist in the same weave or pattern inner graph).
    pub knot: String,
    /// Catalog port name on that knot (for example `"out"`, `"in_0"`).
    pub port: String,
}

impl PortRefDef {
    /// Build a port reference from author knot and catalog port names.
    pub fn new(knot: impl Into<String>, port: impl Into<String>) -> Self {
        Self {
            knot: knot.into(),
            port: port.into(),
        }
    }
}

/// Serializable knot definition.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct KnotDef {
    /// Unique author id within the weave (non-empty, no `/` in pattern inners).
    pub id: String,
    /// Knot kind and parameters from the closed catalog.
    pub kind: KnotKind,
}

/// Serializable directed connection.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct ThreadDef {
    /// Source port (must be an output on the referenced knot).
    pub from: PortRefDef,
    /// Destination port (must be an input on the referenced knot).
    pub to: PortRefDef,
}

/// Editable graph definition. [`Weave::try_from`] validates the graph and
/// resolves its named threads without changing knot or thread order.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct WeaveDef {
    /// Author weave id (also mixed into `Random` PRNG seed at bind).
    pub id: String,
    /// Declared numeric path; must match the compiled feature during validation.
    pub numeric: NumericPath,
    /// Knot definitions in author insertion order.
    pub knots: Vec<KnotDef>,
    /// Directed connections between catalog ports in author order.
    pub threads: Vec<ThreadDef>,
}

/// Endpoints of one thread by dense knot index and catalog slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Edge {
    pub(crate) from: KnotId,
    pub(crate) from_slot: PortSlot,
    pub(crate) to: KnotId,
    pub(crate) to_slot: PortSlot,
}

/// Immutable, structurally validated graph. [`crate::CompiledWeave::compile`]
/// and [`crate::Runtime::bind`] check the host's resource budget before execution.
#[derive(Clone, Debug, PartialEq)]
pub struct Weave {
    id: String,
    numeric: NumericPath,
    knots: Vec<KnotDef>,
    threads: Vec<ThreadDef>,
    /// `edges[i]` resolves `threads[i]`. Domain diagnostics use this pairing,
    /// and the runtime fingerprint depends on the original thread order.
    edges: Vec<Edge>,
}

impl Weave {
    /// Start a [`crate::WeaveBuilder`] for this weave id.
    pub fn builder(id: impl Into<String>) -> Result<crate::WeaveBuilder, crate::BuildError> {
        crate::WeaveBuilder::new(id)
    }

    /// Compose a generated graph through a scoped typed [`crate::Composer`].
    ///
    /// Typed helpers distinguish [`crate::BoolWire`], [`crate::LevelWire`] and
    /// [`crate::CountWire`] at compile time. Raw catalog operations use the
    /// same builder. Once the closure succeeds, [`crate::WeaveBuilder::build`]
    /// validates the complete graph.
    pub fn compose(
        id: impl Into<String>,
        compose: impl FnOnce(&mut crate::Composer) -> Result<(), crate::BuildError>,
    ) -> Result<Self, crate::ComposeError> {
        let mut composer = crate::Composer::new(id)?;
        compose(&mut composer)?;
        Ok(composer.build()?)
    }

    /// Author weave id (also mixed into Random PRNG seed at bind).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Declared numeric path (must match the compiled feature).
    pub fn numeric(&self) -> NumericPath {
        self.numeric
    }

    /// Ordered knot definitions (dense runtime indices follow this order at bind).
    pub fn knots(&self) -> &[KnotDef] {
        &self.knots
    }

    /// Thread order breaks topological ties at bind and contributes to the
    /// checkpoint fingerprint, even when the connections are unchanged.
    pub fn threads(&self) -> &[ThreadDef] {
        &self.threads
    }

    pub(crate) fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub(crate) fn into_parts(self) -> (WeaveDef, Vec<Edge>) {
        let def = WeaveDef {
            id: self.id,
            numeric: self.numeric,
            knots: self.knots,
            threads: self.threads,
        };
        (def, self.edges)
    }

    /// Clone the editable definition without the derived edges.
    pub fn to_def(&self) -> WeaveDef {
        WeaveDef {
            id: self.id.clone(),
            numeric: self.numeric,
            knots: self.knots.clone(),
            threads: self.threads.clone(),
        }
    }

    /// Borrow the `WeaveDef` wire fields for both text encoders.
    #[cfg(any(feature = "serde-json", feature = "serde-ron"))]
    pub(super) fn wire_ref(&self) -> impl Serialize + '_ {
        #[derive(Serialize)]
        #[serde(rename = "WeaveDef")]
        struct WeaveDefRef<'a> {
            id: &'a str,
            numeric: NumericPath,
            knots: &'a [KnotDef],
            threads: &'a [ThreadDef],
        }

        WeaveDefRef {
            id: self.id(),
            numeric: self.numeric(),
            knots: self.knots(),
            threads: self.threads(),
        }
    }

    pub(crate) fn from_validated(def: WeaveDef, edges: Vec<Edge>) -> Self {
        Self {
            id: def.id,
            numeric: def.numeric,
            knots: def.knots,
            threads: def.threads,
            edges,
        }
    }
}

impl TryFrom<WeaveDef> for Weave {
    type Error = ValidationError;

    fn try_from(def: WeaveDef) -> Result<Self, Self::Error> {
        let edges = crate::authoring::validate::validate_def(&def)?;
        Ok(Self::from_validated(def, edges))
    }
}

impl From<Weave> for WeaveDef {
    fn from(weave: Weave) -> Self {
        weave.into_parts().0
    }
}
