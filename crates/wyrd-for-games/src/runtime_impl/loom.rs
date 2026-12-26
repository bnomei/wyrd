//! Execute a bound graph's scheduled runs for one deterministic settle.
//!
//! Loom seeds `SignalIn` and `OnStart` once per pass. Choosing a row never
//! skips the stateful knots that feed other rows. Only pure operations can
//! be deferred for port reconstruction.

#[cfg(any(test, feature = "signal-f32"))]
use crate::foundation::SignalDomain;
use crate::foundation::{from_bool, is_truthy, signal_ops, FlagPriority, Signal, ONE, ZERO};

use alloc::vec::Vec;
use core::cell::Cell;

use crate::runtime_impl::bind::{CompiledPlan, KnotState, Runtime};
use crate::runtime_impl::choice::WORD_BITS;
use crate::runtime_impl::handles::{CmdId, HostPathId};
use crate::runtime_impl::kind_tag::{KindTag, RunKind};
use crate::runtime_impl::outbox::{Emit, SignalOutSample};
use crate::runtime_impl::schedule::{Run, ScanStep, Schedule, Step, LANES};

impl Runtime {
    /// Advance knot state once and append the resulting signals and commands to the outbox.
    ///
    /// Each list retains topological order within this pass. The new results
    /// replace any direct port writes, even at the same host tick.
    ///
    /// Call [`Self::begin_frame`] to clear the previous frame's effects. Calling
    /// `loom` again without it advances the graph again and shares the same emit cap.
    /// Bind reserves outbox space for one pass. Accumulating multiple passes in a
    /// single frame can grow the buffers.
    pub fn loom(&mut self) {
        let mut state = LoomState {
            owner: self.owner,
            sense_values: &self.sense_values,
            values: &mut self.values,
            knots: &mut self.knots,
            delay_buf: &mut self.delay_buf,
            out_signals: &mut self.out_signals,
            out_emits: &mut self.out_emits,
            dropped_emits: &mut self.dropped_emits,
            rng: &mut self.rng,
        };
        state.settle(&self.plan);
        self.ports_written = false;
        // Restore accepts checkpoints only from a settled frame (phase 2).
        self.phase = 2;
    }
}

/// Disjoint execution borrows keep immutable table access independent of writes.
/// This view owns no storage and never clones the plan's Arc.
struct LoomState<'a> {
    owner: usize,
    sense_values: &'a [Signal],
    values: &'a mut [Signal],
    knots: &'a mut [KnotState],
    delay_buf: &'a mut [Signal],
    out_signals: &'a mut Vec<SignalOutSample>,
    out_emits: &'a mut Vec<Emit>,
    dropped_emits: &'a mut usize,
    rng: &'a mut u64,
}

impl LoomState<'_> {
    // `loom` is its only production caller. Without LTO the two can land in separate codegen
    // units, and every state access then goes through `LoomState` in memory.
    #[inline]
    fn settle(&mut self, plan: &CompiledPlan) {
        let schedule = &plan.schedule;
        // Sense storage follows knot IDs, but the destination slots are dense.
        // Only the prefix of full, consecutive groups supports block copies.
        let grouped = schedule.sense_blocks * LANES;
        let (groups, singles) = schedule.sense_ins.split_at(grouped);
        let (blocks, slots) = self.values[1..].split_at_mut(grouped);
        for (block, group) in blocks
            .chunks_exact_mut(LANES)
            .zip(groups.chunks_exact(LANES))
        {
            block.copy_from_slice(&self.sense_values[usize::from(group[0])..][..LANES]);
        }
        for (slot, &kid) in slots.iter_mut().zip(singles) {
            *slot = self.sense_values[usize::from(kid)];
        }
        for &(kid, slot) in &schedule.on_starts {
            let done = core::mem::replace(&mut self.knots[usize::from(kid)].on_start_done, true);
            self.values[slot as usize] = from_bool(!done);
        }

        let mut runs = &schedule.runs[..schedule.loom_runs];
        while let Some((run, rest)) = runs.split_first() {
            if run.kind == RunKind::Steps {
                for step in &schedule.steps[run.start as usize..][..run.len as usize] {
                    self.settle_step(plan, step);
                }
                runs = rest;
            } else {
                runs = settle_pure(self.values, schedule, runs);
            }
        }
        // Commands already occupy their own list. SignalOut has no readers
        // or edge history, so sampling its settled inputs here is sufficient.
        let samples = schedule
            .signal_outs
            .iter()
            .map(|&(slot, path)| SignalOutSample {
                path: HostPathId::new(self.owner, path),
                value: self.values[slot as usize],
            });
        self.out_signals.extend(samples);
    }

    /// Settle one knot outside a pure run. Unwired inputs read slot zero, so
    /// tags record the optional wiring that must not look like a zero.
    #[inline]
    fn settle_step(&mut self, plan: &CompiledPlan, step: &Step) {
        let state = &mut self.knots[usize::from(step.kid)];
        let out = step.out as usize;
        let input = |values: &[Signal], port: usize| values[step.sources[port] as usize];
        let in0 = input(self.values, 0);
        self.values[out] = match step.tag {
            KindTag::RisingFromZero => {
                let prev = core::mem::replace(&mut state.prev_in, in0);
                from_bool(!is_truthy(prev) & is_truthy(in0))
            }
            KindTag::FallingToZero => {
                let prev = core::mem::replace(&mut state.prev_in, in0);
                from_bool(is_truthy(prev) & !is_truthy(in0))
            }
            KindTag::Change => {
                let prev = core::mem::replace(&mut state.prev_in, in0);
                from_bool(is_truthy(prev) != is_truthy(in0))
            }
            KindTag::Flag {
                priority,
                enable_toggle,
            } => {
                let [in1, in2] = [1, 2].map(|port| input(self.values, port));
                let set = is_truthy(in0);
                let reset = is_truthy(in1);
                let toggle = enable_toggle && !is_truthy(state.prev_in) && is_truthy(in2);
                let mut st = state.flag;
                match priority {
                    FlagPriority::ResetWins => {
                        if reset {
                            st = false;
                        } else if set {
                            st = true;
                        } else if toggle {
                            st = !st;
                        }
                    }
                    FlagPriority::SetWins => {
                        if set {
                            st = true;
                        } else if reset {
                            st = false;
                        } else if toggle {
                            st = !st;
                        }
                    }
                }
                state.prev_in = in2;
                state.flag = st;
                from_bool(st)
            }
            KindTag::Counter => {
                let inc = in0;
                let [dec, reset] = [1, 2].map(|port| input(self.values, port));
                if is_truthy(reset) {
                    state.counter = 0;
                }
                if !is_truthy(state.prev_in) && is_truthy(inc) {
                    state.counter = state.counter.saturating_add(1);
                }
                if !is_truthy(state.prev_dec) && is_truthy(dec) {
                    state.counter = state.counter.saturating_sub(1);
                }
                state.prev_in = inc;
                state.prev_dec = dec;
                crate::from_count(state.counter)
            }
            KindTag::TimerPulseHold { ticks } => {
                let prev = core::mem::replace(&mut state.prev_in, in0);
                if !is_truthy(prev) && is_truthy(in0) {
                    state.timer_left = ticks;
                }
                let active = state.timer_left > 0;
                if active {
                    state.timer_left -= 1;
                }
                from_bool(active)
            }
            KindTag::TimerFedCountdown { ticks } => {
                let prev = core::mem::replace(&mut state.prev_in, in0);
                if is_truthy(in0) {
                    if !is_truthy(prev) {
                        state.timer_left = ticks;
                    }
                    if state.timer_left > 0 {
                        state.timer_left -= 1;
                    }
                    from_bool(state.timer_left == 0)
                } else {
                    state.timer_left = 0;
                    ZERO
                }
            }
            KindTag::Delay { ticks, offset } => {
                let head = usize::from(state.delay_head);
                let index = usize::from(offset) + head;
                let next = head + 1;
                state.delay_head = if next == usize::from(ticks) {
                    0
                } else {
                    next as u16
                };
                core::mem::replace(&mut self.delay_buf[index], in0)
            }
            KindTag::Map {
                #[cfg(feature = "signal-f32")]
                domain,
                #[cfg(feature = "signal-f32")]
                degenerate,
                #[cfg(feature = "signal-f32")]
                in_min,
                #[cfg(feature = "signal-f32")]
                out_min,
                #[cfg(feature = "signal-f32")]
                inv_in_span,
                #[cfg(feature = "signal-f32")]
                out_span,
                #[cfg(feature = "signal-i32")]
                plan,
            } => {
                #[cfg(feature = "signal-f32")]
                let o = map_linear_fast(
                    in0,
                    domain,
                    degenerate,
                    in_min,
                    out_min,
                    inv_in_span,
                    out_span,
                );
                #[cfg(feature = "signal-i32")]
                let o = plan.map(in0);
                o
            }
            KindTag::Digitize {
                #[cfg(feature = "signal-f32")]
                domain,
                #[cfg(feature = "signal-f32")]
                degenerate,
                #[cfg(feature = "signal-f32")]
                in_min,
                #[cfg(feature = "signal-f32")]
                out_min,
                #[cfg(feature = "signal-f32")]
                bin_scale,
                #[cfg(feature = "signal-f32")]
                out_scale,
                #[cfg(feature = "signal-f32")]
                last_f,
                #[cfg(feature = "signal-i32")]
                plan,
            } => {
                #[cfg(feature = "signal-f32")]
                let o = digitize_fast(
                    in0, domain, degenerate, in_min, out_min, bin_scale, out_scale, last_f,
                );
                #[cfg(feature = "signal-i32")]
                let o = plan.digitize(in0);
                o
            }
            KindTag::Threshold {
                high,
                low,
                use_hysteresis,
            } => {
                let prev = state.flag;
                let mut latched = prev;
                if use_hysteresis {
                    if latched {
                        if in0 < low {
                            latched = false;
                        }
                    } else if in0 >= high {
                        latched = true;
                    }
                } else {
                    latched = in0 >= high;
                }
                state.flag = latched;
                self.values[out + 1] = from_bool(!prev & latched);
                self.values[out + 2] = from_bool(prev & !latched);
                from_bool(latched)
            }
            tag @ (KindTag::RandomLevel {
                require_gate,
                min_wired,
                max_wired,
            }
            | KindTag::RandomCount {
                require_gate,
                min_wired,
                max_wired,
            }) => {
                let [in1, in2] = [1, 2].map(|port| input(self.values, port));
                // An unwired upper bound means one in the selected domain, not zero.
                let min_v = if min_wired { in0 } else { ZERO };
                let max_v = if max_wired {
                    in1
                } else {
                    match tag {
                        KindTag::RandomCount { .. } => crate::foundation::from_count(1),
                        _ => ONE,
                    }
                };
                let prev = core::mem::replace(&mut state.prev_in, in2);
                let rising = !is_truthy(prev) && is_truthy(in2);
                // A gated draw holds the sample's raw bits in the knot's
                // counter field, including for floating-point signals.
                if rising || !require_gate {
                    let u = next_rng_u32(self.rng);
                    let o = match tag {
                        KindTag::RandomCount { .. } => random_count_in_range(u, min_v, max_v),
                        _ => random_level_in_range(u, min_v, max_v),
                    };
                    state.counter = bit(o) as i32;
                    o
                } else {
                    from_bits(state.counter as u32)
                }
            }
            KindTag::EmitCommand { enable_wired } => {
                let enable = !enable_wired || is_truthy(input(self.values, 1));
                // Disabled and over-cap triggers still consume the rising edge.
                let prev = core::mem::replace(&mut state.prev_in, in0);
                if !is_truthy(prev) && is_truthy(in0) && enable {
                    push_emit(
                        self.out_emits,
                        self.dropped_emits,
                        plan.max_emits_per_tick,
                        CmdId::new(self.owner, step.cmd),
                        input(self.values, 2),
                    );
                }
                return;
            }
        };
    }
}

/// Reconstruct deferred ports from the last loom's values, not pending sense
/// writes. The pure suffix cannot advance knot state or append effects.
pub(crate) fn settle_hidden(values: &mut [Signal], schedule: &Schedule) {
    let steps = settle_pure(values, schedule, &schedule.runs[schedule.loom_runs..]);
    debug_assert!(steps.is_empty(), "steps always settle in loom");
}

/// Execute consecutive pure runs, returning the unprocessed slice starting
/// at the next `Steps` run, if any.
fn settle_pure<'a>(values: &mut [Signal], schedule: &Schedule, mut runs: &'a [Run]) -> &'a [Run] {
    let values = Cell::from_mut(values).as_slice_of_cells();
    while let Some((run, rest)) = runs.split_first() {
        let sweep = Sweep {
            values,
            sources: &schedule.sources,
            run,
        };
        match run.kind {
            RunKind::Steps => break,
            RunKind::Scan => sweep.scan(schedule),
            RunKind::Pick => sweep.pick(schedule),
            RunKind::Eq => sweep.each(|[a, b]| from_bool(a == b)),
            RunKind::Ne => sweep.each(|[a, b]| from_bool(a != b)),
            RunKind::Lt => sweep.each(|[a, b]| from_bool(a < b)),
            RunKind::Lte => sweep.each(|[a, b]| from_bool(a <= b)),
            RunKind::Gt => sweep.each(|[a, b]| from_bool(a > b)),
            RunKind::Gte => sweep.each(|[a, b]| from_bool(a >= b)),
            RunKind::Truthy => sweep.each(|[a]| from_bool(is_truthy(a))),
            RunKind::Not => sweep.each(|[a]| from_bit(bit(a) ^ bit(ONE))),
            RunKind::And2 => sweep.each(|[a, b]| from_bit(bit(a) & bit(b))),
            RunKind::And3 => sweep.each(|[a, b, c]| from_bit(bit(a) & bit(b) & bit(c))),
            RunKind::And4 => {
                sweep.each(|[a, b, c, d]| from_bit(bit(a) & bit(b) & bit(c) & bit(d)));
            }
            RunKind::Or2 => sweep.each(|[a, b]| from_bit(bit(a) | bit(b))),
            RunKind::Or3 => sweep.each(|[a, b, c]| from_bit(bit(a) | bit(b) | bit(c))),
            RunKind::Or4 => {
                sweep.each(|[a, b, c, d]| from_bit(bit(a) | bit(b) | bit(c) | bit(d)));
            }
            RunKind::Xor => sweep.each(|[a, b]| from_bit(bit(a) ^ bit(b))),
            RunKind::Select => sweep.each(|[on, a, b]| select(on, a, b)),
            RunKind::AddCount => sweep.each(|[a, b]| count_add(a, b)),
            RunKind::AddLevel => sweep.each(|[a, b]| signal_ops::sat_add(a, b)),
            RunKind::SubCount => sweep.each(|[a, b]| count_sub(a, b)),
            RunKind::SubLevel => sweep.each(|[a, b]| signal_ops::sat_sub(a, b)),
            RunKind::MulCount => sweep.each(|[a, b]| count_mul(a, b)),
            RunKind::MulLevel => sweep.each(|[a, b]| signal_ops::mul(a, b)),
            RunKind::DivCount => sweep.each(|[a, b]| count_div(a, b)),
            RunKind::DivLevel => sweep.each(|[a, b]| signal_ops::div(a, b)),
            RunKind::AbsCount => sweep.each(|[a]| count_abs(a)),
            RunKind::AbsLevel => sweep.each(|[a]| level_abs(a)),
            RunKind::NegCount => sweep.each(|[a]| count_neg(a)),
            RunKind::NegLevel => sweep.each(|[a]| level_neg(a)),
            RunKind::SqrtCount => sweep.each(|[a]| count_sqrt(a)),
            RunKind::SqrtLevel => sweep.each(|[a]| level_sqrt(a)),
            RunKind::Clamp => sweep.each(|[a, min, max]| {
                if a < min {
                    min
                } else if a > max {
                    max
                } else {
                    a
                }
            }),
            RunKind::BoolToCount => {
                sweep.each(|[a]| crate::foundation::from_count(i32::from(is_truthy(a))));
            }
            RunKind::LevelToCount => sweep.each(|[a]| level_to_count(a)),
            RunKind::CountToLevel => sweep.each(|[a]| count_to_level(a)),
            RunKind::Identity => sweep.each(|[a]| a),
        }
        runs = rest;
    }
    runs
}

struct Sweep<'a> {
    /// Cells let a later operation read an earlier output in the same run.
    values: &'a [Cell<Signal>],
    sources: &'a [u32],
    run: &'a Run,
}

impl Sweep<'_> {
    #[inline(always)]
    fn each<const N: usize>(&self, op: impl Fn([Signal; N]) -> Signal) {
        let len = self.run.len as usize;
        let outputs = &self.values[self.run.out as usize..][..len];
        let sources = &self.sources[self.run.start as usize..][..len * N];
        for (output, sources) in outputs.iter().zip(sources.chunks_exact(N)) {
            let sources: &[u32; N] = sources.try_into().expect("chunks hold N slots");
            output.set(op(sources.map(|slot| self.values[slot as usize].get())));
        }
    }

    fn scan(&self, schedule: &Schedule) {
        let outputs = &self.values[self.run.out as usize..][..self.run.len as usize * 2];
        let scans = &schedule.choices.scans[self.run.start as usize..];
        for (outputs, scan) in outputs.chunks_exact(2).zip(scans) {
            let row = self.first_row(schedule, scan);
            // The row is a private index, never a numeric signal. Picks read
            // its bits directly; only the separate match bit can reach a port.
            outputs[0].set(from_bits(row));
            outputs[1].set(from_bool(row != scan.rows));
        }
    }

    /// Return the lowest surviving row index. The unconditional fallback bit
    /// guarantees a nonempty word before the scan can reach padding.
    #[inline]
    fn first_row(&self, schedule: &Schedule, scan: &ScanStep) -> u32 {
        let blocks = &self.sources[scan.blocks as usize..][..scan.block_count as usize];
        let mut masks = &schedule.choices.masks[scan.masks as usize..];
        let mut first = 0;
        loop {
            let mut rows = [u32::MAX; LANES];
            // Sign-extend the fact's bit at ONE's lowest set position (f32
            // or Q16). True keeps all candidates; false eliminates the rows
            // requiring this fact.
            for (&block, without) in blocks.iter().zip(masks) {
                let facts = &self.values[block as usize..][..LANES];
                for ((rows, without), fact) in rows.iter_mut().zip(without).zip(facts) {
                    let truth = (bit(fact.get()) << (31 - bit(ONE).trailing_zeros())) as i32 >> 31;
                    *rows &= without | truth as u32;
                }
            }
            let rows = rows.into_iter().fold(u32::MAX, |all, rows| all & rows);
            if rows != 0 {
                return first + rows.trailing_zeros();
            }
            masks = &masks[blocks.len()..];
            first += WORD_BITS as u32;
        }
    }

    fn pick(&self, schedule: &Schedule) {
        let outputs = &self.values[self.run.out as usize..][..self.run.len as usize];
        for (output, &start) in outputs
            .iter()
            .zip(&schedule.choices.picks[self.run.start as usize..])
        {
            let start = start as usize;
            let row = bit(self.values[self.sources[start] as usize].get()) as usize;
            let value = self.sources[start + 1 + row];
            output.set(self.values[value as usize].get());
        }
    }
}

#[inline]
fn bit(value: Signal) -> u32 {
    #[cfg(feature = "signal-f32")]
    {
        value.to_bits()
    }
    #[cfg(feature = "signal-i32")]
    {
        value as u32
    }
}

/// Gate inputs are zero or one. Masking with `ONE` also strips the sign
/// bit of a floating-point negative zero from the result.
#[inline]
fn from_bit(bits: u32) -> Signal {
    from_bits(bits & bit(ONE))
}

/// Select `b` for true and `a` for false, preserving the chosen signal's bits.
#[inline]
fn select(on: Signal, a: Signal, b: Signal) -> Signal {
    let mask = u32::from(bit(on) & bit(ONE) != 0).wrapping_neg();
    from_bits(bit(a) ^ ((bit(a) ^ bit(b)) & mask))
}

#[inline]
fn from_bits(bits: u32) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        f32::from_bits(bits)
    }
    #[cfg(feature = "signal-i32")]
    {
        bits as i32
    }
}

/// Advance the xorshift stream shared by every Random knot.
fn next_rng_u32(rng: &mut u64) -> u32 {
    let mut x = *rng;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *rng = x;
    x as u32
}

pub(crate) fn push_emit(
    out: &mut Vec<Emit>,
    dropped: &mut usize,
    cap: u16,
    cmd: CmdId,
    payload: Signal,
) {
    if out.len() >= usize::from(cap) {
        *dropped = dropped.saturating_add(1);
        return;
    }
    out.push(Emit { cmd, payload });
}

#[inline]
#[cfg(feature = "signal-f32")]
fn normalize_count(value: Signal) -> Signal {
    const MAX_COUNT: f32 = 2_147_483_520.0;
    if value.is_nan() {
        ZERO
    } else {
        libm::truncf(value).clamp(i32::MIN as f32, MAX_COUNT)
    }
}

#[cfg(all(test, feature = "signal-f32"))]
#[test]
fn normalize_count_rejects_nan() {
    assert_eq!(normalize_count(f32::NAN), ZERO);
}

#[inline]
fn count_add(a: Signal, b: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        normalize_count(a + b)
    }
    #[cfg(feature = "signal-i32")]
    {
        a.saturating_add(b)
    }
}

#[inline]
fn count_sub(a: Signal, b: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        normalize_count(a - b)
    }
    #[cfg(feature = "signal-i32")]
    {
        a.saturating_sub(b)
    }
}

#[inline]
fn count_mul(a: Signal, b: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        normalize_count((a as f64 * b as f64) as f32)
    }
    #[cfg(feature = "signal-i32")]
    {
        a.saturating_mul(b)
    }
}

#[inline]
fn count_div(a: Signal, b: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        let a = a as i32;
        let b = b as i32;
        if b == 0 {
            0.0
        } else {
            crate::from_count(a.checked_div(b).unwrap_or(i32::MAX))
        }
    }
    #[cfg(feature = "signal-i32")]
    {
        if b == 0 {
            0
        } else {
            a.checked_div(b).unwrap_or(i32::MAX)
        }
    }
}

#[inline]
fn level_to_count(value: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        let rounded = if value >= 0.0 {
            value + 0.5
        } else {
            value - 0.5
        };
        normalize_count(rounded)
    }
    #[cfg(feature = "signal-i32")]
    {
        let value = value as i64;
        let half = (ONE / 2) as i64;
        let rounded = if value >= 0 {
            (value + half) / (ONE as i64)
        } else {
            (value - half) / (ONE as i64)
        };
        rounded.clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }
}

#[inline]
fn count_abs(value: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        crate::from_count(libm::fabsf(value) as i32)
    }
    #[cfg(feature = "signal-i32")]
    {
        value.saturating_abs()
    }
}

#[inline]
fn count_neg(value: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        normalize_count(-value)
    }
    #[cfg(feature = "signal-i32")]
    {
        value.saturating_neg()
    }
}

#[inline]
fn level_abs(value: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        libm::fabsf(value)
    }
    #[cfg(feature = "signal-i32")]
    {
        value.saturating_abs()
    }
}

#[inline]
fn level_neg(value: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        -value
    }
    #[cfg(feature = "signal-i32")]
    {
        value.saturating_neg()
    }
}

#[inline]
fn count_to_level(value: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        value
    }
    #[cfg(feature = "signal-i32")]
    {
        value.saturating_mul(ONE)
    }
}

#[cfg(feature = "signal-f32")]
#[inline]
fn map_linear_fast(
    i: Signal,
    domain: SignalDomain,
    degenerate: bool,
    in_min: Signal,
    out_min: Signal,
    inv_in_span: Signal,
    out_span: Signal,
) -> Signal {
    if degenerate {
        return out_min;
    }
    let t = ((i - in_min) * inv_in_span).clamp(0.0, 1.0);
    let mapped = out_min + t * out_span;
    if domain == SignalDomain::Count {
        normalize_count(mapped)
    } else {
        mapped
    }
}

#[cfg(test)]
pub(crate) fn map_linear_for_test(
    i: Signal,
    in_min: Signal,
    in_max: Signal,
    out_min: Signal,
    out_max: Signal,
) -> Signal {
    map_linear_for_domain_test(SignalDomain::Level, i, in_min, in_max, out_min, out_max)
}

#[cfg(test)]
pub(crate) fn map_linear_for_domain_test(
    domain: SignalDomain,
    i: Signal,
    in_min: Signal,
    in_max: Signal,
    out_min: Signal,
    out_max: Signal,
) -> Signal {
    map_linear_from_tag_for_test(
        KindTag::map_precomputed(domain, in_min, in_max, out_min, out_max),
        i,
        out_min,
    )
}

#[cfg(test)]
fn map_linear_from_tag_for_test(tag: KindTag, i: Signal, fallback_out_min: Signal) -> Signal {
    match tag {
        KindTag::Map {
            #[cfg(feature = "signal-f32")]
            domain,
            #[cfg(feature = "signal-f32")]
            degenerate,
            #[cfg(feature = "signal-f32")]
            in_min,
            #[cfg(feature = "signal-f32")]
            out_min,
            #[cfg(feature = "signal-f32")]
            inv_in_span,
            #[cfg(feature = "signal-f32")]
            out_span,
            #[cfg(feature = "signal-i32")]
            plan,
        } => {
            #[cfg(feature = "signal-f32")]
            {
                map_linear_fast(
                    i,
                    domain,
                    degenerate,
                    in_min,
                    out_min,
                    inv_in_span,
                    out_span,
                )
            }
            #[cfg(feature = "signal-i32")]
            {
                plan.map(i)
            }
        }
        _ => fallback_out_min,
    }
}

/// Quantize `i` into bins using bind-time scales (endpoints included).
#[cfg(feature = "signal-f32")]
#[inline]
#[allow(clippy::too_many_arguments)]
fn digitize_fast(
    i: Signal,
    domain: SignalDomain,
    degenerate: bool,
    in_min: Signal,
    out_min: Signal,
    bin_scale: Signal,
    out_scale: Signal,
    last_f: Signal,
) -> Signal {
    if degenerate {
        return out_min;
    }
    let raw = (i - in_min) * bin_scale;
    let bin = raw.max(0.0).min(last_f) as u32;
    #[cfg(feature = "std")]
    let mapped = { out_scale.mul_add(bin as f32, out_min) };
    #[cfg(not(feature = "std"))]
    let mapped = { out_scale * bin as f32 + out_min };
    if domain == SignalDomain::Count {
        normalize_count(mapped)
    } else {
        mapped
    }
}

#[cfg(test)]
pub(crate) fn digitize_for_test(
    i: Signal,
    steps: u16,
    in_min: Signal,
    in_max: Signal,
    out_min: Signal,
    out_max: Signal,
) -> Signal {
    digitize_for_domain_test(
        SignalDomain::Level,
        i,
        steps,
        in_min,
        in_max,
        out_min,
        out_max,
    )
}

#[cfg(test)]
pub(crate) fn digitize_for_domain_test(
    domain: SignalDomain,
    i: Signal,
    steps: u16,
    in_min: Signal,
    in_max: Signal,
    out_min: Signal,
    out_max: Signal,
) -> Signal {
    digitize_from_tag_for_test(
        KindTag::digitize_precomputed(domain, steps, in_min, in_max, out_min, out_max),
        i,
        out_min,
    )
}

#[cfg(test)]
fn digitize_from_tag_for_test(tag: KindTag, i: Signal, fallback_out_min: Signal) -> Signal {
    match tag {
        KindTag::Digitize {
            #[cfg(feature = "signal-f32")]
            domain,
            #[cfg(feature = "signal-f32")]
            degenerate,
            #[cfg(feature = "signal-f32")]
            in_min,
            #[cfg(feature = "signal-f32")]
            out_min,
            #[cfg(feature = "signal-f32")]
            bin_scale,
            #[cfg(feature = "signal-f32")]
            out_scale,
            #[cfg(feature = "signal-f32")]
            last_f,
            #[cfg(feature = "signal-i32")]
            plan,
        } => {
            #[cfg(feature = "signal-f32")]
            {
                digitize_fast(
                    i, domain, degenerate, in_min, out_min, bin_scale, out_scale, last_f,
                )
            }
            #[cfg(feature = "signal-i32")]
            {
                plan.digitize(i)
            }
        }
        _ => fallback_out_min,
    }
}

#[cfg(test)]
mod test_helper_dispatch_tests {
    use super::{digitize_from_tag_for_test, map_linear_from_tag_for_test, KindTag};
    use crate::foundation::{from_count, ONE};

    #[test]
    fn nonmatching_precompute_tags_return_the_requested_fallback() {
        assert_eq!(
            map_linear_from_tag_for_test(KindTag::Change, ONE, from_count(7)),
            from_count(7)
        );
        assert_eq!(
            digitize_from_tag_for_test(KindTag::Change, ONE, from_count(9)),
            from_count(9)
        );
    }
}

/// Map `u` into `[min_v, max_v]` (order-independent). i32 uses a wide product so
/// full-domain spans do not overflow intermediate mul.
fn random_level_in_range(u: u32, min_v: Signal, max_v: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        let t = (u as f32) / (u32::MAX as f32);
        let lo = min_v.min(max_v);
        let hi = min_v.max(max_v);
        lo + t * (hi - lo)
    }
    #[cfg(feature = "signal-i32")]
    {
        let lo = min_v.min(max_v) as i64;
        let hi = min_v.max(max_v) as i64;
        let span = hi - lo;
        if span <= 0 {
            return lo as i32;
        }
        let offset = ((u as u64) * (span as u64)) / (u32::MAX as u64);
        (lo + offset as i64) as i32
    }
}

fn random_count_in_range(u: u32, min_v: Signal, max_v: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    let (min_v, max_v) = (min_v as i32, max_v as i32);
    let lo = min_v.min(max_v) as i64;
    let hi = min_v.max(max_v) as i64;
    let span = hi - lo;
    if span <= 0 {
        return crate::foundation::from_count(lo as i32);
    }
    let offset = ((u as u64) * (span as u64)) / (u32::MAX as u64);
    crate::foundation::from_count((lo + offset as i64) as i32)
}

fn level_sqrt(i: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        if i <= 0.0 {
            0.0
        } else {
            sqrt_f32(i)
        }
    }
    #[cfg(feature = "signal-i32")]
    {
        isqrt_u48(i.max(0) as u64 * ONE as u64) as i32
    }
}

#[cfg(test)]
mod count_div_dispatch_tests {
    use super::Runtime;
    use crate::authoring::Weave;
    use crate::foundation::{from_count, CalcOp, KnotKind, PortSlot, SignalDomain};
    use crate::BindOpts;

    #[test]
    fn dynamic_count_division_uses_the_general_dispatch_path() {
        let mut builder = Weave::builder("dynamic-count-divisor").unwrap();
        let numerator = builder
            .knot("numerator", KnotKind::signal_in(SignalDomain::Count))
            .unwrap();
        let denominator = builder
            .knot("denominator", KnotKind::signal_in(SignalDomain::Count))
            .unwrap();
        let divide = builder
            .knot("divide", KnotKind::calc(CalcOp::Div, SignalDomain::Count))
            .unwrap();
        let numerator_out = builder.output(&numerator, "out").unwrap();
        let denominator_out = builder.output(&denominator, "out").unwrap();
        let divide_a = builder.input(&divide, "a").unwrap();
        let divide_b = builder.input(&divide, "b").unwrap();
        builder.connect(numerator_out, divide_a).unwrap();
        builder.connect(denominator_out, divide_b).unwrap();

        let mut runtime = Runtime::bind(builder.build().unwrap(), BindOpts::default()).unwrap();
        let numerator = runtime.sense_id("numerator").unwrap();
        let denominator = runtime.sense_id("denominator").unwrap();
        {
            let mut writer = runtime.port_writer();
            writer.set_sense(numerator, from_count(9)).unwrap();
            writer.set_sense(denominator, from_count(2)).unwrap();
        }
        runtime.loom();

        let divide = runtime.knot_id("divide").unwrap();
        assert_eq!(
            runtime.get_port_checked(divide, PortSlot::new(2)),
            Ok(from_count(4))
        );
    }
}

fn count_sqrt(i: Signal) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        if i <= 0.0 {
            0.0
        } else {
            (sqrt_f32(i) as i32) as f32
        }
    }
    #[cfg(feature = "signal-i32")]
    {
        isqrt_u32(i.max(0) as u32) as i32
    }
}

#[cfg(feature = "signal-f32")]
#[inline]
fn sqrt_f32(value: f32) -> f32 {
    #[cfg(feature = "std")]
    {
        value.sqrt()
    }
    #[cfg(not(feature = "std"))]
    {
        libm::sqrtf(value)
    }
}

#[cfg(all(test, feature = "signal-f32"))]
mod sqrt_f32_tests {
    #[test]
    fn libm_matches_std_across_f32_magnitudes() {
        let values = [
            f32::from_bits(1),
            f32::MIN_POSITIVE,
            1.0e-20,
            0.25,
            2.0,
            1.0e20,
            f32::MAX,
        ];

        for value in values {
            let expected = value.sqrt();
            let actual = libm::sqrtf(value);
            let tolerance = expected.abs() * (4.0 * f32::EPSILON);
            assert!(
                (actual - expected).abs() <= tolerance,
                "sqrt({value:e}): expected {expected:e}, got {actual:e}"
            );
        }
    }

    #[test]
    fn std_dispatch_preserves_native_sqrt_semantics() {
        for value in [f32::from_bits(1), 2.0, f32::MAX] {
            assert_eq!(super::sqrt_f32(value), value.sqrt());
        }
    }
}

/// Floor square root of `n < 2^48`, enough for a Level times `ONE`.
///
/// The table estimate of `1 / sqrt(n)` takes one Newton step. Subtracting 2 keeps it below
/// the true value, so the product is the root or one less and a single comparison settles it.
/// Nothing divides, because constrained 32-bit targets divide 64-bit values in software.
#[cfg(feature = "signal-i32")]
#[inline]
fn isqrt_u48(n: u64) -> u64 {
    debug_assert!(n < 1 << 48);
    // Keep the shift even and below 64. For zero, subtracting 2 wraps
    // the estimate, but multiplying it by m = 0 still gives zero.
    let shift = n.leading_zeros() & 62;
    let m = (n << shift) >> 32;
    let y = inv_sqrt_estimate(m);
    let correction = (3 << 31) - ((m * ((y * y) >> 31)) >> 30);
    let y = ((y * correction) >> 32).wrapping_sub(2);
    let root = (m * y) >> (30 + (shift >> 1));
    let next = root + 1;
    if next * next <= n {
        next
    } else {
        root
    }
}

/// Floor square root of `n`. The table estimate alone is within one of the root here.
#[cfg(feature = "signal-i32")]
#[inline]
fn isqrt_u32(n: u32) -> u32 {
    let shift = n.leading_zeros() & !1;
    // Widen first: zero requires a shift of 32.
    let m = u64::from(n) << shift;
    let root = (m * inv_sqrt_estimate(m)) >> (46 + (shift >> 1));
    let next = root + 1;
    if next * next <= u64::from(n) {
        next as u32
    } else {
        root as u32
    }
}

/// `2^46 / sqrt(m)` for `2^30 <= m < 2^32`, slightly low, interpolated from [`INV_SQRT`].
#[cfg(feature = "signal-i32")]
#[inline]
fn inv_sqrt_estimate(m: u64) -> u64 {
    let entry = u64::from(INV_SQRT[(m >> 24) as usize & 0xff]);
    (entry & !0xfff) - (entry & 0xfff) * ((m >> 12) & 0xfff)
}

/// Bit-by-bit floor square root that builds [`INV_SQRT`] at compile time.
#[cfg(feature = "signal-i32")]
const fn isqrt_by_bits(mut n: u64) -> u64 {
    let mut root = 0;
    let mut bit = 1u64 << 62;
    while bit != 0 {
        if n >= root + bit {
            n -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    root
}

/// Start value (upper 20 bits) and slope (lower 12) of each line, by the top byte of `m`.
/// Of the entries below 64 only the first is used, for zero; the full 256 let a mask replace
/// the bounds check.
#[cfg(feature = "signal-i32")]
static INV_SQRT: [u32; 256] = {
    let mut table = [0; 256];
    let mut top = 64;
    while top < 256 {
        let start = isqrt_by_bits((1 << 48) / top);
        let end = isqrt_by_bits((1 << 48) / (top + 1));
        let middle = isqrt_by_bits((1 << 49) / (2 * top + 1));
        // The curve sags below its chord. Lowering the line by that sag keeps it under the curve.
        let sag = (start + end) / 2 - middle + 8;
        let mut value = (start - sag) >> 2;
        if value > 0x7_ffff {
            value = 0x7_ffff;
        }
        table[top as usize] = ((value << 12) | ((start - end + 3) >> 2)) as u32;
        top += 1;
    }
    table
};

#[cfg(all(test, feature = "signal-i32"))]
#[test]
fn isqrt_is_exact_where_the_root_changes() {
    // An estimate that is too high fails just below a square, one that is too low fails on it.
    for root in (0..65_536u64).chain((65_536..1 << 24).step_by(251)) {
        let square = root * root;
        assert_eq!(isqrt_by_bits(square), root);
        assert_eq!(isqrt_u48(square), root);
        assert_eq!(isqrt_u48(square + 2 * root), root);
        if root < 65_536 {
            assert_eq!(isqrt_u32(square as u32), root as u32);
            assert_eq!(isqrt_u32((square + 2 * root) as u32), root as u32);
        }
    }
}

#[cfg(all(test, feature = "signal-i32"))]
mod random_i32_range_tests {
    use super::{random_count_in_range, random_level_in_range};

    #[test]
    fn full_i32_ranges_preserve_both_endpoints() {
        for range in [(i32::MIN, i32::MAX), (i32::MAX, i32::MIN)] {
            assert_eq!(random_level_in_range(0, range.0, range.1), i32::MIN);
            assert_eq!(random_level_in_range(u32::MAX, range.0, range.1), i32::MAX);
            assert_eq!(random_count_in_range(0, range.0, range.1), i32::MIN);
            assert_eq!(random_count_in_range(u32::MAX, range.0, range.1), i32::MAX);
        }
    }
}

#[cfg(test)]
mod domain_math_tests {
    use super::{
        count_abs, count_add, count_div, count_mul, count_neg, count_sqrt, count_sub,
        count_to_level, level_sqrt, level_to_count,
    };
    use crate::foundation::{from_count, from_level};

    #[test]
    fn count_arithmetic_is_integer_and_saturating() {
        assert_eq!(count_mul(from_count(6), from_count(7)), from_count(42));
        assert_eq!(
            count_mul(from_count(50_000), from_count(50_000)),
            from_count(i32::MAX)
        );
        assert_eq!(count_div(from_count(7), from_count(2)), from_count(3));
        assert_eq!(count_div(from_count(7), from_count(0)), from_count(0));
        assert_eq!(
            count_div(from_count(i32::MIN), from_count(-1)),
            from_count(i32::MAX)
        );
        assert_eq!(
            count_add(from_count(i32::MAX), from_count(1)),
            from_count(i32::MAX)
        );
        assert_eq!(
            count_sub(from_count(i32::MIN), from_count(1)),
            from_count(i32::MIN)
        );
        assert_eq!(count_abs(from_count(i32::MIN)), from_count(i32::MAX));
        assert_eq!(count_neg(from_count(i32::MIN)), from_count(i32::MAX));
    }

    #[test]
    fn numeric_conversions_round_and_saturate() {
        assert_eq!(level_to_count(from_level(2.5)), from_count(3));
        assert_eq!(level_to_count(from_level(-2.5)), from_count(-3));
        assert_eq!(count_to_level(from_count(2)), from_level(2.0));

        #[cfg(feature = "signal-i32")]
        assert_eq!(count_to_level(i32::MAX), i32::MAX);
    }

    #[test]
    fn sqrt_respects_level_and_count_representations() {
        assert_eq!(level_sqrt(from_level(0.25)), from_level(0.5));
        assert_eq!(count_sqrt(from_count(15)), from_count(3));
        assert_eq!(count_sqrt(from_count(-1)), from_count(0));
    }
}

#[cfg(test)]
mod digitize_tests {
    use super::{digitize_for_domain_test, digitize_for_test};
    use crate::foundation::{from_count, SignalDomain, ONE, ZERO};

    #[test]
    fn digitize_precompute_matches_endpoints_and_mids() {
        let steps = 4u16;
        let in0 = from_count(0);
        let in4 = from_count(4);
        let o0 = from_count(0);
        let o30 = from_count(30);
        assert_eq!(
            digitize_for_test(from_count(0), steps, in0, in4, o0, o30),
            from_count(0)
        );
        assert_eq!(
            digitize_for_test(from_count(1), steps, in0, in4, o0, o30),
            from_count(10)
        );
        assert_eq!(
            digitize_for_test(from_count(2), steps, in0, in4, o0, o30),
            from_count(20)
        );
        assert_eq!(
            digitize_for_test(from_count(3), steps, in0, in4, o0, o30),
            from_count(30)
        );
        assert_eq!(
            digitize_for_test(from_count(4), steps, in0, in4, o0, o30),
            from_count(30)
        );
        assert_eq!(
            digitize_for_test(ONE, 1, ZERO, ONE, from_count(7), from_count(9)),
            from_count(7)
        );
    }

    #[test]
    fn count_digitize_truncates_non_divisible_ranges() {
        assert_eq!(
            digitize_for_domain_test(
                SignalDomain::Count,
                from_count(1),
                4,
                from_count(0),
                from_count(3),
                from_count(0),
                from_count(10),
            ),
            from_count(3)
        );
    }

    #[test]
    fn digitize_descends_to_a_lower_output() {
        let digitize = |input, out_min| {
            digitize_for_domain_test(
                SignalDomain::Count,
                from_count(input),
                4,
                from_count(0),
                from_count(3),
                from_count(out_min),
                from_count(0),
            )
        };
        assert_eq!(digitize(0, 9), from_count(9));
        assert_eq!(digitize(1, 9), from_count(6));
        assert_eq!(digitize(3, 9), from_count(0));
        #[cfg(feature = "signal-i32")]
        assert_eq!(digitize(1, 10), 7, "the offset truncates toward zero");
    }
}

#[cfg(test)]
mod map_tests {
    use super::{map_linear_for_domain_test, map_linear_for_test};
    use crate::foundation::{from_count, SignalDomain, ONE, ZERO};

    #[cfg(feature = "signal-i32")]
    use crate::runtime_impl::kind_tag::{I32MapPlan, KindTag};

    #[test]
    fn map_precompute_endpoints_mid_and_degenerate() {
        let i0 = from_count(0);
        let i4 = from_count(4);
        let o0 = from_count(0);
        let o40 = from_count(40);
        assert_eq!(map_linear_for_test(from_count(0), i0, i4, o0, o40), o0);
        assert_eq!(
            map_linear_for_test(from_count(2), i0, i4, o0, o40),
            from_count(20)
        );
        assert_eq!(map_linear_for_test(from_count(4), i0, i4, o0, o40), o40);
        assert_eq!(map_linear_for_test(from_count(8), i0, i4, o0, o40), o40);
        assert_eq!(map_linear_for_test(from_count(-2), i0, i4, o0, o40), o0);
        assert_eq!(
            map_linear_for_test(ONE, from_count(3), from_count(3), from_count(7), o40),
            from_count(7)
        );
        let mid = map_linear_for_test(
            #[cfg(feature = "signal-f32")]
            {
                0.5
            },
            #[cfg(feature = "signal-i32")]
            {
                ONE / 2
            },
            ZERO,
            ONE,
            ZERO,
            ONE,
        );
        #[cfg(feature = "signal-f32")]
        assert!((mid - 0.5).abs() < 1e-5);
        #[cfg(feature = "signal-i32")]
        assert_eq!(mid, ONE / 2);
    }

    #[test]
    fn count_map_truncates_non_divisible_ranges() {
        assert_eq!(
            map_linear_for_domain_test(
                SignalDomain::Count,
                from_count(1),
                from_count(0),
                from_count(3),
                from_count(0),
                from_count(10),
            ),
            from_count(3)
        );
    }

    #[cfg(feature = "signal-i32")]
    #[test]
    fn map_full_i32_range_uses_wide_intermediates() {
        assert_eq!(
            map_linear_for_test(i32::MIN, i32::MIN, i32::MAX, i32::MIN, i32::MAX),
            i32::MIN
        );
        assert_eq!(
            map_linear_for_test(i32::MAX, i32::MIN, i32::MAX, i32::MIN, i32::MAX),
            i32::MAX
        );
        assert_eq!(
            map_linear_for_test(0, i32::MIN, i32::MAX, i32::MIN, i32::MAX),
            0
        );

        assert_eq!(
            map_linear_for_test(i32::MIN, i32::MIN, i32::MAX, i32::MAX, i32::MIN),
            i32::MAX
        );
        assert_eq!(
            map_linear_for_test(i32::MAX, i32::MIN, i32::MAX, i32::MAX, i32::MIN),
            i32::MIN
        );
        assert_eq!(
            map_linear_for_test(0, i32::MIN, i32::MAX, i32::MAX, i32::MIN),
            -1
        );
    }

    #[cfg(feature = "signal-i32")]
    #[test]
    fn map_full_i32_output_range_clamps_inputs_outside_range() {
        assert_eq!(
            map_linear_for_test(i32::MIN, -1, 1, i32::MIN, i32::MAX),
            i32::MIN
        );
        assert_eq!(
            map_linear_for_test(i32::MAX, -1, 1, i32::MIN, i32::MAX),
            i32::MAX
        );
    }

    #[cfg(feature = "signal-i32")]
    fn reference_i32_map(input: i32, in_min: i32, in_max: i32, out_min: i32, out_max: i32) -> i32 {
        let den = (in_max as i128) - (in_min as i128);
        if den == 0 {
            return out_min;
        }
        let t = ((input as i128) - (in_min as i128)).clamp(0, den);
        ((out_min as i128) + t * ((out_max as i128) - (out_min as i128)) / den) as i32
    }

    #[cfg(feature = "signal-i32")]
    fn i32_map_plan(tag: KindTag) -> I32MapPlan {
        match tag {
            KindTag::Map { plan, .. } => plan,
            _ => panic!("map precompute must return a Map tag"),
        }
    }

    #[cfg(feature = "signal-i32")]
    #[test]
    fn map_i32_uses_specialized_bind_plans() {
        let plan = |in_min, in_max, out_min, out_max| {
            i32_map_plan(KindTag::map_precomputed(
                SignalDomain::Count,
                in_min,
                in_max,
                out_min,
                out_max,
            ))
        };

        assert!(matches!(plan(3, 3, 7, 9), I32MapPlan::Constant { .. }));
        assert!(matches!(plan(-8, 8, 5, 21), I32MapPlan::Unit { .. }));
        assert!(matches!(plan(0, 8, 0, 16), I32MapPlan::Scale { .. }));
        assert!(matches!(plan(0, 8, 0, 4), I32MapPlan::Shift { .. }));
        assert!(matches!(plan(0, 10, 0, 3), I32MapPlan::Divide { .. }));
    }

    #[cfg(feature = "signal-i32")]
    #[test]
    #[should_panic(expected = "map precompute must return a Map tag")]
    fn i32_map_plan_rejects_non_map_tags() {
        let _ = i32_map_plan(KindTag::Change);
    }

    #[cfg(feature = "signal-i32")]
    #[test]
    fn map_i32_matches_wide_reference_across_edge_and_seeded_ranges() {
        let cases = [
            (i32::MIN, i32::MAX, i32::MIN, i32::MAX),
            (i32::MIN, i32::MAX, i32::MAX, i32::MIN),
            (-65_536, 65_536, 0, 65_536),
            (0, 8, 0, 16),
            (0, 8, 0, 4),
            (0, 10, -37, 997),
            (3, 3, -5, 42),
        ];
        for (in_min, in_max, out_min, out_max) in cases {
            for input in [
                i32::MIN,
                in_min.saturating_sub(1),
                in_min,
                0,
                in_max,
                in_max.saturating_add(1),
                i32::MAX,
            ] {
                assert_eq!(
                    map_linear_for_domain_test(
                        SignalDomain::Count,
                        input,
                        in_min,
                        in_max,
                        out_min,
                        out_max,
                    ),
                    reference_i32_map(input, in_min, in_max, out_min, out_max),
                    "input={input}, in={in_min}..{in_max}, out={out_min}..{out_max}"
                );
            }
        }

        let mut state = 0x9E37_79B9u32;
        for _ in 0..512 {
            let next = |state: &mut u32| {
                *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *state as i32
            };
            let a = next(&mut state);
            let b = next(&mut state);
            let (in_min, in_max) = if a <= b { (a, b) } else { (b, a) };
            let out_min = next(&mut state);
            let out_max = next(&mut state);
            let input = next(&mut state);
            assert_eq!(
                map_linear_for_domain_test(
                    SignalDomain::Count,
                    input,
                    in_min,
                    in_max,
                    out_min,
                    out_max,
                ),
                reference_i32_map(input, in_min, in_max, out_min, out_max),
            );
        }
    }
}
