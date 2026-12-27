//! Compose typed wires into a [`Weave`](crate::Weave) from host data or named declarations.
//!
//! [`Weave::compose`](crate::Weave::compose) scopes wires and shared Boolean
//! groups to one builder. Reductions and ordered choices emit ordinary catalog
//! knots. Budget checks count the expanded graph, including fan-out from
//! shared groups.

use alloc::format;
use core::marker::PhantomData;
use std::vec::Vec;

use crate::authoring::pattern::prefixed;
use crate::authoring::{
    BuildError, InputPort, KnotHandle, OutputPort, Pattern, PatternInstance, ValidationError,
    Weave, WeaveBuilder,
};
use crate::foundation::{
    ports_of, CalcOp, CompareOp, FlagPriority, KnotKind, Signal, SignalDomain, TimerMode,
};

/// Error produced while composing a generated weave.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ComposeError {
    /// A scoped composer operation was rejected before final validation.
    Build(BuildError),
    /// The complete generated graph failed normal weave validation.
    Validation(ValidationError),
}

impl From<BuildError> for ComposeError {
    fn from(value: BuildError) -> Self {
        Self::Build(value)
    }
}

impl From<ValidationError> for ComposeError {
    fn from(value: ValidationError) -> Self {
        Self::Validation(value)
    }
}

impl core::fmt::Display for ComposeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Build(error) => error.fmt(f),
            Self::Validation(error) => error.fmt(f),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for ComposeError {}

/// A signal domain that may be represented by a typed [`Wire`].
pub trait WireDomain {
    /// Runtime domain enforced by helpers that accept this wire.
    const DOMAIN: SignalDomain;
}

/// Marker for boolean graph wires.
#[derive(Clone, Copy, Debug)]
pub struct Bool;

/// Marker for continuous level graph wires.
#[derive(Clone, Copy, Debug)]
pub struct Level;

/// Marker for whole-count graph wires.
#[derive(Clone, Copy, Debug)]
pub struct Count;

impl WireDomain for Bool {
    const DOMAIN: SignalDomain = SignalDomain::Bool;
}

impl WireDomain for Level {
    const DOMAIN: SignalDomain = SignalDomain::Level;
}

impl WireDomain for Count {
    const DOMAIN: SignalDomain = SignalDomain::Count;
}

/// A typed wire domain accepted by numeric catalog operations.
pub trait NumericWireDomain: WireDomain {}

impl NumericWireDomain for Level {}
impl NumericWireDomain for Count {}

/// A typed output wire owned by the active [`Composer`].
///
/// Cloning reuses the same output port. Each downstream connection counts
/// toward that knot's fan-out, and the clone still belongs to this composer.
#[derive(Debug)]
pub struct Wire<D: WireDomain> {
    port: OutputPort,
    marker: PhantomData<D>,
}

impl<D: WireDomain> Clone for Wire<D> {
    fn clone(&self) -> Self {
        Self {
            port: self.port.clone(),
            marker: PhantomData,
        }
    }
}

impl<D: WireDomain> Wire<D> {
    /// Underlying catalog-checked output port for raw escape-hatch operations.
    pub fn port(&self) -> &OutputPort {
        &self.port
    }
}

/// Boolean wire alias used by composition examples and helpers.
pub type BoolWire = Wire<Bool>;
/// Level wire alias used by composition examples and helpers.
pub type LevelWire = Wire<Level>;
/// Count wire alias used by composition examples and helpers.
pub type CountWire = Wire<Count>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reduction {
    All,
    Any,
}

struct BoolGroup {
    op: Reduction,
    /// Gate inputs in order, padded with `None` after the last port.
    inputs: [Option<OutputPort>; 4],
    out: BoolWire,
}

/// Dynamic graph composer scoped to one generated [`Weave`].
///
/// Use typed helpers for common semantic operations. For an operation that has
/// no helper yet, use [`Self::knot`], [`Self::input`], [`Self::output`], and
/// [`Self::thread`]; these delegate directly to `WeaveBuilder` and therefore
/// retain the complete catalog and its diagnostics.
pub struct Composer {
    builder: WeaveBuilder,
    groups: Vec<BoolGroup>,
}

impl Composer {
    pub(crate) fn new(id: impl Into<std::string::String>) -> Result<Self, BuildError> {
        Ok(Self {
            builder: WeaveBuilder::new(id)?,
            groups: Vec::new(),
        })
    }

    pub(crate) fn build(self) -> Result<Weave, ValidationError> {
        self.builder.build()
    }

    /// Add any catalog knot under an explicit author id.
    pub fn knot(
        &mut self,
        id: impl Into<std::string::String>,
        kind: KnotKind,
    ) -> Result<KnotHandle, BuildError> {
        self.builder.knot(id, kind)
    }

    /// Resolve any catalog input port for [`Self::thread`].
    pub fn input(&self, knot: &KnotHandle, name: &str) -> Result<InputPort, BuildError> {
        self.builder.input(knot, name)
    }

    /// Resolve any catalog output port for [`Self::thread`].
    pub fn output(&self, knot: &KnotHandle, name: &str) -> Result<OutputPort, BuildError> {
        self.builder.output(knot, name)
    }

    /// Connect raw catalog ports, retaining `WeaveBuilder` ownership and
    /// fixed-domain diagnostics.
    pub fn thread(&mut self, from: &OutputPort, to: &InputPort) -> Result<(), BuildError> {
        self.builder.connect(from.clone(), to.clone())?;
        Ok(())
    }

    /// Expand a pattern with [`WeaveBuilder::include`] for wiring via [`Self::thread`].
    pub fn include(
        &mut self,
        instance_id: impl Into<std::string::String>,
        pattern: &Pattern,
    ) -> Result<PatternInstance, BuildError> {
        self.builder.include(instance_id, pattern)
    }

    /// Host boolean sense source.
    pub fn bool_input(
        &mut self,
        id: impl Into<std::string::String>,
    ) -> Result<BoolWire, BuildError> {
        self.source(id, KnotKind::signal_in(SignalDomain::Bool))
    }

    /// Host continuous-level sense source.
    pub fn level_input(
        &mut self,
        id: impl Into<std::string::String>,
    ) -> Result<LevelWire, BuildError> {
        self.source(id, KnotKind::signal_in(SignalDomain::Level))
    }

    /// Host whole-count sense source.
    pub fn count_input(
        &mut self,
        id: impl Into<std::string::String>,
    ) -> Result<CountWire, BuildError> {
        self.source(id, KnotKind::signal_in(SignalDomain::Count))
    }

    /// Boolean literal source.
    pub fn bool_constant(
        &mut self,
        id: impl Into<std::string::String>,
        value: bool,
    ) -> Result<BoolWire, BuildError> {
        self.source(id, KnotKind::constant_bool(value))
    }

    /// One-shot boolean source emitted on the first settle after bind.
    pub fn on_start(&mut self, id: impl Into<std::string::String>) -> Result<BoolWire, BuildError> {
        self.source(id, KnotKind::OnStart)
    }

    /// Level literal source.
    pub fn level_constant(
        &mut self,
        id: impl Into<std::string::String>,
        value: f32,
    ) -> Result<LevelWire, BuildError> {
        self.source(id, KnotKind::constant_level(value))
    }

    /// Count literal source.
    pub fn count_constant(
        &mut self,
        id: impl Into<std::string::String>,
        value: i32,
    ) -> Result<CountWire, BuildError> {
        self.source(id, KnotKind::constant_count(value))
    }

    /// Bind a typed wire to a host output path under an explicit knot id.
    pub fn signal_out<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        path: impl Into<std::string::String>,
        wire: &Wire<D>,
    ) -> Result<(), BuildError> {
        let knot = self.knot(id, KnotKind::signal_out(path, D::DOMAIN))?;
        let input = self.input(&knot, "in")?;
        self.thread(wire.port(), &input)
    }

    /// Boolean inversion.
    pub fn not(
        &mut self,
        id: impl Into<std::string::String>,
        input: &BoolWire,
    ) -> Result<BoolWire, BuildError> {
        self.unary(id, KnotKind::not(), input)
    }

    /// Boolean conjunction with two inputs.
    pub fn and(
        &mut self,
        id: impl Into<std::string::String>,
        a: &BoolWire,
        b: &BoolWire,
    ) -> Result<BoolWire, BuildError> {
        self.binary(id, KnotKind::and2(), a, b, "in_0", "in_1")
    }

    /// Boolean disjunction with two inputs.
    pub fn or(
        &mut self,
        id: impl Into<std::string::String>,
        a: &BoolWire,
        b: &BoolWire,
    ) -> Result<BoolWire, BuildError> {
        self.binary(id, KnotKind::or2(), a, b, "in_0", "in_1")
    }

    /// Require every input to be true. An empty list yields true; a lone wire
    /// passes through without creating a knot named `id`.
    ///
    /// Wider lists group adjacent pairs, then up to four results at a time.
    /// Only subgroups can reuse a gate with the same reduction and ordered
    /// inputs. The root keeps its own `id`.
    pub fn all(&mut self, id: &str, inputs: &[&BoolWire]) -> Result<BoolWire, BuildError> {
        self.reduce(
            id,
            Reduction::All,
            inputs.iter().copied().cloned().collect(),
        )
    }

    /// Require at least one true input. An empty list yields false; a lone
    /// wire passes through. Wider lists share groups as in [`Self::all`].
    pub fn any(&mut self, id: &str, inputs: &[&BoolWire]) -> Result<BoolWire, BuildError> {
        self.reduce(
            id,
            Reduction::Any,
            inputs.iter().copied().cloned().collect(),
        )
    }

    /// Boolean exclusive-or.
    pub fn xor(
        &mut self,
        id: impl Into<std::string::String>,
        a: &BoolWire,
        b: &BoolWire,
    ) -> Result<BoolWire, BuildError> {
        self.binary(id, KnotKind::xor(), a, b, "a", "b")
    }

    /// Rising truthiness edge, preserving the source domain only at the input.
    pub fn rising<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
    ) -> Result<BoolWire, BuildError> {
        self.unary(id, KnotKind::rising_from_zero(), input)
    }

    /// Falling truthiness edge.
    pub fn falling<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
    ) -> Result<BoolWire, BuildError> {
        self.unary(id, KnotKind::falling_to_zero(), input)
    }

    /// Any truthiness-change edge.
    pub fn change<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
    ) -> Result<BoolWire, BuildError> {
        self.unary(id, KnotKind::change(), input)
    }

    /// Latch with `priority` breaking ties between `set` and `reset`. A rising
    /// `toggle` edge flips the latch only if neither control is active.
    pub fn flag(
        &mut self,
        id: impl Into<std::string::String>,
        priority: FlagPriority,
        set: Option<&BoolWire>,
        reset: Option<&BoolWire>,
        toggle: Option<&BoolWire>,
    ) -> Result<BoolWire, BuildError> {
        let knot = self.knot(id, KnotKind::flag(priority, toggle.is_some()))?;
        self.optional_thread(set, &knot, "set")?;
        self.optional_thread(reset, &knot, "reset")?;
        self.optional_thread(toggle, &knot, "toggle")?;
        self.typed_output(&knot, "out")
    }

    /// Reset to zero while `reset` is true, then apply rising edges on
    /// `increment` and `decrement` in that order.
    pub fn counter(
        &mut self,
        id: impl Into<std::string::String>,
        increment: Option<&BoolWire>,
        decrement: Option<&BoolWire>,
        reset: Option<&BoolWire>,
    ) -> Result<CountWire, BuildError> {
        let knot = self.knot(id, KnotKind::counter())?;
        self.optional_thread(increment, &knot, "inc")?;
        self.optional_thread(decrement, &knot, "dec")?;
        self.optional_thread(reset, &knot, "reset")?;
        self.typed_output(&knot, "count")
    }

    /// Hold true for `ticks` settles starting with each rising edge on `start`.
    pub fn pulse_hold(
        &mut self,
        id: impl Into<std::string::String>,
        ticks: u16,
        start: &BoolWire,
    ) -> Result<BoolWire, BuildError> {
        let knot = self.knot(id, KnotKind::timer(TimerMode::PulseHold, ticks))?;
        let input = self.input(&knot, "start")?;
        self.thread(start.port(), &input)?;
        self.typed_output(&knot, "active")
    }

    /// Turn on once `feed` has stayed true for `ticks` consecutive settles.
    /// A false input resets the countdown. At zero ticks the output follows `feed`.
    pub fn fed_countdown(
        &mut self,
        id: impl Into<std::string::String>,
        ticks: u16,
        feed: &BoolWire,
    ) -> Result<BoolWire, BuildError> {
        let knot = self.knot(id, KnotKind::timer(TimerMode::FedCountdown, ticks))?;
        let input = self.input(&knot, "feed")?;
        self.thread(feed.port(), &input)?;
        self.typed_output(&knot, "active")
    }

    /// Compare two wires in the same typed domain.
    pub fn compare<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        op: CompareOp,
        lhs: &Wire<D>,
        rhs: &Wire<D>,
    ) -> Result<BoolWire, BuildError> {
        self.binary(
            id,
            KnotKind::compare(op, None, D::DOMAIN),
            lhs,
            rhs,
            "lhs",
            "rhs",
        )
    }

    /// Compare a wire to a catalog literal in the same typed domain.
    pub fn compare_constant<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        op: CompareOp,
        lhs: &Wire<D>,
        rhs: Signal,
    ) -> Result<BoolWire, BuildError> {
        let knot = self.knot(id, KnotKind::compare(op, Some(rhs), D::DOMAIN))?;
        let input = self.input(&knot, "lhs")?;
        self.thread(lhs.port(), &input)?;
        self.typed_output(&knot, "out")
    }

    /// Binary arithmetic in one typed numeric domain.
    pub fn calc<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        op: CalcOp,
        a: &Wire<D>,
        b: &Wire<D>,
    ) -> Result<Wire<D>, BuildError> {
        self.binary(id, KnotKind::calc(op, D::DOMAIN), a, b, "a", "b")
    }

    /// Linear mapping in one typed numeric domain.
    pub fn map<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
        in_min: Signal,
        in_max: Signal,
        out_min: Signal,
        out_max: Signal,
    ) -> Result<Wire<D>, BuildError> {
        self.unary(
            id,
            KnotKind::map(in_min, in_max, out_min, out_max, D::DOMAIN),
            input,
        )
    }

    /// Set the output at or above `high`. With hysteresis, it clears only below `low`.
    pub fn threshold<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
        high: Signal,
        low: Signal,
        use_hysteresis: bool,
    ) -> Result<ThresholdWires, BuildError> {
        let knot = self.knot(
            id,
            KnotKind::Threshold {
                domain: D::DOMAIN,
                high,
                low,
                use_hysteresis,
            },
        )?;
        let target = self.input(&knot, "in")?;
        self.thread(input.port(), &target)?;
        Ok(ThresholdWires {
            out: self.typed_output(&knot, "out")?,
            crossed_up: self.typed_output(&knot, "crossed_up")?,
            crossed_down: self.typed_output(&knot, "crossed_down")?,
        })
    }

    /// Delay a typed wire without changing its domain.
    pub fn delay<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        ticks: u16,
        input: &Wire<D>,
    ) -> Result<Wire<D>, BuildError> {
        self.unary(id, KnotKind::Delay { ticks }, input)
    }

    /// Absolute value in a typed numeric domain.
    pub fn abs<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
    ) -> Result<Wire<D>, BuildError> {
        self.unary(id, KnotKind::abs(D::DOMAIN), input)
    }

    /// Negation in a typed numeric domain.
    pub fn neg<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
    ) -> Result<Wire<D>, BuildError> {
        self.unary(id, KnotKind::neg(D::DOMAIN), input)
    }

    /// Square root in a typed numeric domain.
    pub fn sqrt<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
    ) -> Result<Wire<D>, BuildError> {
        self.unary(id, KnotKind::sqrt(D::DOMAIN), input)
    }

    /// Clamp in a typed numeric domain.
    pub fn clamp<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
        min: Signal,
        max: Signal,
    ) -> Result<Wire<D>, BuildError> {
        self.unary(id, KnotKind::clamp(min, max, D::DOMAIN), input)
    }

    /// Quantize over `ZERO..=ONE` with [`KnotKind::digitize`], which treats
    /// zero steps as one bin.
    pub fn digitize<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<D>,
        steps: u16,
    ) -> Result<Wire<D>, BuildError> {
        self.unary(id, KnotKind::digitize(steps, D::DOMAIN), input)
    }

    /// Draw every settle unless `require_gate` is true. In that case validation
    /// requires a `gate` wire and only rising edges draw a new sample.
    pub fn random<D: NumericWireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        require_gate: bool,
        min: Option<&Wire<D>>,
        max: Option<&Wire<D>>,
        gate: Option<&BoolWire>,
    ) -> Result<Wire<D>, BuildError> {
        let knot = self.knot(id, KnotKind::random(require_gate, D::DOMAIN))?;
        self.optional_thread(min, &knot, "min")?;
        self.optional_thread(max, &knot, "max")?;
        self.optional_thread(gate, &knot, "gate")?;
        self.typed_output(&knot, "out")
    }

    /// Select `a` when `select` is false and `b` when it is true.
    pub fn select<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        select: &BoolWire,
        a: &Wire<D>,
        b: &Wire<D>,
    ) -> Result<Wire<D>, BuildError> {
        let knot = self.knot(id, KnotKind::select())?;
        for (source, name) in [(select.port(), "sel"), (a.port(), "a"), (b.port(), "b")] {
            let input = self.input(&knot, name)?;
            self.thread(source, &input)?;
        }
        self.typed_output(&knot, "out")
    }

    /// Select the last matching `(label, condition, value)` row in slice order.
    ///
    /// A later match can lower the result. Even a row that returns the same
    /// value as `fallback` sets [`matched`](MatchWires::matched) to true.
    /// If no row matches, including when `rows` is empty, the result is
    /// `fallback` with `matched` false. Grouping rows shortens long chains
    /// without changing their priority.
    ///
    /// # Errors
    ///
    /// Each label names a select under `id/row/`. Repeated labels return
    /// [`BuildError::DuplicateKnotId`]. All connections follow the same
    /// ownership and domain checks as [`Self::thread`].
    pub fn last<D: WireDomain>(
        &mut self,
        id: &str,
        fallback: &Wire<D>,
        rows: &[(&str, &BoolWire, &Wire<D>)],
    ) -> Result<MatchWires<D>, BuildError> {
        // The fallback occupies the first slot, but never contributes a match.
        let mut layer = Vec::with_capacity(rows.len() + 1);
        layer.push(("", None, fallback.clone()));
        for &(label, condition, value) in rows {
            layer.push((label, Some(condition.clone()), value.clone()));
        }
        self.last_layer(id, layer)
    }

    /// Build an ordered count choice from borrowed `(label, terms, count)` rows.
    ///
    /// `fact` maps terms to Boolean wires during composition. A row matches
    /// when [`Self::all`] of its terms hold, so an empty term list always
    /// matches. Priority and label rules follow [`Self::last`]. The graph
    /// retains neither the table nor the callback. Rebuild to change the rows.
    ///
    /// Each label names a count under `id/value/` and a select under `id/row/`.
    /// A single term supplies its wire directly; other rows also create a
    /// condition knot under `id/condition/`.
    pub fn last_from<'a, F>(
        &mut self,
        id: &str,
        fallback: &CountWire,
        rows: &[(&str, &[F], i32)],
        fact: impl Fn(&F) -> &'a BoolWire,
    ) -> Result<MatchWires<Count>, BuildError> {
        let mut layer = Vec::with_capacity(rows.len() + 1);
        layer.push(("", None, fallback.clone()));
        let conditions = prefixed(id, "condition");
        let values = prefixed(id, "value");
        for &(label, terms, count) in rows {
            let terms = terms.iter().map(&fact).cloned().collect();
            layer.push(self.count_row(&conditions, &values, label, terms, count)?);
        }
        self.last_layer(id, layer)
    }

    fn count_row<'a>(
        &mut self,
        conditions: &str,
        values: &str,
        label: &'a str,
        terms: Vec<BoolWire>,
        count: i32,
    ) -> Result<(&'a str, Option<BoolWire>, CountWire), BuildError> {
        let condition = self.reduce(&prefixed(conditions, label), Reduction::All, terms)?;
        let value = self.count_constant(prefixed(values, label), count)?;
        Ok((label, Some(condition), value))
    }

    fn last_layer<D: WireDomain>(
        &mut self,
        id: &str,
        mut layer: Vec<(&str, Option<BoolWire>, Wire<D>)>,
    ) -> Result<MatchWires<D>, BuildError> {
        let row_id = prefixed(id, "row");
        let matched_id = prefixed(id, "matched");
        let mut bits = Vec::with_capacity(4);
        let mut depth = 0;
        loop {
            let root = layer.len() <= 4;
            let mut next = Vec::with_capacity(layer.len().div_ceil(4));
            for (index, group) in layer.chunks(4).enumerate() {
                // The first group carries the fallback. Other groups can start
                // with a provisional value: their match bit guards the override.
                let mut out = group[0].2.clone();
                for (label, condition, value) in &group[1..] {
                    let bit = condition
                        .as_ref()
                        .expect("only the first slot is a fallback");
                    out = self.select(prefixed(&row_id, label), bit, &out, value)?;
                }
                bits.clear();
                bits.extend(group.iter().filter_map(|row| row.1.clone()));
                let subgroup = (!root).then_some((depth, index));
                let matched = self.bool_group(&matched_id, Reduction::Any, &bits, subgroup)?;
                if root {
                    return Ok(MatchWires { out, matched });
                }
                next.push((group[0].0, Some(matched), out));
            }
            layer = next;
            depth += 1;
        }
    }

    /// Explicitly convert one typed domain to another.
    pub fn convert<F: WireDomain, T: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        input: &Wire<F>,
    ) -> Result<Wire<T>, BuildError> {
        self.unary(id, KnotKind::convert(F::DOMAIN, T::DOMAIN), input)
    }

    /// Queue a command with zero payload on each rising edge of `trigger`,
    /// subject to the frame's emit cap.
    pub fn emit(
        &mut self,
        id: impl Into<std::string::String>,
        name: impl Into<std::string::String>,
        trigger: &BoolWire,
    ) -> Result<(), BuildError> {
        let knot = self.knot(id, KnotKind::emit_command(name))?;
        let input = self.input(&knot, "trigger")?;
        self.thread(trigger.port(), &input)
    }

    fn reduce(
        &mut self,
        id: &str,
        op: Reduction,
        mut layer: Vec<BoolWire>,
    ) -> Result<BoolWire, BuildError> {
        let mut width = 2;
        let mut depth = 0;
        while layer.len() > width {
            let mut next = Vec::with_capacity(layer.len().div_ceil(width));
            for (index, group) in layer.chunks(width).enumerate() {
                next.push(self.bool_group(id, op, group, Some((depth, index)))?);
            }
            layer = next;
            depth += 1;
            width = 4;
        }
        self.bool_group(id, op, &layer, None)
    }

    fn bool_group(
        &mut self,
        id: &str,
        op: Reduction,
        inputs: &[BoolWire],
        subgroup: Option<(usize, usize)>,
    ) -> Result<BoolWire, BuildError> {
        match inputs {
            [] => return self.bool_constant(id, op == Reduction::All),
            [one] => return Ok(one.clone()),
            _ => {}
        }

        // Include the builder in the cache key so reuse cannot bypass the
        // ownership check in `thread`.
        let cached = self.groups.iter().position(|group| {
            group.op == op
                && group
                    .inputs
                    .iter()
                    .flatten()
                    .eq(inputs.iter().map(Wire::port))
        });
        let name = match subgroup {
            Some((depth, index)) => {
                if let Some(existing) = cached {
                    return Ok(self.groups[existing].out.clone());
                }
                format!("{id}/{depth}/{index}")
            }
            None => id.into(),
        };
        let arity = inputs.len() as u8;
        let kind = match op {
            Reduction::All => KnotKind::And { arity },
            Reduction::Any => KnotKind::Or { arity },
        };
        let ports = ports_of(&kind);
        let knot = self.knot(name, kind)?;
        for (wire, port) in inputs.iter().zip(ports) {
            let target = self.input(&knot, port.name)?;
            self.thread(wire.port(), &target)?;
        }
        let out: BoolWire = self.typed_output(&knot, "out")?;
        if cached.is_none() {
            self.groups.push(BoolGroup {
                op,
                inputs: core::array::from_fn(|i| inputs.get(i).map(|wire| wire.port.clone())),
                out: out.clone(),
            });
        }
        Ok(out)
    }

    fn source<D: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        kind: KnotKind,
    ) -> Result<Wire<D>, BuildError> {
        let knot = self.knot(id, kind)?;
        self.typed_output(&knot, "out")
    }

    fn unary<D: WireDomain, R: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        kind: KnotKind,
        input: &Wire<D>,
    ) -> Result<Wire<R>, BuildError> {
        let knot = self.knot(id, kind)?;
        let target = self.input(&knot, "in")?;
        self.thread(input.port(), &target)?;
        self.typed_output(&knot, "out")
    }

    fn binary<D: WireDomain, E: WireDomain, R: WireDomain>(
        &mut self,
        id: impl Into<std::string::String>,
        kind: KnotKind,
        a: &Wire<D>,
        b: &Wire<E>,
        a_port: &str,
        b_port: &str,
    ) -> Result<Wire<R>, BuildError> {
        let knot = self.knot(id, kind)?;
        let a_target = self.input(&knot, a_port)?;
        let b_target = self.input(&knot, b_port)?;
        self.thread(a.port(), &a_target)?;
        self.thread(b.port(), &b_target)?;
        self.typed_output(&knot, "out")
    }

    fn optional_thread<D: WireDomain>(
        &mut self,
        wire: Option<&Wire<D>>,
        knot: &KnotHandle,
        port: &str,
    ) -> Result<(), BuildError> {
        if let Some(wire) = wire {
            let input = self.input(knot, port)?;
            self.thread(wire.port(), &input)?;
        }
        Ok(())
    }

    fn typed_output<D: WireDomain>(
        &self,
        knot: &KnotHandle,
        port: &str,
    ) -> Result<Wire<D>, BuildError> {
        Ok(Wire {
            port: self.output(knot, port)?,
            marker: PhantomData,
        })
    }
}

/// Boolean outputs of a threshold knot.
#[derive(Clone, Debug)]
pub struct ThresholdWires {
    /// Current threshold state.
    pub out: BoolWire,
    /// True for the settle in which `out` turns on.
    pub crossed_up: BoolWire,
    /// True for the settle in which `out` turns off.
    pub crossed_down: BoolWire,
}

/// Outputs of an ordered [`Composer::last`] selection.
#[derive(Clone, Debug)]
pub struct MatchWires<D: WireDomain> {
    /// Last matching value, or the fallback if no row matched.
    pub out: Wire<D>,
    /// Whether any condition was true, independent of the selected value.
    pub matched: BoolWire,
}
