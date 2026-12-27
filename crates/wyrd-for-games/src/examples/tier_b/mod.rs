//! Tier B — reusable patterns and state.
//!
//! Use `pattern!` to reuse a timed pulse. Compare a stateless two-plate door
//! with flags, counters, and delays that remember earlier frames.

pub mod b01_monostable_pattern;
pub mod b02_two_plate_door;
pub mod b03_flag_toggle;
pub mod b04_counter_threshold;
pub mod b05_delayed_pulse;
