//! Host input and output for a loom frame. [`PortWriter`] updates held
//! senses; [`Outbox`] borrows the effects of all settles in the frame.

use crate::foundation::{Signal, SignalDomain, ONE, ZERO};

use crate::runtime_impl::error::HandleError;
use crate::runtime_impl::handles::{CmdId, HostPathId, SenseId};

/// One `SignalOut` sample from a single settle pass.
#[derive(Copy, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "signal-i32", derive(Eq))]
pub struct SignalOutSample {
    /// Runtime-local id of the host path.
    pub path: HostPathId,
    /// Value in the `SignalOut` knot's declared domain.
    pub value: Signal,
}

/// One `EmitCommand` entry retained under the frame's emit cap.
#[derive(Copy, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "signal-i32", derive(Eq))]
pub struct Emit {
    /// Dense id for the interned `EmitCommand` name.
    pub cmd: CmdId,
    /// Value of the `payload` port, or zero if unwired.
    pub payload: Signal,
}

/// This frame's signal samples, retained commands and dropped-command count.
///
/// Each settle appends to each list in topological order. The next
/// [`Runtime::begin_frame`](crate::Runtime::begin_frame) clears both lists
/// and resets [`Self::dropped_emits`].
pub struct Outbox<'a> {
    pub(crate) signals: &'a [SignalOutSample],
    pub(crate) emits: &'a [Emit],
    pub(crate) dropped_emits: usize,
}

impl Outbox<'_> {
    /// One sample per `SignalOut` per settle, independent of the emit cap.
    pub fn signals(&self) -> &[SignalOutSample] {
        self.signals
    }

    /// Commands retained under the frame limit set at bind.
    pub fn emits(&self) -> &[Emit] {
        self.emits
    }

    /// Number of emits rejected by the configured cap in this frame.
    ///
    /// The count saturates at [`usize::MAX`].
    pub fn dropped_emits(&self) -> usize {
        self.dropped_emits
    }
}

/// Mutable host handle for writing dense sense values before loom.
pub struct PortWriter<'a> {
    pub(crate) owner: usize,
    pub(crate) sense_domains: &'a [Option<SignalDomain>],
    pub(crate) sense_values: &'a mut [Signal],
}

impl PortWriter<'_> {
    /// Set the value a `SignalIn` will supply on each settle until overwritten.
    ///
    /// # Errors
    ///
    /// Returns [`HandleError::ForeignRuntime`] for another runtime's handle,
    /// [`HandleError::InvalidSense`] for a missing or non-sense knot, or
    /// [`HandleError::DomainValue`] for a value outside the sense's domain.
    /// A rejected write leaves the previous value in place.
    #[inline]
    pub fn set_sense(&mut self, id: SenseId, value: Signal) -> Result<(), HandleError> {
        if id.owner != self.owner {
            return Err(HandleError::ForeignRuntime { handle: "sense" });
        }
        let i = usize::from(id.index);
        let Some(&Some(domain)) = self.sense_domains.get(i) else {
            return Err(HandleError::InvalidSense { sense: id });
        };
        if !domain_value_is_valid(domain, value) {
            return Err(HandleError::DomainValue { sense: id, domain });
        }
        self.sense_values[i] = value;
        Ok(())
    }
}

/// A runtime-local block of consecutive `SignalIn` knots in one domain.
/// `START` is a knot index, not a value slot.
#[cfg(feature = "declarations")]
pub struct SenseBlock<D, const START: usize, const N: usize> {
    owner: usize,
    domain: core::marker::PhantomData<D>,
}

#[cfg(feature = "declarations")]
impl<D: crate::WireDomain, const START: usize, const N: usize> SenseBlock<D, START, N> {
    /// Reject empty or out-of-bounds blocks and mismatched names or domains.
    /// Writes rely on this check and verify only the writer's owner for addressing.
    pub fn resolve(
        rt: &crate::Runtime,
        names: [&str; N],
    ) -> Result<Self, crate::RecipeResolveError> {
        if N == 0 || START.saturating_add(N) > rt.plan.sense_domains.len() {
            return Err(crate::RecipeResolveError::Invalid {
                endpoint: crate::RecipeEndpoint::SignalIn,
                name: "senses".into(),
                reason: "expected a nonempty block within the graph",
            });
        }
        for (expected, name) in (START..).zip(names) {
            let index = usize::from(rt.required_sense(name)?.get());
            if index != expected || rt.plan.sense_domains[index] != Some(D::DOMAIN) {
                return Err(crate::RecipeResolveError::Invalid {
                    endpoint: crate::RecipeEndpoint::SignalIn,
                    name: name.into(),
                    reason: "expected consecutive senses of the declared position and domain",
                });
            }
        }
        Ok(Self {
            owner: rt.owner,
            domain: core::marker::PhantomData,
        })
    }

    #[inline]
    fn slots<'a>(&self, writer: &'a mut PortWriter<'_>) -> Result<&'a mut [Signal], HandleError> {
        if self.owner != writer.owner {
            return Err(HandleError::ForeignRuntime { handle: "sense" });
        }
        Ok(&mut writer.sense_values[START..][..N])
    }
}

#[cfg(feature = "declarations")]
impl<const START: usize, const N: usize> SenseBlock<crate::Bool, START, N> {
    /// Write `ZERO` or `ONE`, including Q16 scaling on the integer path.
    #[inline]
    pub fn write(&self, writer: &mut PortWriter<'_>, values: [bool; N]) -> Result<(), HandleError> {
        self.slots(writer)?
            .copy_from_slice(&values.map(crate::foundation::from_bool));
        Ok(())
    }
}

#[cfg(feature = "declarations")]
impl<const START: usize, const N: usize> SenseBlock<crate::Count, START, N> {
    /// Encode whole counts at the precision of the active signal path.
    #[inline]
    pub fn write(&self, writer: &mut PortWriter<'_>, values: [i32; N]) -> Result<(), HandleError> {
        self.slots(writer)?
            .copy_from_slice(&values.map(crate::from_count));
        Ok(())
    }
}

#[cfg(feature = "declarations")]
impl<const START: usize, const N: usize> SenseBlock<crate::Level, START, N> {
    /// Accept every Q16 value. A non-finite `f32` stops the write at that
    /// field, retaining earlier writes and leaving the rest untouched.
    #[inline]
    pub fn write(
        &self,
        writer: &mut PortWriter<'_>,
        values: [Signal; N],
    ) -> Result<(), HandleError> {
        let slots = self.slots(writer)?;
        #[cfg(feature = "signal-f32")]
        if let Some(offset) = values.iter().position(|value| !value.is_finite()) {
            slots[..offset].copy_from_slice(&values[..offset]);
            return Err(HandleError::DomainValue {
                sense: SenseId::new(self.owner, (START + offset) as u16),
                domain: SignalDomain::Level,
            });
        }
        slots.copy_from_slice(&values);
        Ok(())
    }
}

#[inline]
pub(crate) fn domain_value_is_valid(domain: SignalDomain, value: Signal) -> bool {
    match domain {
        SignalDomain::Bool => value == ZERO || value == ONE,
        SignalDomain::Level => {
            #[cfg(feature = "signal-f32")]
            {
                value.is_finite()
            }
            #[cfg(feature = "signal-i32")]
            {
                true
            }
        }
        SignalDomain::Count => {
            #[cfg(feature = "signal-f32")]
            {
                value >= i32::MIN as f32
                    && value < 2_147_483_648.0
                    && value == (value as i32) as f32
            }
            #[cfg(feature = "signal-i32")]
            {
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authoring::Weave;
    use crate::foundation::{KnotKind, ONE};

    use crate::runtime_impl::bind::{BindOpts, Runtime};

    #[test]
    fn domain_values_are_checked_at_the_host_boundary() {
        assert!(domain_value_is_valid(SignalDomain::Bool, ZERO));
        assert!(domain_value_is_valid(SignalDomain::Bool, ONE));
        assert!(!domain_value_is_valid(
            SignalDomain::Bool,
            crate::foundation::from_count(2)
        ));

        #[cfg(feature = "signal-f32")]
        {
            assert!(domain_value_is_valid(SignalDomain::Level, 0.25));
            assert!(!domain_value_is_valid(SignalDomain::Level, f32::NAN));
            assert!(domain_value_is_valid(SignalDomain::Count, 42.0));
            assert!(!domain_value_is_valid(SignalDomain::Count, 1.5));
            assert!(!domain_value_is_valid(
                SignalDomain::Count,
                -2_147_483_904.0,
            ));
            assert!(!domain_value_is_valid(SignalDomain::Count, 2_147_483_648.0));
        }

        #[cfg(feature = "signal-i32")]
        {
            assert!(domain_value_is_valid(SignalDomain::Level, i32::MAX));
            assert!(domain_value_is_valid(SignalDomain::Count, i32::MIN));
        }
    }

    #[test]
    fn set_sense_oob_returns_error_without_mutation() {
        let mut b = Weave::builder("x").unwrap();
        let _k_c = b
            .knot("c", KnotKind::constant(ONE, SignalDomain::Bool))
            .unwrap();
        let weave = b.build().unwrap();
        let mut rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
        let mut other_builder = Weave::builder("other").unwrap();
        let _sense = other_builder
            .knot("sense", KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let other = Runtime::bind(other_builder.build().unwrap(), BindOpts::default()).unwrap();
        let invalid = other.sense_id("sense").unwrap();
        assert_eq!(
            rt.port_writer().set_sense(invalid, ONE),
            Err(HandleError::ForeignRuntime { handle: "sense" })
        );
        assert!(rt.outbox().signals().is_empty());
        assert!(rt.outbox().emits().is_empty());
    }

    #[test]
    fn set_sense_rejects_same_runtime_non_sense_and_domain_values() {
        let mut b = Weave::builder("domain-errors").unwrap();
        let _constant = b
            .knot("constant", KnotKind::constant(ONE, SignalDomain::Bool))
            .unwrap();
        let _bool_sense = b
            .knot("bool", KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let _count_sense = b
            .knot("count", KnotKind::signal_in(SignalDomain::Count))
            .unwrap();
        let mut rt = Runtime::bind(b.build().unwrap(), BindOpts::default()).unwrap();

        // Knot insertion order is dense at bind: constant=0, bool=1, count=2.
        let constant_as_sense = SenseId::new(rt.owner, 0);
        assert_eq!(
            rt.port_writer().set_sense(constant_as_sense, ONE),
            Err(HandleError::InvalidSense {
                sense: constant_as_sense
            })
        );

        let bool_id = SenseId::new(rt.owner, 1);
        assert_eq!(
            rt.port_writer()
                .set_sense(bool_id, crate::foundation::from_count(2)),
            Err(HandleError::DomainValue {
                sense: bool_id,
                domain: SignalDomain::Bool,
            })
        );

        #[cfg(feature = "signal-f32")]
        {
            let count_id = SenseId::new(rt.owner, 2);
            assert_eq!(
                rt.port_writer().set_sense(count_id, 1.5),
                Err(HandleError::DomainValue {
                    sense: count_id,
                    domain: SignalDomain::Count,
                })
            );
        }

        #[cfg(feature = "signal-i32")]
        {
            let count_id = SenseId::new(rt.owner, 2);
            rt.port_writer().set_sense(count_id, 1).unwrap();
        }
    }
}
