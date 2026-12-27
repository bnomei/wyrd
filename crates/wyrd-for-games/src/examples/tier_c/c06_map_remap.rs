//! # C06: Remap a range
//!
//! Map the input counts 0 and 1 to output counts 0 and 10.
//!
//! ```
//! use wyrd::{
//!     from_count, tick_once, weave, BindOpts, KnotKind, Runtime, ScriptedHost, SignalDomain, ONE,
//!     ZERO,
//! };
//!
//! let weave = weave! {
//!     id: "c06";
//!     knots {
//!         input as "in" = KnotKind::signal_in(SignalDomain::Count);
//!         map = KnotKind::Map {
//!             domain: SignalDomain::Count,
//!             in_min: ZERO,
//!             in_max: ONE,
//!             out_min: ZERO,
//!             out_max: from_count(10),
//!         };
//!         output = KnotKind::signal_out("scaled", SignalDomain::Count);
//!     }
//!     threads { input.out -> map.in; map.out -> output.in; }
//! }?;
//! let mut runtime = Runtime::bind(weave, BindOpts::default())?;
//! let input = runtime.required_sense("in")?;
//! let mut host = ScriptedHost::new();
//! host.push_frame([(input, ONE)]);
//! tick_once(&mut host, &mut runtime)?;
//! assert_eq!(runtime.outbox().signals()[0].value, from_count(10));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! `Map` changes the scale, not the signal domain. Both ports carry `Count`.
//! [A05](crate::examples::tier_a::a05_invalid_map_validation) shows what
//! happens when the input range is reversed.
//!
//! Next: [`c07_digitize_steps`](super::c07_digitize_steps).
