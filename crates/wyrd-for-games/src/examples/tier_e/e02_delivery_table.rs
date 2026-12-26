//! # E02: Price a delivery
//!
//! The freight desk maintains a table of adjustments. Every fact in a row
//! must hold. The last applicable row wins, so a waiver can cancel a penalty.
//! The graph defines each fact once, regardless of how many rows use it.
//!
//! ```
//! use wyrd::{from_level, validate_report, weave, Budget, HostTime};
//!
//! enum Fact { Loaded, Early, Chilled, Spoiled, Insured }
//! use Fact::*;
//! const RATES: &[(&str, &[Fact], i32)] = &[
//!     ("base",    &[Loaded],                    8),
//!     ("express", &[Loaded, Early],            15),
//!     ("cold",    &[Loaded, Early, Chilled],   22),
//!     ("loss",    &[Loaded, Spoiled],         -12),
//!     ("waiver",  &[Loaded, Spoiled, Insured], 0),
//! ];
//!
//! weave! {
//!     mod freight {
//!         id: "delivery";
//!         senses {
//!             stock, reserved, day, due: Count;
//!             heat: Level;
//!             broken_seal, insured: Bool;
//!         }
//!         knots {
//!             units = stock - reserved;
//!             rate = last from RATES {
//!                 Fact::Loaded  => units > 0;
//!                 Fact::Early   => day <= due;
//!                 Fact::Chilled => heat < 0.25;
//!                 Fact::Spoiled => any(broken_seal, heat >= 0.75);
//!                 Fact::Insured => insured;
//!             } else 0;
//!             gross = rate.out * units;
//!             net = if rate.matched && day > due { gross - 3 } else { gross };
//!         }
//!         threads {
//!             net          -> amount: Count;
//!             rate.matched -> priced: Bool;
//!         }
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // In a content check, inspect soft warnings before expanding the table.
//! let report = validate_report(&freight::weave()?, &Budget::default())?;
//! for warning in report.warnings { eprintln!("{warning}"); }
//!
//! let mut desk = freight::bind()?;
//! let time = HostTime { tick: 9 };
//! let cargo = freight::Senses {
//!     stock: 7, reserved: 5, day: 4, due: 4,
//!     heat: from_level(0.125), broken_seal: false, insured: false,
//! };
//! assert_eq!(desk.eval(time, &cargo)?.amount, 44);
//! let late = freight::Senses { day: 5, ..cargo };
//! assert_eq!(desk.eval(time, &late)?.amount, 13);
//! let loss = freight::Senses { broken_seal: true, ..cargo };
//! assert_eq!(desk.eval(time, &loss)?.amount, -24);
//! let waiver = desk.eval(time, &freight::Senses { insured: true, ..loss })?;
//! assert_eq!((waiver.amount, waiver.priced), (0, true));
//! // Nothing to ship: even a late delivery incurs no fee.
//! let empty = desk.eval(time, &freight::Senses { stock: 5, ..late })?;
//! assert_eq!((empty.amount, empty.priced), (0, false));
//! # Ok(())
//! # }
//! ```
//!
//! `last from` accepts a path to a borrowed `&[(&str, &[Fact], i32)]` table.
//! Use unique row labels and qualified variants in the mapping. Rust checks
//! that the mapping covers every variant. An empty fact list always matches;
//! an empty table selects the fallback and clears `.matched`.
//!
//! Bind once for the whole table. Changing a shipment only needs another
//! `eval`, even at the same tick. Changing a row requires rebuilding the
//! graph. Binding can combine rows into a single scan, but the full graph
//! still counts toward the budget. This example crosses the soft depth
//! threshold and stays within the default hard limits.
//!
//! For rows loaded at run time, use [`Composer::last_from`](crate::Composer::last_from)
//! inside [`Weave::compose`](crate::Weave::compose).
//!
//! Next: [E03: Operate a lock](super::e03_canal_lock).
