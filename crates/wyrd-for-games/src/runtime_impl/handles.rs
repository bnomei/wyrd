//! Handles identify endpoints in one [`crate::Runtime`] instance.
//!
//! In-place restore preserves ownership. Even runtimes sharing a compiled
//! weave have different owners, so checked access with another instance's
//! handle returns [`crate::HandleError::ForeignRuntime`].

use super::bind::{CompiledPlan, Runtime, MAX_PORTS};
use super::{HandleError, RecipeEndpoint, RecipeResolveError, StateRef};
use crate::foundation::{KnotKind, Signal};

macro_rules! runtime_handle {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name {
            pub(crate) owner: usize,
            pub(crate) index: u16,
        }

        impl $name {
            pub(crate) const fn new(owner: usize, index: u16) -> Self {
                Self { owner, index }
            }

            /// Return the local index without its owner. Equal indices from
            /// different runtimes do not imply equal handles.
            pub const fn get(self) -> u16 {
                self.index
            }
        }
    };
}

runtime_handle!(
    SenseId,
    "A host-writable SignalIn handle owned by one Runtime."
);
runtime_handle!(
    HostPathId,
    "An interned SignalOut path handle owned by one Runtime."
);
runtime_handle!(
    CmdId,
    "An interned EmitCommand handle owned by one Runtime."
);
runtime_handle!(
    KnotHandle,
    "A knot handle owned by one Runtime, for checked tooling access."
);

/// One `SignalOut` knot in a runtime. Unlike a [`HostPathId`], this selects
/// exactly one producer even when several signals share an event path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutputHandle {
    owner: usize,
    output: OutputSlot,
}

/// A sink reads its own materialized row after a direct edit or restore,
/// but the producing value slot after a settle. Neither read needs a replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct OutputSlot {
    pub(super) knot: u16,
    pub(super) slot: u32,
}

impl CompiledPlan {
    pub(super) fn output(&self, path: &str) -> Result<OutputSlot, RecipeResolveError> {
        let mut producers = self.knots.iter().enumerate().filter(|(_, knot)| {
            knot.path
                .is_some_and(|id| self.path_names[usize::from(id)] == path)
        });
        let Some((first, _)) = producers.next() else {
            return Err(RecipeResolveError::Missing {
                endpoint: RecipeEndpoint::SignalOut,
                name: path.into(),
            });
        };
        if producers.next().is_some() {
            return Err(RecipeResolveError::Invalid {
                endpoint: RecipeEndpoint::SignalOut,
                name: path.into(),
                reason: "multiple SignalOut knots share this path; select a sink by knot name",
            });
        }
        Ok(self.output_slot(first as u16))
    }

    pub(super) fn sink(&self, name: &str) -> Result<OutputSlot, RecipeResolveError> {
        let Some(&id) = self.name_to_id.get(name) else {
            return Err(RecipeResolveError::Missing {
                endpoint: RecipeEndpoint::Knot,
                name: name.into(),
            });
        };
        if !matches!(self.knots[usize::from(id)].kind, KnotKind::SignalOut { .. }) {
            return Err(RecipeResolveError::Invalid {
                endpoint: RecipeEndpoint::Knot,
                name: name.into(),
                reason: "the knot is not a SignalOut",
            });
        }
        Ok(self.output_slot(id.get()))
    }

    fn output_slot(&self, knot: u16) -> OutputSlot {
        let slot = self.schedule.port_slots[usize::from(knot) * MAX_PORTS];
        // Every SignalOut is consumed by the outbox in the regular settle pass.
        debug_assert!((slot as usize) < self.schedule.loom_values);
        OutputSlot { knot, slot }
    }
}

impl Runtime {
    /// Resolve the only producer on a host path. A missing or shared path
    /// fails at bind time. Use [`Self::required_sink`] to disambiguate.
    pub fn required_output(&self, path: &str) -> Result<OutputHandle, RecipeResolveError> {
        Ok(OutputHandle {
            owner: self.owner,
            output: self.plan.output(path)?,
        })
    }

    /// Resolve a `SignalOut` by authored knot name, regardless of path sharing.
    pub fn required_sink(&self, name: &str) -> Result<OutputHandle, RecipeResolveError> {
        Ok(OutputHandle {
            owner: self.owner,
            output: self.plan.sink(name)?,
        })
    }

    /// Read the current output level without settling or looking through events.
    /// In-place restore preserves this handle. Another instance rejects it.
    #[inline]
    pub fn signal(&self, handle: OutputHandle) -> Result<Signal, HandleError> {
        self.ensure_owner(handle.owner, "output")?;
        Ok(StateRef::from(self).signal(handle.output))
    }
}
