//! Tier E: named graph declarations.
//!
//! Enable `declarations` on `wyrd-for-games`. The named forms of [`weave!`](crate::weave)
//! and [`pattern!`](crate::pattern) compile to ordinary [`Composer`](crate::Composer)
//! calls. Place the declaration at module scope. Write `pub mod` to share it.
//!
//! | Lesson | What belongs in the graph? |
//! | --- | --- |
//! | [E01: Dispatch a rescue crew](e01_rescue_dispatch) | Two instances of one pattern, an ordered choice and a tie rule |
//! | [E02: Price a delivery](e02_delivery_table) | A table of overlapping conditions, including a penalty and a waiver |
//! | [E03: Operate a lock](e03_canal_lock) | A timed response, an edge-triggered command and a checkpoint |
//! | [E04: Preview a photo booth's next frame](e04_state_views) | Typed state views, staged effects and a retry from the last accepted frame |
//!
//! Each named `weave!` module exposes `weave()` for inspection, `bind()` for
//! default limits and `bind_with(opts)` for explicit [`BindOpts`](crate::BindOpts).
//! Binding resolves the handles once. `Senses` and `Signals` expose `Bool` as
//! `bool`, `Count` as `i32` and `Level` as the active [`Signal`](crate::Signal).
//! Use [`from_level`](crate::from_level) for host levels. Counts still have the
//! precision of the selected signal path; see [`from_count`](crate::from_count).
//!
//! Use `eval` for independent decisions, even on the same host tick. With
//! `mode: persistent;`, each `sample` and `loom` pair advances the graph by
//! one frame. Read its signals and commands before sampling again.
//!
//! Check graph limits with [`validate_report`](crate::validate_report).
//! A sense wired to twelve distinct comparisons has a fan-out of twelve,
//! even when the rules share a table. To allow that fan-out for one binding,
//! start with `BindOpts::default()`, set `opts.budget.max_fan_out = 12` and
//! pass `opts` to `bind_with`.
//!
//! Declare inputs first, then optional pattern instances, then knots in dependency
//! order. `threads` exposes results to the host. Expressions build wires: `!`,
//! `&&`, `||`, `all`, `any`, comparisons, `+`, `-`, `*`, `/` and `if ... else`.
//! Both arms of `if` become graph inputs, so selecting a value does not pause
//! a timer on the other arm. Integer literals are counts and decimal literals
//! are levels. Comparing a count with a level fails at compile time:
//!
//! ```compile_fail
//! wyrd::weave! {
//!     mod invalid {
//!         id: "invalid";
//!         senses { fuel: Count; }
//!         knots { low = fuel < 0.5; }
//!         threads { low -> warn: Bool; }
//!     }
//! }
//! ```

pub mod e01_rescue_dispatch;
pub mod e02_delivery_table;
pub mod e03_canal_lock;
pub mod e04_state_views;
