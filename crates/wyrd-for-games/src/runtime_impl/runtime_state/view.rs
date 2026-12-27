//! Bind declared fields to one executable plan. Reads check plan identity
//! once, then borrow the live or validated storage behind each field.

use super::{
    signal_from_wire, CompiledPlan, CompiledWeave, Ring, RuntimeState, State, StateRef, StateSlot,
};
use crate::foundation::{is_truthy, KnotId, KnotKind, Signal, SignalDomain};
use crate::runtime_impl::handles::OutputSlot;
use crate::{RecipeEndpoint, RecipeResolveError, RestoreError};
use alloc::boxed::Box;
use core::fmt;

/// Failure reading an already bound state view. Missing names, ambiguous
/// outputs and incompatible knot kinds instead fail when binding the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ViewError {
    /// The reader and source come from different compilations. Rebind the
    /// reader even if the two plans accept the same checkpoint format.
    ForeignPlan,
    /// The supplied checkpoint would also fail [`crate::Runtime::restore`].
    InvalidCheckpoint(RestoreError),
    /// Generated code requested a field outside its layout or of another kind.
    InvalidSelector,
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ForeignPlan => f.write_str("state view belongs to a different compiled weave"),
            Self::InvalidCheckpoint(err) => write!(f, "invalid checkpoint for state view: {err}"),
            Self::InvalidSelector => f.write_str("selector does not match the bound state view"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for ViewError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidCheckpoint(error) => Some(error),
            _ => None,
        }
    }
}

/// Samples waiting in a delay ring, next output first. A zero-tick delay
/// has no queued samples. Equality ignores physical ring position.
///
/// Consume the queue before mutating its source. A live queue borrows the
/// current frame, so it cannot be observed across a settle:
///
/// ```compile_fail,E0502
/// wyrd::view! { mod trace { queue(buffer); } }
///
/// fn read(reader: &trace::Reader, runtime: &mut wyrd::Runtime) {
///     let view = reader.read(&*runtime).unwrap();
///     runtime.loom();
///     let _ = view.buffer.len();
/// }
/// ```
#[derive(Clone, Copy)]
pub struct DelayQueue<'a>(&'a [Signal], &'a [Signal]);

impl<'a> DelayQueue<'a> {
    /// Number of samples held across settles.
    #[inline]
    pub fn len(&self) -> usize {
        self.0.len() + self.1.len()
    }

    /// Whether the delay passes its input through immediately.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Borrow both parts of the queue in playback order, without rotating it.
    #[inline]
    pub fn as_slices(&self) -> (&'a [Signal], &'a [Signal]) {
        (self.0, self.1)
    }

    /// Visit the samples in the order the delay will produce them.
    #[inline]
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = Signal> + 'a {
        self.0.iter().chain(self.1).copied()
    }
}

/// Edge-detector history in lexical knot-name order, from `previous(*)`.
#[derive(Clone, Copy)]
pub struct Edges<'a> {
    members: &'a [(Box<str>, StateSlot)],
    state: &'a State,
}

impl<'a> Edges<'a> {
    /// Number of rising, falling and change detectors in this plan.
    #[inline]
    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// Whether the plan contains no edge detectors.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// Visit each detector's authored name and most recent input sample.
    #[inline]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&'a str, Signal)> + 'a {
        let state = self.state;
        self.members
            .iter()
            .map(move |(name, at)| (name.as_ref(), state.knot(*at).prev_in))
    }
}

/// Delay queues in lexical knot-name order, from `queue(*)`.
#[derive(Clone, Copy)]
pub struct Queues<'a> {
    members: &'a [(Box<str>, Ring)],
    state: &'a State,
}

impl<'a> Queues<'a> {
    /// Number of delay knots, including zero-tick delays.
    #[inline]
    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// Whether the plan contains no delays.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// Visit each delay's authored name and borrowed queue.
    #[inline]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&'a str, DelayQueue<'a>)> + 'a {
        let state = self.state;
        self.members
            .iter()
            .map(move |(name, ring)| (name.as_ref(), state.queue(ring)))
    }
}

// Compare and display playback order independently of the backing buffers.
macro_rules! sequence_traits {
    ($name:ident) => {
        impl fmt::Debug for $name<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_list().entries(self.iter()).finish()
            }
        }
        impl PartialEq for $name<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.iter().eq(other.iter())
            }
        }
        #[cfg(feature = "signal-i32")]
        impl Eq for $name<'_> {}
    };
}

sequence_traits!(DelayQueue);
sequence_traits!(Edges);
sequence_traits!(Queues);

impl State {
    #[inline]
    fn queue(&self, ring: &Ring) -> DelayQueue<'_> {
        let (front, back) = self.samples(ring);
        DelayQueue(front, back)
    }
}

#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum Selector<'a> {
    Held(&'a str, SignalDomain),
    Signal(&'a str, SignalDomain),
    Sink(&'a str, SignalDomain),
    Latched(&'a str),
    Count(&'a str),
    Remaining(&'a str),
    Previous(&'a str),
    Queue(&'a str),
    Completed(&'a str),
    LastSample(&'a str),
    AnyHeld,
    AnyPrevious,
    MinCount,
    Edges,
    Queues,
}

enum Field {
    Held(KnotId),
    Signal(OutputSlot),
    Latched(StateSlot),
    Count(StateSlot),
    Remaining(StateSlot),
    Previous(StateSlot),
    Queue(Ring),
    Completed(StateSlot),
    LastSample(StateSlot),
    AnyHeld(Box<[KnotId]>),
    AnyPrevious(Box<[StateSlot]>),
    MinCount(Box<[StateSlot]>),
    Edges(Box<[(Box<str>, StateSlot)]>),
    Queues(Box<[(Box<str>, Ring)]>),
}

fn edge(kind: &KnotKind) -> bool {
    matches!(
        kind,
        KnotKind::RisingFromZero | KnotKind::FallingToZero | KnotKind::Change
    )
}

impl Selector<'_> {
    fn resolve(self, plan: &CompiledPlan) -> Result<Field, RecipeResolveError> {
        use RecipeEndpoint::{Knot, SignalIn, SignalOut};
        let kind = |id: KnotId| &plan.knots[usize::from(id)].kind;
        // Only named traces require lexical order.
        let members = |matches: fn(&KnotKind) -> bool| {
            let ids = (0..plan.knots.len()).map(|knot| KnotId::from_raw(knot as u16));
            ids.filter(move |&id| matches(kind(id)))
        };
        let states = |matches| members(matches).map(|id| plan.state_slot(id)).collect();
        let named = |matches: fn(&KnotKind) -> bool| {
            let all = plan.names.sorted.iter();
            all.filter(move |(_, id)| matches(kind(*id)))
                .map(|(name, id)| (Box::<str>::from(name.as_str()), plan.state_slot(*id)))
        };
        let (name, endpoint) = match self {
            Self::AnyHeld => {
                let senses = members(|k| matches!(k, KnotKind::SignalIn { .. }));
                return Ok(Field::AnyHeld(senses.collect()));
            }
            Self::AnyPrevious => return Ok(Field::AnyPrevious(states(edge))),
            Self::MinCount => {
                return Ok(Field::MinCount(states(|k| matches!(k, KnotKind::Counter))))
            }
            Self::Edges => return Ok(Field::Edges(named(edge).collect())),
            Self::Queues => {
                let delays = named(|k| matches!(k, KnotKind::Delay { .. }));
                let queues = delays.map(|(name, at)| (name, plan.ring(at)));
                return Ok(Field::Queues(queues.collect()));
            }
            Self::Signal(name, domain) | Self::Sink(name, domain) => {
                let output = if matches!(self, Self::Signal(..)) {
                    plan.output(name)?
                } else {
                    plan.sink(name)?
                };
                if !matches!(plan.knots[usize::from(output.knot)].kind, KnotKind::SignalOut { domain: d, .. } if d == domain)
                {
                    return Err(RecipeResolveError::Invalid {
                        endpoint: SignalOut,
                        name: name.into(),
                        reason: "output domain does not match the view",
                    });
                }
                return Ok(Field::Signal(output));
            }
            Self::Held(name, _) => (name, SignalIn),
            Self::Latched(name)
            | Self::Count(name)
            | Self::Remaining(name)
            | Self::Previous(name)
            | Self::Queue(name)
            | Self::Completed(name)
            | Self::LastSample(name) => (name, Knot),
        };
        let Some(id) = plan.names.get(name) else {
            return Err(RecipeResolveError::Missing {
                endpoint,
                name: name.into(),
            });
        };
        let at = plan.state_slot(id);
        Ok(match (self, kind(id)) {
            (Self::Held(_, d), KnotKind::SignalIn { domain }) if d == *domain => Field::Held(id),
            (Self::Latched(_), KnotKind::Flag { .. }) => Field::Latched(at),
            (Self::Count(_), KnotKind::Counter) => Field::Count(at),
            (Self::Remaining(_), KnotKind::Timer { .. }) => Field::Remaining(at),
            (Self::Previous(_), k) if edge(k) => Field::Previous(at),
            (Self::Completed(_), KnotKind::OnStart) => Field::Completed(at),
            (Self::LastSample(_), KnotKind::Random { .. }) => Field::LastSample(at),
            (Self::Queue(_), KnotKind::Delay { .. }) => Field::Queue(plan.ring(at)),
            _ => {
                return Err(RecipeResolveError::Invalid {
                    endpoint,
                    name: name.into(),
                    reason: "knot kind or domain does not match the view",
                })
            }
        })
    }
}

#[doc(hidden)]
pub struct ViewLayout<const N: usize> {
    plan: CompiledWeave,
    fields: [Field; N],
}

impl<const N: usize> ViewLayout<N> {
    pub fn bind(
        plan: &CompiledWeave,
        selectors: [Selector<'_>; N],
    ) -> Result<Self, RecipeResolveError> {
        let mut fields = core::array::from_fn(|_| Field::Count(StateSlot::default()));
        for (slot, selector) in fields.iter_mut().zip(selectors) {
            *slot = selector.resolve(&plan.plan)?;
        }
        Ok(Self {
            plan: plan.clone(),
            fields,
        })
    }

    #[inline]
    pub fn checked_state<'a>(&'a self, save: &'a RuntimeState) -> Result<StateRef<'a>, ViewError> {
        self.plan
            .checked_state(save)
            .map_err(ViewError::InvalidCheckpoint)
    }

    #[inline]
    pub fn read<'a>(&'a self, source: impl Into<StateRef<'a>>) -> Result<ViewFrame<'a>, ViewError> {
        let state = source.into();
        // Renaming a knot can preserve the fingerprint but change a selector.
        if !core::ptr::eq(self.plan.plan.as_ref(), state.plan) {
            return Err(ViewError::ForeignPlan);
        }
        Ok(ViewFrame {
            fields: &self.fields,
            state,
        })
    }
}

#[doc(hidden)]
pub struct ViewFrame<'a> {
    fields: &'a [Field],
    state: StateRef<'a>,
}

// The proc macro supplies field ordinals, never source addresses. A malformed
// call cannot reinterpret a counter as a random sample or index a foreign row.
macro_rules! read_field {
    ($method:ident -> $ty:ty, $variant:ident($field:ident), $source:ident => $value:expr) => {
        #[inline]
        pub fn $method(&self, index: usize) -> Result<$ty, ViewError> {
            let Some(Field::$variant($field)) = self.fields.get(index) else {
                return Err(ViewError::InvalidSelector);
            };
            let $source = self.state.state;
            Ok($value)
        }
    };
}

impl<'a> ViewFrame<'a> {
    #[inline]
    pub fn tick(&self) -> u64 {
        self.state.state.tick
    }

    read_field!(held -> Signal, Held(id), s => s.sense_values[usize::from(*id)]);
    read_field!(signal -> Signal, Signal(out), s => s.signal(*out));
    read_field!(latched -> bool, Latched(at), s => s.knot(*at).flag);
    read_field!(count -> i32, Count(at), s => s.knot(*at).counter);
    read_field!(remaining -> u16, Remaining(at), s => s.knot(*at).timer_left);
    read_field!(previous -> Signal, Previous(at), s => s.knot(*at).prev_in);
    read_field!(completed -> bool, Completed(at), s => s.knot(*at).on_start_done);
    read_field!(last_sample -> Signal, LastSample(at), s => signal_from_wire(s.knot(*at).counter as u32));
    read_field!(queue -> DelayQueue<'a>, Queue(ring), s => s.queue(ring));
    read_field!(any_held -> bool, AnyHeld(ids), s => ids.iter().any(|&id| is_truthy(s.sense_values[usize::from(id)])));
    read_field!(any_previous -> bool, AnyPrevious(all), s => all.iter().any(|&at| is_truthy(s.knot(at).prev_in)));
    read_field!(min_count -> Option<i32>, MinCount(all), s => all.iter().map(|&at| s.knot(at).counter).min());
    read_field!(edges -> Edges<'a>, Edges(members), s => Edges { members, state: s });
    read_field!(queues -> Queues<'a>, Queues(members), s => Queues { members, state: s });
}
