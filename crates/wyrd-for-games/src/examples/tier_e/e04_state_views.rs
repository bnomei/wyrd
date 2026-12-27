//! # E04: Preview a photo booth's next frame
//!
//! A button press lights a lamp for two frames and requests one print. The
//! lamp can stay lit without another print. Read its level with `signals()`,
//! inspect the timer with `view()`, and count prints only on accepted frames.
//!
//! ```
//! use wyrd::{weave, HostTime, TimerMode};
//!
//! weave! {
//!     mod booth {
//!         id: "photo-booth";
//!         mode: persistent;
//!         senses { pressed: Bool; }
//!         knots {
//!             flash = KnotKind::timer(TimerMode::PulseHold, 2);
//!             printer = KnotKind::emit_command("print");
//!         }
//!         threads {
//!             pressed      -> flash.start;
//!             pressed      -> printer.trigger;
//!             flash.active -> lit: Bool;
//!         }
//!         view {
//!             tick;
//!             held(pressed);
//!             signal(lit);
//!             remaining(flash) -> left;
//!         }
//!     }
//! }
//!
//! # extern crate alloc;
//! # #[derive(Debug)] struct LessonError { _message: alloc::string::String }
//! # impl<E: core::fmt::Display> From<E> for LessonError {
//! #     fn from(e: E) -> Self { Self { _message: alloc::format!("{e}") } }
//! # }
//! # fn main() -> Result<(), LessonError> {
//! let mut booth = booth::bind()?;
//! let press = booth::Senses { pressed: true };
//! let idle = booth::Senses { pressed: false };
//! booth.sample(HostTime { tick: 1 }, &press)?;
//! booth.loom();
//! assert!(booth.signals()?.lit);
//! assert_eq!(booth.view()?, booth::View {
//!     tick: 1, pressed: true, lit: true, left: 1,
//! });
//! let mut prints = booth.runtime().outbox().emits().len();
//! assert_eq!(prints, 1);
//!
//! // Accept the release. The lamp is still lit on the timer's last frame.
//! booth.sample(HostTime { tick: 2 }, &idle)?;
//! booth.loom();
//! let accepted = booth.view()?;
//! assert_eq!((accepted.lit, accepted.left), (true, 0));
//! assert!(booth.runtime().outbox().emits().is_empty());
//! let mut save = booth.runtime().snapshot();
//!
//! // Stage another press. Reading the save does not change the live frame.
//! let next = HostTime { tick: 3 };
//! booth.sample(next, &press)?;
//! booth.loom();
//! assert_eq!(booth.view_at(&save)?, accepted);
//! assert_eq!(booth.view()?.left, 1);
//! assert_eq!(booth.runtime().outbox().emits().len(), 1);
//!
//! // Out of paper: reject the proposal before applying either effect.
//! booth.runtime_mut().restore(&save)?;
//! assert_eq!(booth.view()?, accepted);
//! assert!(booth.signals()?.lit);
//! assert!(booth.runtime().outbox().signals().is_empty());
//! assert!(booth.runtime().outbox().emits().is_empty());
//!
//! // A clean run goes straight from the save to idle, without the proposal.
//! let mut clean = booth::bind()?;
//! clean.runtime_mut().restore(&save)?;
//! clean.sample(next, &idle)?;
//! clean.loom();
//!
//! // Retry the same tick as idle. Only now reuse the checkpoint buffer.
//! booth.sample(next, &idle)?;
//! booth.loom();
//! prints += booth.runtime().outbox().emits().len();
//! assert_eq!(prints, 1);
//! booth.runtime().snapshot_into(&mut save);
//! assert_eq!(save, clean.runtime().snapshot());
//!
//! // A separate display can read just two fields from the accepted save.
//! wyrd::view! {
//!     mod display { tick; signal(lit): Bool; }
//! }
//! let plan = booth.runtime().compiled();
//! let reader = display::bind(&plan)?;
//! let saved = reader.read(plan.checked_state(&save)?)?;
//! assert_eq!((saved.tick, saved.lit), (3, false));
//! # Ok(())
//! # }
//! ```
//!
//! Only `mode: persistent;` accepts a `view` block after `threads`. It infers
//! the domains of held senses and signals. A standalone `view!` spells them out.
//!
//! A view selects fields. Comparing the full [`RuntimeState`](crate::RuntimeState)
//! also checks hidden state such as the printer's previous trigger.
//! Restore clears the outbox, but it cannot undo a print the host already sent.
//!
//! Return to the [examples index](crate::examples).
