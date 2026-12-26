//! Reusable graph fragments with named input and output exports.
//!
//! [`Pattern::try_from`] checks the inner graph but lets exported inputs
//! defer required connections and unresolved signal domains to the parent.
//! [`crate::WeaveBuilder::include`] prefixes knot ids with the instance id,
//! not the pattern id. Export names stay local to the instance.

use std::collections::{BTreeMap, BTreeSet};
use std::string::String;
use std::vec::Vec;

use crate::authoring::weave::Edge;
use crate::foundation::{ports_of, PortDir};

use crate::{KnotDef, PortRefDef, ThreadDef, ValidationError, WeaveDef};

#[cfg(feature = "schema")]
use schemars::JsonSchema;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Named export of an inner knot port for parent-weave wiring.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct PatternExportDef {
    /// Export name exposed to the parent weave (`in(export)` / `out(export)`).
    pub name: String,
    /// Inner knot port this export aliases.
    pub port: PortRefDef,
}

impl PatternExportDef {
    /// Build an export from a parent-visible name and inner knot port.
    pub fn new(name: impl Into<String>, knot: impl Into<String>, port: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            port: PortRefDef::new(knot, port),
        }
    }
}

/// Editable pattern definition; convert with [`Pattern::try_from`].
///
/// Export names must be unique within each direction. An inner input port
/// can have only one export and cannot also receive an internal thread.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct PatternDef {
    /// Pattern catalog id (non-empty, no `/`).
    pub id: String,
    /// Inner weave expanded under `instance_id/` on include.
    pub inner: WeaveDef,
    /// Inputs available for parent wiring. Optional ports remain optional.
    pub inputs: Vec<PatternExportDef>,
    /// Output ports available as parent thread sources.
    pub outputs: Vec<PatternExportDef>,
}

/// Immutable, validated reusable graph fragment.
#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    id: String,
    inner: WeaveDef,
    /// One resolved edge per inner thread, in author order. Exports add no edges.
    edges: Vec<Edge>,
    inputs: Vec<PatternExportDef>,
    outputs: Vec<PatternExportDef>,
}

impl Pattern {
    /// Pattern catalog id (no `/` in the id).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Inner definition before expansion. Its knot ids contain no `/`, and
    /// required inputs left for the parent can make it invalid on its own.
    pub fn inner(&self) -> &WeaveDef {
        &self.inner
    }

    pub(super) fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Input exports in declaration order. The parent must wire required ports.
    pub fn inputs(&self) -> &[PatternExportDef] {
        &self.inputs
    }

    /// Output exports available as parent sources.
    pub fn outputs(&self) -> &[PatternExportDef] {
        &self.outputs
    }

    /// Clone the inner definition and exports without the derived edges.
    pub fn to_def(&self) -> PatternDef {
        PatternDef {
            id: self.id.clone(),
            inner: self.inner.clone(),
            inputs: self.inputs.clone(),
            outputs: self.outputs.clone(),
        }
    }
}

impl TryFrom<PatternDef> for Pattern {
    type Error = ValidationError;

    fn try_from(def: PatternDef) -> Result<Self, Self::Error> {
        if def.id.is_empty() || def.id.contains('/') {
            return Err(ValidationError::InvalidPatternId {
                pattern_id: def.id,
                reason: "must be non-empty and contain no slash",
            });
        }
        if let Some(knot) = def.inner.knots.iter().find(|knot| knot.id.contains('/')) {
            return Err(ValidationError::InvalidKnotId {
                knot_id: knot.id.clone(),
                reason: "pattern inner knot ids must contain no slash",
            });
        }
        let index = (def.inputs.len() + def.outputs.len() > 2).then(|| {
            def.inner
                .knots
                .iter()
                .map(|k| (k.id.as_str(), k))
                .collect::<BTreeMap<_, _>>()
        });
        let lookup = |id: &str| match &index {
            Some(index) => index.get(id).copied(),
            // Match collection into the map: the last duplicate supplies the kind.
            None => def.inner.knots.iter().rfind(|k| k.id == id),
        };
        let mut names = BTreeSet::new();
        let mut external = BTreeMap::new();
        let internally_connected = (def.inputs.len() > 1).then(|| {
            def.inner
                .threads
                .iter()
                .map(|t| (t.to.knot.as_str(), t.to.port.as_str()))
                .collect::<BTreeSet<_>>()
        });
        for export in &def.inputs {
            if def.inputs.len() > 1 && !names.insert(export.name.as_str()) {
                return Err(ValidationError::DuplicateExport {
                    export: export.name.clone(),
                });
            }
            check_export(lookup(&export.port.knot), export, PortDir::In)?;
            let endpoint = (export.port.knot.as_str(), export.port.port.as_str());
            let connected = match &internally_connected {
                Some(set) => set.contains(&endpoint),
                None => def.inner.threads.iter().any(|t| t.to == export.port),
            };
            if connected {
                return Err(ValidationError::PatternInputAlreadyConnected {
                    export: export.name.clone(),
                    knot_id: export.port.knot.clone(),
                    port: export.port.port.clone(),
                });
            }
            if let Some(first_export) = external.insert(endpoint, export.name.as_str()) {
                return Err(ValidationError::DuplicatePatternInput {
                    knot_id: export.port.knot.clone(),
                    port: export.port.port.clone(),
                    first_export: String::from(first_export),
                    duplicate_export: export.name.clone(),
                });
            }
        }
        names.clear();
        for export in &def.outputs {
            if def.outputs.len() > 1 && !names.insert(export.name.as_str()) {
                return Err(ValidationError::DuplicateExport {
                    export: export.name.clone(),
                });
            }
            check_export(lookup(&export.port.knot), export, PortDir::Out)?;
        }
        let edges =
            crate::authoring::validate::validate_def_with_external_inputs(&def.inner, &external)?;
        Ok(Self {
            id: def.id,
            inner: def.inner,
            edges,
            inputs: def.inputs,
            outputs: def.outputs,
        })
    }
}

impl From<Pattern> for PatternDef {
    fn from(pattern: Pattern) -> Self {
        Self {
            id: pattern.id,
            inner: pattern.inner,
            inputs: pattern.inputs,
            outputs: pattern.outputs,
        }
    }
}

fn check_export(
    knot: Option<&KnotDef>,
    export: &PatternExportDef,
    expected: PortDir,
) -> Result<(), ValidationError> {
    let knot = knot.ok_or_else(|| ValidationError::UnknownKnot {
        knot_id: export.port.knot.clone(),
    })?;
    let ports = ports_of(&knot.kind);
    let info = ports
        .iter()
        .find(|p| p.name == export.port.port)
        .ok_or_else(|| ValidationError::UnknownPort {
            knot_id: knot.id.clone(),
            port: export.port.port.clone(),
            expected: ports.iter().map(|p| String::from(p.name)).collect(),
        })?;
    if info.dir != expected {
        return Err(ValidationError::WrongPortDirection {
            knot_id: knot.id.clone(),
            port: export.port.port.clone(),
            expected,
            actual: info.dir,
        });
    }
    Ok(())
}

pub(crate) struct ExpandedPattern {
    pub knots: Vec<KnotDef>,
    pub threads: Vec<ThreadDef>,
}

pub(super) fn prefixed(instance_id: &str, knot: &str) -> String {
    let mut name = String::with_capacity(instance_id.len() + 1 + knot.len());
    name.push_str(instance_id);
    name.push('/');
    name.push_str(knot);
    name
}

pub(crate) fn expand(
    instance_id: &str,
    pattern: &Pattern,
) -> Result<ExpandedPattern, crate::BuildError> {
    if instance_id.is_empty() || instance_id.contains('/') {
        return Err(crate::BuildError::InvalidId {
            id: String::from(instance_id),
            reason: "pattern instance ids must be non-empty and contain no slash",
        });
    }
    let knots = pattern
        .inner
        .knots
        .iter()
        .map(|knot| KnotDef {
            id: prefixed(instance_id, &knot.id),
            kind: knot.kind.clone(),
        })
        .collect();
    let threads = pattern
        .inner
        .threads
        .iter()
        .map(|thread| ThreadDef {
            from: PortRefDef::new(
                prefixed(instance_id, &thread.from.knot),
                thread.from.port.clone(),
            ),
            to: PortRefDef::new(
                prefixed(instance_id, &thread.to.knot),
                thread.to.port.clone(),
            ),
        })
        .collect();
    Ok(ExpandedPattern { knots, threads })
}
