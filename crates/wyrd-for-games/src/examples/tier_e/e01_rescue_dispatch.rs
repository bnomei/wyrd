//! # E01: Dispatch a rescue crew
//!
//! Each route needs staff and fuel for the round trip. In a storm, a ready
//! inland route takes precedence over the direct route even if it scores
//! less. Only a bid that beats `standing` can replace the current assignment.
//!
//! ```
//! use wyrd::{pattern, weave, HostTime};
//!
//! pattern! {
//!     mod route {
//!         id: "route";
//!         senses { fuel, distance: Count; staffed: Bool; }
//!         knots {
//!             reserve = fuel - distance * 2;
//!             ready = staffed && reserve >= 0;
//!         }
//!         exports {
//!             ready   -> ready: Bool;
//!             reserve -> spare: Count;
//!         }
//!     }
//! }
//!
//! weave! {
//!     pub mod director {
//!         id: "rescue";
//!         senses {
//!             fuel, distance, standing: Count;
//!             crew, pilot, storm, closed: Bool;
//!         }
//!         patterns {
//!             direct = route { fuel, distance, staffed: crew };
//!             inland = route { fuel, distance: distance + 2, staffed: pilot };
//!         }
//!         knots {
//!             bid = last {
//!                 direct_run: direct.ready          => direct.spare + 10;
//!                 sheltered:  storm && inland.ready => inland.spare + 4;
//!                 cancelled:  closed                => 0;
//!             } else 0;
//!             replace = bid.matched && !closed && bid.out > standing;
//!         }
//!         threads {
//!             bid.out     -> score: Count;
//!             bid.matched -> considered: Bool;
//!             replace     -> assign: Bool;
//!         }
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut director = director::bind()?;
//! let time = HostTime { tick: 40 };
//! let launch = director::Senses {
//!     fuel: 12, distance: 3, standing: 6,
//!     crew: true, pilot: true, storm: true, closed: false,
//! };
//! let first = director.eval(time, &launch)?;
//! assert_eq!((first.score, first.assign), (6, false)); // Tie: keep the incumbent.
//! let closed = director.eval(time, &director::Senses { closed: true, ..launch })?;
//! let empty = director.eval(time, &director::Senses { fuel: 1, ..launch })?;
//! assert_eq!((closed.score, closed.considered), (0, true));
//! assert_eq!((empty.score, empty.considered), (0, false));
//! assert_eq!(director.eval(time, &launch)?, first);
//! # Ok(())
//! # }
//! ```
//!
//! `last` selects the last true row in source order. A closed harbour always
//! matches `cancelled`, so `considered` is true even though the score is zero.
//! When no row matches, the fallback also scores zero but `considered` is false.
//!
//! The optional row labels name selections in the graph. Each pattern instance
//! gets its own prefix, as in `inland/reserve`. The host can call `eval` with
//! several candidates on one tick and decides when to update `standing`.
//!
//! Next: [E02: Price a delivery](super::e02_delivery_table).
