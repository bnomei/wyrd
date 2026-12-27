//! Learn Wyrd through small, ordered, executable examples.
//!
//! Start at [`tier_a::a01_hello_invert`] and follow the “Next” links. Each
//! lesson includes a doctest built from Wyrd's public API.
//!
//! | Tier | What you learn |
//! | --- | --- |
//! | [`tier_a`] | Weaves, binding, frames, host ticks, and validation |
//! | [`tier_b`] | Reusable patterns and common stateful building blocks |
//! | [`tier_c`] | Puzzle logic, numeric signals, commands, and typed wires |
//! | [`tier_d`] | A chamber graph, host-owned effects, checkpoints, and presets |
//! | `tier_e` | Named declarations, rule tables, persistent graphs, and state views (feature `declarations`) |
//!
//! Wyrd produces signals and command requests. Your game remains responsible for
//! movement, collision, animation, scene changes, and persistence.

pub mod tier_a;
pub mod tier_b;
pub mod tier_c;
pub mod tier_d;
#[cfg(feature = "declarations")]
pub mod tier_e;
