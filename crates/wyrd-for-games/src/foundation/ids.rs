//! Graph indices, host time and the seed for a runtime's random stream.
//!
//! Converting from `usize` checks only the integer width. Unlike the handles
//! returned by [`crate::Runtime`], these indices carry no owner or bounds.

/// Knot index in [`crate::Weave::knots`] order, not execution order.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
pub struct KnotId(u16);

/// Index into a knot kind's [`crate::ports_of`] table.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
pub struct PortSlot(u8);

/// Thread index for diagnostics and tooling.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
pub struct ThreadId(u16);

/// Host-owned PRNG seed for `Random` knots (mixed with weave id at bind).
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub struct Seed(pub u64);

/// Host frame label. Timers and delays advance once per [`crate::Runtime::loom`]
/// call, even when the host repeats a tick or skips ahead.
#[derive(Copy, Clone, Eq, PartialEq, Debug, Default)]
pub struct HostTime {
    /// Frame index passed to [`crate::Runtime::begin_frame`].
    pub tick: u64,
}

macro_rules! dense_id {
    ($ty:ident, $raw:ty) => {
        impl $ty {
            /// Return the compact numeric representation.
            pub const fn get(self) -> $raw {
                self.0
            }
        }

        impl TryFrom<usize> for $ty {
            type Error = core::num::TryFromIntError;

            fn try_from(value: usize) -> Result<Self, Self::Error> {
                Ok(Self(<$raw>::try_from(value)?))
            }
        }

        impl From<$ty> for usize {
            fn from(value: $ty) -> Self {
                usize::from(value.0)
            }
        }
    };
}

dense_id!(KnotId, u16);
dense_id!(PortSlot, u8);
dense_id!(ThreadId, u16);

impl KnotId {
    pub(crate) const fn from_raw(index: u16) -> Self {
        Self(index)
    }
}

impl PortSlot {
    /// Construct a slot without checking that it exists on a particular kind.
    pub const fn new(value: u8) -> Self {
        Self(value)
    }
}
