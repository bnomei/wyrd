//! # C04: Button cooldown
//!
//! Drive two signals from one press: `shot` for one frame and `cooling` for two.
//!
//! ```
//! use wyrd::{weave, tick_once, BindOpts, KnotKind, Runtime, ScriptedHost, SignalDomain, TimerMode, ONE, ZERO};
//! # fn value(runtime: &Runtime, path: &str) -> wyrd::Signal { let id = runtime.path_id(path).unwrap(); runtime.outbox().signals().iter().find(|s| s.path == id).unwrap().value }
//!
//! let weave = weave! {
//!     id: "c04";
//!     knots {
//!         button = KnotKind::signal_in(SignalDomain::Bool);
//!         edge = KnotKind::rising_from_zero();
//!         cooldown = KnotKind::timer(TimerMode::PulseHold, 2);
//!         shot = KnotKind::signal_out("shot", SignalDomain::Bool);
//!         cooling = KnotKind::signal_out("cooling", SignalDomain::Bool);
//!     }
//!     threads {
//!         button.out -> edge.in; edge.out -> cooldown.start;
//!         edge.out -> shot.in; cooldown.active -> cooling.in;
//!     }
//! }?;
//! let mut runtime = Runtime::bind(weave, BindOpts::default())?;
//! let button = runtime.required_sense("button")?;
//! let mut host = ScriptedHost::new();
//!
//! host.push_frame([(button, ONE)]);
//! tick_once(&mut host, &mut runtime)?;
//! assert_eq!(value(&runtime, "shot"), ONE);
//! assert_eq!(value(&runtime, "cooling"), ONE);
//! host.push_frame([(button, ONE)]);
//! tick_once(&mut host, &mut runtime)?;
//! assert_eq!(value(&runtime, "shot"), ZERO);
//! assert_eq!(value(&runtime, "cooling"), ONE);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! `cooling` reports the timer state; it does not block `shot`. The held
//! button produces no second shot because there is no new rising edge.
//! The host can use `cooling` to decide whether to accept another press.
//!
//! Next: [`c05_axis_digital`](super::c05_axis_digital).
