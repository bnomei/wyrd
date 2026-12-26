//! # E03: Operate a lock
//!
//! A canal gate stays open for two ticks after an eligible request. The host
//! admits one vessel on the rising edge, even though the signal stays high.
//! `mode: persistent;` gives the host explicit control of each settle.
//!
//! ```
//! use wyrd::{weave, HostTime, TimerMode};
//!
//! weave! {
//!     mod gate {
//!         id: "canal";
//!         mode: persistent;
//!         senses { request, clear, equalized: Bool; }
//!         knots {
//!             admit = all(request, clear, equalized);
//!             hold = KnotKind::timer(TimerMode::PulseHold, 2);
//!             notify = KnotKind::emit_command("admit");
//!         }
//!         threads {
//!             admit       -> hold.start;
//!             hold.active -> notify.trigger;
//!             hold.active -> open: Bool;
//!         }
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut lock = gate::bind()?;
//! let arrival = gate::Senses { request: true, clear: true, equalized: true };
//! lock.sample(HostTime { tick: 7 }, &arrival)?;
//! lock.loom();
//! assert!(lock.signals()?.open);
//! let runtime = lock.runtime();
//! let command = runtime.outbox().emits()[0];
//! assert_eq!(runtime.cmd_name(command.cmd)?, "admit");
//!
//! // Save only after the host has applied the command.
//! let checkpoint = runtime.snapshot();
//! let mut resumed = gate::bind()?;
//! resumed.runtime_mut().restore(&checkpoint)?;
//! let idle = gate::Senses { request: false, ..arrival };
//! resumed.sample(HostTime { tick: 8 }, &idle)?;
//! resumed.loom();
//! assert!(resumed.signals()?.open);
//! assert!(resumed.runtime().outbox().emits().is_empty());
//! # Ok(())
//! # }
//! ```
//!
//! `sample` begins a frame, clearing the previous outbox. `loom` settles one
//! pass. Read `signals()` and apply commands in outbox order before sampling
//! again. Commands follow graph evaluation order, which can differ from the
//! order of the declarations. Connect explicit catalog ports in `threads`;
//! the builder checks their domains. A persistent binding has no `eval` method.
//!
//! A stateless declaration rejects explicit catalog knots:
//!
//! ```compile_fail
//! wyrd::weave! {
//!     mod invalid {
//!         id: "invalid";
//!         senses {}
//!         knots { start = KnotKind::OnStart; }
//!         threads { start.out -> first: Bool; }
//!     }
//! }
//! ```
//!
//! Return to the [examples index](crate::examples).
