//! Classify knots for scheduling and specialize arithmetic at bind time.
//!
//! Pure runs specialize by operation, gate width and numeric domain. Steps
//! handle knot state, commands and arithmetic plans. `SignalOut` needs only
//! a source slot and a path, so it bypasses step dispatch.

#[cfg(feature = "signal-i32")]
use crate::foundation::signal::div_u64;
use crate::foundation::{
    CalcOp, CompareOp, FlagPriority, KnotKind, PortSlot, Signal, SignalDomain, TimerMode,
};

/// Exact i32 affine-map execution plan built once at bind.
///
/// The input and output spans are reduced by their greatest common divisor before
/// settle. Offsets, spans and both remaining factors fit in `u32`, so their per-tick
/// product fits in `u64` even for full-domain maps. That avoids `i128` helpers on
/// 32-bit constrained targets while retaining truncation-toward-zero for descending
/// output ranges.
#[cfg(feature = "signal-i32")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum I32MapPlan {
    Constant {
        out_min: Signal,
    },
    Unit {
        in_min: Signal,
        in_max: Signal,
        out_min: Signal,
        descending: bool,
    },
    Scale {
        in_min: Signal,
        in_max: Signal,
        out_min: Signal,
        multiplier: u32,
        descending: bool,
    },
    Shift {
        in_min: Signal,
        in_max: Signal,
        out_min: Signal,
        multiplier: u32,
        shift: u32,
        descending: bool,
    },
    Divide {
        in_min: Signal,
        in_max: Signal,
        out_min: Signal,
        out_max: Signal,
        multiplier: u32,
        divisor: u32,
    },
}

#[cfg(feature = "signal-i32")]
impl I32MapPlan {
    fn from_ranges(in_min: Signal, in_max: Signal, out_min: Signal, out_max: Signal) -> Self {
        let den = in_max.abs_diff(in_min);
        let span = out_max.abs_diff(out_min);
        if den == 0 || span == 0 {
            return Self::Constant { out_min };
        }

        let descending = out_max < out_min;
        let gcd = gcd_u32(den, span);
        let multiplier = span / gcd;
        let divisor = den / gcd;

        if divisor == 1 {
            if multiplier == 1 {
                Self::Unit {
                    in_min,
                    in_max,
                    out_min,
                    descending,
                }
            } else {
                Self::Scale {
                    in_min,
                    in_max,
                    out_min,
                    multiplier,
                    descending,
                }
            }
        } else if divisor.is_power_of_two() {
            Self::Shift {
                in_min,
                in_max,
                out_min,
                multiplier,
                shift: divisor.trailing_zeros(),
                descending,
            }
        } else {
            Self::Divide {
                in_min,
                in_max,
                out_min,
                out_max,
                multiplier,
                divisor,
            }
        }
    }

    #[inline]
    pub(crate) fn map(self, input: Signal) -> Signal {
        match self {
            Self::Constant { out_min } => out_min,
            Self::Unit {
                in_min,
                in_max,
                out_min,
                descending,
            } => offset_from(out_min, input_offset(input, in_min, in_max), descending),
            Self::Scale {
                in_min,
                in_max,
                out_min,
                multiplier,
                descending,
            } => offset_from(
                out_min,
                input_offset(input, in_min, in_max) * multiplier,
                descending,
            ),
            Self::Shift {
                in_min,
                in_max,
                out_min,
                multiplier,
                shift,
                descending,
            } => {
                let product =
                    u64::from(input_offset(input, in_min, in_max)) * u64::from(multiplier);
                offset_from(out_min, (product >> shift) as u32, descending)
            }
            Self::Divide {
                in_min,
                in_max,
                out_min,
                out_max,
                multiplier,
                divisor,
            } => {
                // Inputs often rest at an end of the range, where the output is authored.
                if input <= in_min {
                    return out_min;
                }
                if input >= in_max {
                    return out_max;
                }
                let product = u64::from(input.abs_diff(in_min)) * u64::from(multiplier);
                let offset = div_u64(product, u64::from(divisor)) as u32;
                offset_from(out_min, offset, out_max < out_min)
            }
        }
    }
}

/// Integer quantizer. Bind collapses a zero input span or `steps <= 1`
/// to a single point so the endpoint checks bypass both divisions.
#[cfg(feature = "signal-i32")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct I32DigitizePlan {
    in_min: Signal,
    in_max: Signal,
    out_min: Signal,
    out_max: Signal,
    steps: u16,
}

#[cfg(feature = "signal-i32")]
impl I32DigitizePlan {
    #[inline]
    pub(crate) fn digitize(self, input: Signal) -> Signal {
        if input <= self.in_min {
            return self.out_min;
        }
        if input >= self.in_max {
            return self.out_max;
        }
        let steps = u64::from(self.steps);
        let den = u64::from(self.in_max.abs_diff(self.in_min));
        // Below `in_max` the bin is at most `steps - 1`.
        let bin = div_u64(u64::from(input.abs_diff(self.in_min)) * steps, den);
        let span = u64::from(self.out_max.abs_diff(self.out_min));
        let offset = div_u64(bin * span, steps - 1) as u32;
        offset_from(self.out_min, offset, self.out_max < self.out_min)
    }
}

/// Distance of `input` above `in_min` after clamping it to the input range.
#[cfg(feature = "signal-i32")]
#[inline]
fn input_offset(input: Signal, in_min: Signal, in_max: Signal) -> u32 {
    input.min(in_max).max(in_min).abs_diff(in_min)
}

/// `offset` never exceeds the output span, so the wrapped sum is the exact output.
#[cfg(feature = "signal-i32")]
#[inline]
fn offset_from(out_min: Signal, offset: u32, descending: bool) -> Signal {
    if descending {
        out_min.wrapping_sub(offset as i32)
    } else {
        out_min.wrapping_add(offset as i32)
    }
}

#[cfg(feature = "signal-i32")]
fn gcd_u32(mut lhs: u32, mut rhs: u32) -> u32 {
    while rhs != 0 {
        let remainder = lhs % rhs;
        lhs = rhs;
        rhs = remainder;
    }
    lhs
}

/// Dispatch loop for a run of scheduled operations. Kinds before [`Self::Scan`]
/// are fixed-width pure operations with one output each.
///
/// Derived ordering sets the execution order within a dependency round.
/// A reader whose kind sorts before its producer needs another round.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RunKind {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    /// Any nonzero value to one.
    Truthy,
    Not,
    And2,
    And3,
    And4,
    Or2,
    Or3,
    Or4,
    Xor,
    Select,
    AddCount,
    AddLevel,
    SubCount,
    SubLevel,
    MulCount,
    MulLevel,
    DivCount,
    DivLevel,
    AbsCount,
    AbsLevel,
    NegCount,
    NegLevel,
    SqrtCount,
    SqrtLevel,
    Clamp,
    BoolToCount,
    LevelToCount,
    CountToLevel,
    Identity,
    /// Produce a private row index and a Boolean match bit for a choice.
    Scan,
    /// Copy the value of a scan's winning row.
    Pick,
    /// Knots with state, effects or a bind-time plan.
    Steps,
}

impl RunKind {
    /// Source slots per [`Operation::Pure`], including parameter constants.
    /// Scans, picks and steps use their own tables instead of this stride.
    pub(crate) fn width(self) -> usize {
        match self {
            Self::And4 | Self::Or4 => 4,
            Self::And3 | Self::Or3 | Self::Select | Self::Clamp => 3,
            Self::Truthy
            | Self::Not
            | Self::AbsCount
            | Self::AbsLevel
            | Self::NegCount
            | Self::NegLevel
            | Self::SqrtCount
            | Self::SqrtLevel
            | Self::BoolToCount
            | Self::LevelToCount
            | Self::CountToLevel
            | Self::Identity => 1,
            _ => 2,
        }
    }
}

/// Only [`Self::Pure`] can be deferred when a choice bypasses an intermediate.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Operation {
    /// Parameter constants occupy source slots after the first input.
    Pure(RunKind, [Option<Signal>; 2]),
    Step(KindTag),
    /// Sample its input after the last loom run, without waiting for deferred ports.
    SignalOut,
}

impl Operation {
    /// `None` for Constant, SignalIn and OnStart, which are seeded instead of evaluated.
    /// `wired` reports whether an input slot has a thread.
    pub(crate) fn from_kind(k: &KnotKind, wired: impl Fn(u8) -> bool) -> Option<Self> {
        use SignalDomain::{Bool, Count, Level};
        let pure = |op| Self::Pure(op, [None; 2]);
        Some(match k {
            KnotKind::Constant { .. } | KnotKind::SignalIn { .. } | KnotKind::OnStart => {
                return None;
            }
            KnotKind::Not => pure(RunKind::Not),
            // Validation restricts both gates to 1..=4.
            KnotKind::And { arity: 1 } | KnotKind::Or { arity: 1 } => pure(RunKind::Truthy),
            KnotKind::And { arity: 2 } => pure(RunKind::And2),
            KnotKind::And { arity: 3 } => pure(RunKind::And3),
            KnotKind::And { .. } => pure(RunKind::And4),
            KnotKind::Or { arity: 2 } => pure(RunKind::Or2),
            KnotKind::Or { arity: 3 } => pure(RunKind::Or3),
            KnotKind::Or { .. } => pure(RunKind::Or4),
            KnotKind::Xor => pure(RunKind::Xor),
            KnotKind::Select => pure(RunKind::Select),
            KnotKind::Compare { op, rhs_const, .. } => {
                let op = match op {
                    CompareOp::Eq => RunKind::Eq,
                    CompareOp::Ne => RunKind::Ne,
                    CompareOp::Lt => RunKind::Lt,
                    CompareOp::Lte => RunKind::Lte,
                    CompareOp::Gt => RunKind::Gt,
                    CompareOp::Gte => RunKind::Gte,
                };
                Self::Pure(op, [*rhs_const, None])
            }
            KnotKind::Clamp { min, max, .. } => {
                Self::Pure(RunKind::Clamp, [Some(*min), Some(*max)])
            }
            KnotKind::Calc { domain, op } => match (op, domain) {
                (CalcOp::Add, Count) => pure(RunKind::AddCount),
                (CalcOp::Add, _) => pure(RunKind::AddLevel),
                (CalcOp::Sub, Count) => pure(RunKind::SubCount),
                (CalcOp::Sub, _) => pure(RunKind::SubLevel),
                (CalcOp::Mul, Count) => pure(RunKind::MulCount),
                (CalcOp::Mul, _) => pure(RunKind::MulLevel),
                (CalcOp::Div, Count) => pure(RunKind::DivCount),
                (CalcOp::Div, _) => pure(RunKind::DivLevel),
            },
            KnotKind::Abs { domain: Count } => pure(RunKind::AbsCount),
            KnotKind::Abs { .. } => pure(RunKind::AbsLevel),
            KnotKind::Neg { domain: Count } => pure(RunKind::NegCount),
            KnotKind::Neg { .. } => pure(RunKind::NegLevel),
            KnotKind::Sqrt { domain: Count } => pure(RunKind::SqrtCount),
            KnotKind::Sqrt { .. } => pure(RunKind::SqrtLevel),
            KnotKind::Convert { from, to } => match (from, to) {
                (Bool, Count) => pure(RunKind::BoolToCount),
                (Level | Count, Bool) => pure(RunKind::Truthy),
                (Level, Count) => pure(RunKind::LevelToCount),
                (Count, Level) => pure(RunKind::CountToLevel),
                // Bool to Level and same-domain conversions preserve the bits.
                _ => pure(RunKind::Identity),
            },
            KnotKind::Delay { ticks: 0 } => pure(RunKind::Identity),
            KnotKind::RisingFromZero => Self::Step(KindTag::RisingFromZero),
            KnotKind::FallingToZero => Self::Step(KindTag::FallingToZero),
            KnotKind::Change => Self::Step(KindTag::Change),
            KnotKind::Flag {
                priority,
                enable_toggle,
            } => Self::Step(KindTag::Flag {
                priority: *priority,
                enable_toggle: *enable_toggle,
            }),
            KnotKind::Counter => Self::Step(KindTag::Counter),
            KnotKind::Timer { mode, ticks } => match mode {
                TimerMode::PulseHold => Self::Step(KindTag::TimerPulseHold { ticks: *ticks }),
                TimerMode::FedCountdown => Self::Step(KindTag::TimerFedCountdown { ticks: *ticks }),
            },
            // Scheduling assigns a checked offset to each ring.
            KnotKind::Delay { ticks } => Self::Step(KindTag::Delay {
                ticks: *ticks,
                offset: 0,
            }),
            KnotKind::Map {
                domain,
                in_min,
                in_max,
                out_min,
                out_max,
                ..
            } => Self::Step(KindTag::map_precomputed(
                *domain, *in_min, *in_max, *out_min, *out_max,
            )),
            KnotKind::Digitize {
                domain,
                steps,
                in_min,
                in_max,
                out_min,
                out_max,
                ..
            } => Self::Step(KindTag::digitize_precomputed(
                *domain, *steps, *in_min, *in_max, *out_min, *out_max,
            )),
            KnotKind::Threshold {
                high,
                low,
                use_hysteresis,
                ..
            } => Self::Step(KindTag::Threshold {
                high: *high,
                low: *low,
                use_hysteresis: *use_hysteresis,
            }),
            KnotKind::Random {
                domain,
                require_gate,
            } => match domain {
                SignalDomain::Count => Self::Step(KindTag::RandomCount {
                    require_gate: *require_gate,
                    min_wired: wired(0),
                    max_wired: wired(1),
                }),
                _ => Self::Step(KindTag::RandomLevel {
                    require_gate: *require_gate,
                    min_wired: wired(0),
                    max_wired: wired(1),
                }),
            },
            KnotKind::SignalOut { .. } => Self::SignalOut,
            KnotKind::EmitCommand { .. } => Self::Step(KindTag::EmitCommand {
                enable_wired: wired(1),
            }),
        })
    }

    /// Bitwise gates and the `Select` condition need a zero or one. Bind can
    /// insert `Truthy` here for a restored delay without changing the source
    /// port or the data values passed through `Select`.
    pub(crate) fn reads_bit(self, input: PortSlot) -> bool {
        use RunKind::{And2, And3, And4, Not, Or2, Or3, Or4, Select, Xor};
        match self {
            Self::Pure(Not | And2 | And3 | And4 | Or2 | Or3 | Or4 | Xor, _) => true,
            Self::Pure(Select, _) => input == PortSlot::new(0),
            _ => false,
        }
    }
}

/// Dispatch tag for a knot with state, effects or a bind-time arithmetic plan.
///
/// `repr(u8)` gives the dispatch loop a dedicated discriminant byte rather
/// than requiring it to decode a variant from a payload field.
#[repr(u8)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum KindTag {
    RisingFromZero,
    Flag {
        priority: FlagPriority,
        enable_toggle: bool,
    },
    Counter,
    TimerPulseHold {
        ticks: u16,
    },
    TimerFedCountdown {
        ticks: u16,
    },
    /// A nonempty ring. Bind assigns its offset in checkpoint order.
    Delay {
        ticks: u16,
        offset: u16,
    },
    /// Linear map with bind-time arithmetic plan.
    Map {
        #[cfg(feature = "signal-f32")]
        domain: SignalDomain,
        #[cfg(feature = "signal-f32")]
        degenerate: bool,
        #[cfg(feature = "signal-f32")]
        in_min: Signal,
        #[cfg(feature = "signal-f32")]
        out_min: Signal,
        #[cfg(feature = "signal-f32")]
        /// `1/(in_max-in_min)` for the float path.
        inv_in_span: Signal,
        #[cfg(feature = "signal-f32")]
        /// `out_max-out_min` for the float path.
        out_span: Signal,
        #[cfg(feature = "signal-i32")]
        plan: I32MapPlan,
    },
    /// Float quantization uses precomputed scales; integer bins use exact ratios.
    Digitize {
        #[cfg(feature = "signal-f32")]
        domain: SignalDomain,
        #[cfg(feature = "signal-f32")]
        /// A single bin or a sub-epsilon input span always yields `out_min`.
        degenerate: bool,
        #[cfg(feature = "signal-f32")]
        in_min: Signal,
        #[cfg(feature = "signal-f32")]
        out_min: Signal,
        #[cfg(feature = "signal-f32")]
        /// `steps/(in_max-in_min)` for the bin index.
        bin_scale: Signal,
        #[cfg(feature = "signal-f32")]
        /// `(out_max-out_min)/(steps-1)`.
        out_scale: Signal,
        #[cfg(feature = "signal-f32")]
        /// Highest bin.
        last_f: Signal,
        #[cfg(feature = "signal-i32")]
        plan: I32DigitizePlan,
    },
    Threshold {
        high: Signal,
        low: Signal,
        use_hysteresis: bool,
    },
    RandomLevel {
        require_gate: bool,
        min_wired: bool,
        max_wired: bool,
    },
    RandomCount {
        require_gate: bool,
        min_wired: bool,
        max_wired: bool,
    },
    FallingToZero,
    Change,
    /// An unwired enable means always enabled, even though its port holds zero.
    EmitCommand {
        enable_wired: bool,
    },
}

impl KindTag {
    /// Output values the knot writes to consecutive slots.
    pub(crate) fn outputs(self) -> usize {
        match self {
            KindTag::Threshold { .. } => 3,
            KindTag::EmitCommand { .. } => 0,
            _ => 1,
        }
    }

    pub(crate) fn map_precomputed(
        domain: SignalDomain,
        in_min: Signal,
        in_max: Signal,
        out_min: Signal,
        out_max: Signal,
    ) -> Self {
        #[cfg(feature = "signal-f32")]
        {
            let span_in = in_max - in_min;
            let degenerate = libm::fabsf(span_in) < f32::EPSILON;
            KindTag::Map {
                domain,
                degenerate,
                in_min,
                out_min,
                inv_in_span: if degenerate { 0.0 } else { 1.0 / span_in },
                out_span: out_max - out_min,
            }
        }
        #[cfg(feature = "signal-i32")]
        {
            let _ = domain;
            KindTag::Map {
                plan: I32MapPlan::from_ranges(in_min, in_max, out_min, out_max),
            }
        }
    }

    pub(crate) fn digitize_precomputed(
        domain: SignalDomain,
        steps: u16,
        in_min: Signal,
        in_max: Signal,
        out_min: Signal,
        out_max: Signal,
    ) -> Self {
        #[cfg(feature = "signal-f32")]
        {
            let steps = steps.max(1);
            let last = steps.saturating_sub(1);
            let span_in = in_max - in_min;
            let degenerate = steps <= 1 || libm::fabsf(span_in) < f32::EPSILON;
            let bin_scale = if degenerate {
                0.0
            } else {
                (steps as f32) / span_in
            };
            let out_scale = if degenerate || last == 0 {
                0.0
            } else {
                (out_max - out_min) / (last as f32)
            };
            KindTag::Digitize {
                domain,
                degenerate,
                in_min,
                out_min,
                bin_scale,
                out_scale,
                last_f: last as f32,
            }
        }
        #[cfg(feature = "signal-i32")]
        {
            let _ = domain;
            let (in_max, out_max) = if steps <= 1 || in_min == in_max {
                (in_min, out_min)
            } else {
                (in_max, out_max)
            };
            KindTag::Digitize {
                plan: I32DigitizePlan {
                    in_min,
                    in_max,
                    out_min,
                    out_max,
                    steps,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Operation, RunKind};
    use crate::foundation::{KnotKind, SignalDomain};

    #[test]
    fn defensive_identity_conversion_is_preserved() {
        assert!(matches!(
            Operation::from_kind(
                &KnotKind::convert(SignalDomain::Level, SignalDomain::Level),
                |_| false
            ),
            Some(Operation::Pure(RunKind::Identity, _))
        ));
    }
}
