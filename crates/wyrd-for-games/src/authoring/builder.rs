//! Typed incremental authoring of a [`Weave`] with owner-scoped handles.
//!
//! [`WeaveBuilder`] checks handle ownership, catalog port names and directions
//! before recording threads. [`WeaveBuilder::build`] checks the expanded graph
//! for cycles, fan-in and missing inputs. Bind applies the host's resource budget.

use core::sync::atomic::{AtomicUsize, Ordering};

use std::collections::BTreeMap;
use std::string::String;
use std::vec::Vec;

use crate::foundation::{
    port_domain, port_slot, ports_of, KnotId, KnotKind, NumericPath, PortDir, PortDomain, PortSlot,
};

use crate::authoring::pattern::{expand, prefixed, Pattern};
use crate::authoring::weave::Edge;
use crate::{BuildError, KnotDef, PortRefDef, ThreadDef, ValidationError, Weave, WeaveDef};

static NEXT_OWNER: AtomicUsize = AtomicUsize::new(1);

/// Opaque knot reference valid only for the builder that created it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct KnotHandle {
    owner: usize,
    index: u16,
}

/// Catalog-checked input endpoint for connecting a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputPort {
    owner: usize,
    knot: u16,
    slot: PortSlot,
}

/// Catalog-checked output endpoint for connecting a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputPort {
    owner: usize,
    knot: u16,
    slot: PortSlot,
}

/// Expanded pattern include: export names map to parent-builder ports.
#[derive(Clone, Debug)]
pub struct PatternInstance {
    id: String,
    inputs: BTreeMap<String, InputPort>,
    outputs: BTreeMap<String, OutputPort>,
}

impl PatternInstance {
    /// Instance id used as the expansion prefix (`id/inner_knot`).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Resolve a pattern input export to a parent-builder input port.
    pub fn input(&self, export: &str) -> Result<InputPort, BuildError> {
        self.inputs
            .get(export)
            .cloned()
            .ok_or_else(|| BuildError::UnknownExport {
                instance_id: self.id.clone(),
                export: String::from(export),
                direction: PortDir::In,
            })
    }

    /// Resolve a pattern output export to a parent-builder output port.
    pub fn output(&self, export: &str) -> Result<OutputPort, BuildError> {
        self.outputs
            .get(export)
            .cloned()
            .ok_or_else(|| BuildError::UnknownExport {
                instance_id: self.id.clone(),
                export: String::from(export),
                direction: PortDir::Out,
            })
    }
}

/// Incremental weave construction; [`Self::build`] validates into a [`Weave`].
pub struct WeaveBuilder {
    owner: usize,
    id: String,
    knots: Vec<KnotDef>,
    threads: Vec<ThreadDef>,
    /// `connect` and `include` keep `edges[i]` paired with `threads[i]`.
    /// Validation trusts these knot indices and catalog slots.
    edges: Vec<Edge>,
    numeric: NumericPath,
    /// Knot indices sorted by id. Lookup borrows names from `knots`, whose
    /// insertion order keeps handles and edges valid.
    names: Vec<u16>,
}

impl WeaveBuilder {
    /// Start a weave with a non-empty author id and a builder-scoped owner token.
    pub fn new(id: impl Into<String>) -> Result<Self, BuildError> {
        let id = id.into();
        if id.is_empty() {
            return Err(BuildError::InvalidId {
                id,
                reason: "weave ids must be non-empty",
            });
        }
        let owner = reserve_owner(&NEXT_OWNER)?;
        Ok(Self {
            owner,
            id,
            knots: Vec::new(),
            threads: Vec::new(),
            edges: Vec::new(),
            numeric: NumericPath::compiled(),
            names: Vec::new(),
        })
    }

    /// Set the numeric path tag. It must match the compiled path at [`Self::build`].
    pub fn set_numeric(&mut self, path: NumericPath) -> Result<&mut Self, BuildError> {
        self.numeric = path;
        Ok(self)
    }

    /// Add a knot with a unique non-empty author id.
    pub fn knot(
        &mut self,
        id: impl Into<String>,
        kind: KnotKind,
    ) -> Result<KnotHandle, BuildError> {
        let id = id.into();
        if id.is_empty() {
            return Err(BuildError::InvalidId {
                id,
                reason: "knot ids must be non-empty",
            });
        }
        let Err(position) = self.find(&id) else {
            return Err(BuildError::DuplicateKnotId { knot_id: id });
        };
        let index =
            u16::try_from(self.knots.len()).map_err(|_| BuildError::RepresentationOverflow {
                what: "knot",
                actual: self.knots.len(),
                limit: u16::MAX as usize,
            })?;
        self.names.insert(position, index);
        self.knots.push(KnotDef { id, kind });
        Ok(KnotHandle {
            owner: self.owner,
            index,
        })
    }

    /// Both the match and the insertion point are positions in `names`, not `knots`.
    fn find(&self, id: &str) -> Result<usize, usize> {
        self.names
            .binary_search_by(|&knot| self.knots[usize::from(knot)].id.as_str().cmp(id))
    }

    /// Catalog-checked input port on a knot owned by this builder.
    pub fn input(&self, knot: &KnotHandle, name: &str) -> Result<InputPort, BuildError> {
        self.endpoint(knot, name, PortDir::In)
            .map(|slot| InputPort {
                owner: self.owner,
                knot: knot.index,
                slot,
            })
    }

    /// Catalog-checked output port on a knot owned by this builder.
    pub fn output(&self, knot: &KnotHandle, name: &str) -> Result<OutputPort, BuildError> {
        self.endpoint(knot, name, PortDir::Out)
            .map(|slot| OutputPort {
                owner: self.owner,
                knot: knot.index,
                slot,
            })
    }

    /// Record a directed thread; both endpoints must belong to this builder.
    ///
    /// Conflicting fixed domains fail here. [`Self::build`] checks fan-in
    /// and infers domains that depend on the rest of the graph.
    pub fn connect(&mut self, from: OutputPort, to: InputPort) -> Result<&mut Self, BuildError> {
        if from.owner != self.owner || to.owner != self.owner {
            return Err(BuildError::ForeignHandle);
        }
        let from_knot = self
            .knots
            .get(from.knot as usize)
            .ok_or(BuildError::ForeignHandle)?;
        let to_knot = self
            .knots
            .get(to.knot as usize)
            .ok_or(BuildError::ForeignHandle)?;
        let from_port = PortRefDef::new(from_knot.id.clone(), port_name(from_knot, from.slot));
        let to_port = PortRefDef::new(to_knot.id.clone(), port_name(to_knot, to.slot));
        if let (Some(from_domain), Some(to_domain)) = (
            fixed_port_domain(&from_knot.kind, from.slot),
            fixed_port_domain(&to_knot.kind, to.slot),
        ) {
            if from_domain != to_domain {
                return Err(BuildError::SignalDomainMismatch {
                    from_knot: from_port.knot,
                    from_port: from_port.port,
                    from_domain,
                    to_knot: to_port.knot,
                    to_port: to_port.port,
                    to_domain,
                });
            }
        }
        self.threads.push(ThreadDef {
            from: from_port,
            to: to_port,
        });
        self.edges.push(Edge {
            from: KnotId::from_raw(from.knot),
            from_slot: from.slot,
            to: KnotId::from_raw(to.knot),
            to_slot: to.slot,
        });
        Ok(self)
    }

    /// Connect the plain `knot.port -> knot.port` threads of [`weave!`](crate::weave) in order.
    #[doc(hidden)]
    pub fn __threads(
        &mut self,
        threads: &[(&KnotHandle, &str, &KnotHandle, &str)],
    ) -> Result<(), BuildError> {
        for &(from, from_port, to, to_port) in threads {
            let from = self.output(from, from_port)?;
            let to = self.input(to, to_port)?;
            self.connect(from, to)?;
        }
        Ok(())
    }

    /// Expand a [`Pattern`] under `instance_id/` and return its exports as
    /// ports owned by this builder.
    ///
    /// The instance id must be non-empty and contain no `/`. The numeric
    /// paths must match and each expanded knot id must be unique in the
    /// parent. Wire required input exports before [`Self::build`].
    ///
    /// A knot index overflow can leave some of the instance's knots in the builder.
    pub fn include(
        &mut self,
        instance_id: impl Into<String>,
        pattern: &Pattern,
    ) -> Result<PatternInstance, BuildError> {
        let instance_id = instance_id.into();
        if pattern.inner().numeric != self.numeric {
            return Err(BuildError::NumericMismatch {
                expected: self.numeric,
                actual: pattern.inner().numeric,
            });
        }
        let expanded = expand(&instance_id, pattern)?;
        for knot in &expanded.knots {
            if self.find(&knot.id).is_ok() {
                return Err(BuildError::DuplicateKnotId {
                    knot_id: knot.id.clone(),
                });
            }
        }
        let first = self.knots.len();
        for knot in expanded.knots {
            let index = u16::try_from(self.knots.len()).map_err(|_| {
                BuildError::RepresentationOverflow {
                    what: "knot",
                    actual: self.knots.len(),
                    limit: u16::MAX as usize,
                }
            })?;
            let position = self.find(&knot.id).unwrap_or_else(|position| position);
            self.names.insert(position, index);
            self.knots.push(knot);
        }
        // Expansion preserves inner knot and thread order. Only knot indices
        // shift by the parent's previous knot count; catalog slots stay fixed.
        let shift = |knot: KnotId| KnotId::from_raw(first as u16 + knot.get());
        self.edges.extend(pattern.edges().iter().map(|edge| Edge {
            from: shift(edge.from),
            to: shift(edge.to),
            ..*edge
        }));
        self.threads.extend(expanded.threads);
        let mut key = String::new();
        let mut resolve = |port: &PortRefDef| {
            if key.is_empty() {
                key = prefixed(&instance_id, &port.knot);
            } else {
                key.truncate(instance_id.len() + 1);
                key.push_str(&port.knot);
            }
            let position = self.find(&key).expect("the pattern was just added");
            let knot = self.names[position];
            let slot = port_slot(&self.knots[usize::from(knot)].kind, &port.port)
                .expect("patterns have valid exports");
            (knot, slot)
        };
        let inputs = pattern
            .inputs()
            .iter()
            .map(|export| {
                let (knot, slot) = resolve(&export.port);
                let owner = self.owner;
                (export.name.clone(), InputPort { owner, knot, slot })
            })
            .collect();
        let outputs = pattern
            .outputs()
            .iter()
            .map(|export| {
                let (knot, slot) = resolve(&export.port);
                let owner = self.owner;
                (export.name.clone(), OutputPort { owner, knot, slot })
            })
            .collect();
        Ok(PatternInstance {
            id: instance_id,
            inputs,
            outputs,
        })
    }

    /// Validate structure and produce an immutable [`Weave`].
    pub fn build(self) -> Result<Weave, ValidationError> {
        let def = WeaveDef {
            id: self.id,
            numeric: self.numeric,
            knots: self.knots,
            threads: self.threads,
        };
        let edges = super::validate::validate_builder_def(&def, self.edges)?;
        Ok(Weave::from_validated(def, edges))
    }

    fn endpoint(
        &self,
        knot: &KnotHandle,
        name: &str,
        expected: PortDir,
    ) -> Result<PortSlot, BuildError> {
        if knot.owner != self.owner {
            return Err(BuildError::ForeignHandle);
        }
        let knot_def = self
            .knots
            .get(knot.index as usize)
            .ok_or(BuildError::ForeignHandle)?;
        let ports = ports_of(&knot_def.kind);
        let info =
            ports
                .iter()
                .find(|port| port.name == name)
                .ok_or_else(|| BuildError::UnknownPort {
                    knot_id: knot_def.id.clone(),
                    port: String::from(name),
                    expected: ports.iter().map(|port| String::from(port.name)).collect(),
                })?;
        if info.dir != expected {
            return Err(BuildError::WrongPortDirection {
                knot_id: knot_def.id.clone(),
                port: String::from(name),
                expected,
                actual: info.dir,
            });
        }
        Ok(info.slot)
    }
}

/// A cached port slot is valid only for its original knot. Never wrap the
/// owner counter and let an old handle address a different catalog entry.
fn reserve_owner(next: &AtomicUsize) -> Result<usize, BuildError> {
    #[allow(deprecated)] // fetch_update supports the crate's Rust 1.75 MSRV.
    next.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |owner| {
        owner.checked_add(1)
    })
    .map_err(|owner| BuildError::RepresentationOverflow {
        what: "builder owner token",
        actual: owner,
        limit: usize::MAX - 1,
    })
}

fn port_name(knot: &KnotDef, slot: PortSlot) -> &'static str {
    ports_of(&knot.kind)[usize::from(slot)].name
}

fn fixed_port_domain(kind: &KnotKind, slot: PortSlot) -> Option<crate::foundation::SignalDomain> {
    match port_domain(kind, slot)? {
        PortDomain::Fixed(domain) => Some(domain),
        PortDomain::Variable(_) | PortDomain::Any => None,
    }
}

/// Resolve a catalog port name to its compact slot.
pub fn slot_of(kind: &KnotKind, name: &str) -> Result<PortSlot, BuildError> {
    port_slot(kind, name).ok_or_else(|| BuildError::UnknownPort {
        knot_id: String::from("<kind>"),
        port: String::from(name),
        expected: ports_of(kind)
            .iter()
            .map(|port| String::from(port.name))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::{reserve_owner, AtomicUsize};
    use crate::BuildError;

    #[test]
    fn exhausted_builder_tokens_never_wrap() {
        let next = AtomicUsize::new(usize::MAX - 1);
        assert_eq!(reserve_owner(&next).unwrap(), usize::MAX - 1);
        assert!(matches!(
            reserve_owner(&next),
            Err(BuildError::RepresentationOverflow {
                what: "builder owner token",
                actual: usize::MAX,
                limit,
            }) if limit == usize::MAX - 1
        ));
        assert!(reserve_owner(&next).is_err());
    }
}
