//! # E03: Operate a lock
//!
//! Keep `open` high for two frames, including the frame that starts the timer.
//! `EmitCommand` requests admission on the rising edge of `hold.active`.
//! After restore, `open` is still true on the second frame, but the outbox
//! contains no new command.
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
//! A persistent binding has no `eval` method. `sample` begins a frame and
//! clears the previous outbox. After `loom`, read `signals()` and apply the
//! commands in outbox order before sampling again. Commands follow graph
//! evaluation order, which can differ from declaration order.
//!
//! In persistent mode, connect explicit catalog ports in `threads`; the
//! builder checks their domains. A stateless declaration rejects explicit
//! catalog knots:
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
//! Next: [E04: Preview a photo booth's next frame](super::e04_state_views).
