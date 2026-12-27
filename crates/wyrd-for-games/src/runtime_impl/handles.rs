//! Handles identify endpoints in one [`crate::Runtime`] instance.
//!
//! In-place restore preserves ownership. Even runtimes sharing a compiled
//! weave have different owners, so checked access with another instance's
//! handle returns [`crate::HandleError::ForeignRuntime`].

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
