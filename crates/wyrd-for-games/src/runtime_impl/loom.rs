//! Settle a bound graph in one topological pass without allocating graph topology.
//!
//! Seed SignalIn and OnStart before walking the compiled steps. Each step gathers
//! its inputs, updates knot state and makes outputs available to later steps.

use crate::foundation::{
    is_truthy, CompareOp, FlagPriority, KnotId, PortSlot, Signal, SignalDomain, ONE, ZERO,
};

use alloc::vec::Vec;

use crate::runtime_impl::bind::{CompiledPlan, Runtime, SenseSeed, Step, MAX_PORTS};
use crate::runtime_impl::handles::{CmdId, HostPathId};
use crate::runtime_impl::kind_tag::KindTag;
use crate::runtime_impl::outbox::{Emit, SignalOutSample};

impl Runtime {
    /// Advance knot state once and append the resulting signals and commands to the outbox.
    ///
    /// Call [`Self::begin_frame`] to clear the previous frame's effects. Calling
    /// `loom` again without it advances the graph again and shares the same emit cap.
    pub fn loom(&mut self) {
        if self.fixed_ports_dirty {
            for &idx in &self.plan.clear_port_idx {
                self.port_vals[idx as usize] = ZERO;
            }
            for &(kid, value) in &self.plan.constants {
                self.port_vals[usize::from(kid) * MAX_PORTS] = value;
            }
            self.fixed_ports_dirty = false;
        }
        let mut state = LoomState {
            owner: self.owner,
            sense_values: &self.sense_values,
            port_vals: &mut self.port_vals,
            prev_in: &mut self.prev_in,
            prev_dec: &mut self.prev_dec,
            counter: &mut self.counter,
            flag: &mut self.flag,
            timer_left: &mut self.timer_left,
            on_start_done: &mut self.on_start_done,
            delay_buf: &mut self.delay_buf,
            delay_head: &mut self.delay_head,
            out_signals: &mut self.out_signals,
            out_emits: &mut self.out_emits,
            dropped_emits: &mut self.dropped_emits,
            rng: &mut self.rng,
        };
        state.settle(&self.plan);
        // Phase 2 marks a completed loom pass; restore rejects checkpoints captured mid-settle.
        self.phase = 2;
    }
}

/// Disjoint execution borrows keep immutable table access independent of writes.
/// This view owns no storage and never clones the plan's Arc.
struct LoomState<'a> {
    owner: usize,
    sense_values: &'a [Signal],
    port_vals: &'a mut [Signal],
    prev_in: &'a mut Vec<Signal>,
    prev_dec: &'a mut Vec<Signal>,
    counter: &'a mut Vec<i32>,
    flag: &'a mut Vec<bool>,
    timer_left: &'a mut Vec<u16>,
    on_start_done: &'a mut Vec<bool>,
    delay_buf: &'a mut [Signal],
    delay_head: &'a mut [u16],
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
        for &seed in &plan.sense_seeds {
            match seed {
                SenseSeed::SignalIn { kid } => {
                    let v = self.sense_values[usize::from(kid)];
                    self.set_port_hot(kid, PortSlot::new(0), v);
                }
                SenseSeed::OnStart { kid } => {
                    let ki = usize::from(kid);
                    let v = if !self.on_start_done[ki] {
                        self.on_start_done[ki] = true;
                        ONE
                    } else {
                        ZERO
                    };
                    self.set_port_hot(kid, PortSlot::new(0), v);
                }
            }
        }

        for step in &plan.steps {
            self.settle_step(plan, step);
        }
    }

    #[inline]
    fn set_port_hot(&mut self, knot: KnotId, slot: PortSlot, value: Signal) {
        self.port_vals[usize::from(knot) * MAX_PORTS + usize::from(slot)] = value;
    }

    /// Copy one knot's wired inputs into its port row, then evaluate it.
    ///
    /// A bound graph is acyclic, so no input reads a port of the knot being written.
    #[inline]
    fn settle_step(&mut self, plan: &CompiledPlan, step: &Step) {
        let ki = usize::from(step.kid);
        let base = ki * MAX_PORTS;
        let [first, second] = step.inputs;
        let ports: &mut [Signal; MAX_PORTS];
        let in0;
        if first.is_only_slot_zero() {
            in0 = self.port_vals[first.address()];
            ports = port_row(self.port_vals, base);
            ports[0] = in0;
        } else if first.is_pair() {
            let value = self.port_vals[first.address()];
            let value2 = self.port_vals[second.address()];
            ports = port_row(self.port_vals, base);
            ports[second.slot()] = value2;
            ports[first.slot()] = value;
            // Slot 0 usually arrives as a copy. Using the copied value keeps a serial
            // chain from waiting for its own port store at every knot.
            in0 = if first.slot() == 0 { value } else { ports[0] };
        } else {
            let start = first.address();
            for &(from, fs, ts) in &plan.inbound_edges[start..start + first.range_len()] {
                self.port_vals[base + usize::from(ts)] =
                    self.port_vals[usize::from(from) * MAX_PORTS + usize::from(fs)];
            }
            ports = port_row(self.port_vals, base);
            in0 = ports[0];
        }
        match step.tag {
            KindTag::Not => {
                let i = in0;
                let o = if is_truthy(i) { ZERO } else { ONE };
                ports[1] = o;
            }
            KindTag::And { arity } => {
                let mut ok = is_truthy(in0);
                for s in 1..arity {
                    if !ok {
                        break;
                    }
                    ok = is_truthy(ports[usize::from(s)]);
                }
                ports[usize::from(arity)] = if ok { ONE } else { ZERO };
            }
            KindTag::Or { arity } => {
                let mut ok = is_truthy(in0);
                for s in 1..arity {
                    if ok {
                        break;
                    }
                    ok = is_truthy(ports[usize::from(s)]);
                }
                ports[usize::from(arity)] = if ok { ONE } else { ZERO };
            }
            KindTag::RisingFromZero => {
                let i = in0;
                let prev = self.prev_in[ki];
                let o = if !is_truthy(prev) && is_truthy(i) {
                    ONE
                } else {
                    ZERO
                };
                self.prev_in[ki] = i;
                ports[1] = o;
            }
            KindTag::Compare { op, rhs_const } => {
                let lhs = in0;
                let rhs = match rhs_const {
                    Some(c) => c,
                    None => ports[1],
                };
                let o = if compare(op, lhs, rhs) { ONE } else { ZERO };
                ports[2] = o;
            }
            KindTag::Flag {
                priority,
                enable_toggle,
            } => {
                let set_l = in0;
                let reset_l = ports[1];
                let toggle_l = ports[2];
                let set = is_truthy(set_l);
                let reset = is_truthy(reset_l);
                let toggle = enable_toggle && !is_truthy(self.prev_in[ki]) && is_truthy(toggle_l);
                let mut st = self.flag[ki];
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
                self.prev_in[ki] = toggle_l;
                self.flag[ki] = st;
                ports[3] = if st { ONE } else { ZERO };
            }
            KindTag::Counter => {
                let inc = in0;
                let dec = ports[1];
                let reset = ports[2];
                if is_truthy(reset) {
                    self.counter[ki] = 0;
                }
                if !is_truthy(self.prev_in[ki]) && is_truthy(inc) {
                    self.counter[ki] = self.counter[ki].saturating_add(1);
                }
                if !is_truthy(self.prev_dec[ki]) && is_truthy(dec) {
                    self.counter[ki] = self.counter[ki].saturating_sub(1);
                }
                self.prev_in[ki] = inc;
                self.prev_dec[ki] = dec;
                ports[3] = crate::from_count(self.counter[ki]);
            }
            KindTag::TimerPulseHold { ticks } => {
                let start = in0;
                let prev = self.prev_in[ki];
                if !is_truthy(prev) && is_truthy(start) {
                    self.timer_left[ki] = ticks;
                }
                self.prev_in[ki] = start;
                if self.timer_left[ki] > 0 {
                    ports[1] = ONE;
                    self.timer_left[ki] -= 1;
                } else {
                    ports[1] = ZERO;
                }
            }
            KindTag::TimerFedCountdown { ticks } => {
                let feed = in0;
                let prev = self.prev_in[ki];
                if is_truthy(feed) {
                    if !is_truthy(prev) {
                        self.timer_left[ki] = ticks;
                    }
                    if self.timer_left[ki] > 0 {
                        self.timer_left[ki] -= 1;
                    }
                    let active = if self.timer_left[ki] == 0 { ONE } else { ZERO };
                    ports[1] = active;
                } else {
                    self.timer_left[ki] = 0;
                    ports[1] = ZERO;
                }
                self.prev_in[ki] = feed;
            }
            KindTag::Delay { ticks, offset } => {
                let i = in0;
                if ticks == 0 {
                    ports[1] = i;
                } else {
                    let len = usize::from(ticks);
                    let off = usize::from(offset);
                    let head = self.delay_head[ki] as usize;
                    let o = self.delay_buf[off + head];
                    self.delay_buf[off + head] = i;
                    let next = head + 1;
                    self.delay_head[ki] = if next == len { 0 } else { next as u16 };
                    ports[1] = o;
                }
            }
            KindTag::CalcAdd { domain } => {
                let a = in0;
                let b = ports[1];
                let out = match domain {
                    SignalDomain::Count => count_add(a, b),
                    _ => crate::foundation::signal_ops::sat_add(a, b),
                };
                ports[2] = out;
            }
            KindTag::CalcSub { domain } => {
                let a = in0;
                let b = ports[1];
                let out = match domain {
                    SignalDomain::Count => count_sub(a, b),
                    _ => crate::foundation::signal_ops::sat_sub(a, b),
                };
                ports[2] = out;
            }
            KindTag::CalcMulLevel => {
                let a = in0;
                let b = ports[1];
                ports[2] = crate::foundation::signal_ops::mul(a, b);
            }
            KindTag::CalcMulCount => {
                let a = in0;
                let b = ports[1];
                ports[2] = count_mul(a, b);
            }
            KindTag::CalcDivLevel => {
                let a = in0;
                let b = ports[1];
                ports[2] = crate::foundation::signal_ops::div(a, b);
            }
            KindTag::CalcDivCount => {
                let a = in0;
                let b = ports[1];
                ports[2] = count_div(a, b);
            }
            KindTag::CalcDivLevelConst { divisor } => {
                let a = in0;
                ports[2] = crate::foundation::signal_ops::div(a, divisor);
            }
            KindTag::CalcDivCountConst { divisor } => {
                let a = in0;
                ports[2] = count_div(a, divisor);
            }
            KindTag::Abs { domain } => {
                let i = in0;
                let o = match domain {
                    SignalDomain::Count => count_abs(i),
                    _ => level_abs(i),
                };
                ports[1] = o;
            }
            KindTag::Neg { domain } => {
                let i = in0;
                let o = match domain {
                    SignalDomain::Count => count_neg(i),
                    _ => level_neg(i),
                };
                ports[1] = o;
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
                let i = in0;
                #[cfg(feature = "signal-f32")]
                let o = map_linear_fast(
                    i,
                    domain,
                    degenerate,
                    in_min,
                    out_min,
                    inv_in_span,
                    out_span,
                );
                #[cfg(feature = "signal-i32")]
                let o = plan.map(i);
                ports[1] = o;
            }
            KindTag::Select => {
                let sel = in0;
                let a = ports[1];
                let b = ports[2];
                let o = if is_truthy(sel) { b } else { a };
                ports[3] = o;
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
                let i = in0;
                #[cfg(feature = "signal-f32")]
                let o = digitize_fast(
                    i, domain, degenerate, in_min, out_min, bin_scale, out_scale, last_f,
                );
                #[cfg(feature = "signal-i32")]
                let o = plan.digitize(i);
                ports[1] = o;
            }
            KindTag::Threshold {
                high,
                low,
                use_hysteresis,
            } => {
                let x = in0;
                let prev = self.flag[ki];
                let mut latched = prev;
                if use_hysteresis {
                    if latched {
                        if x < low {
                            latched = false;
                        }
                    } else if x >= high {
                        latched = true;
                    }
                } else {
                    latched = x >= high;
                }
                self.flag[ki] = latched;
                ports[1] = if latched { ONE } else { ZERO };
                ports[2] = if !prev && latched { ONE } else { ZERO };
                ports[3] = if prev && !latched { ONE } else { ZERO };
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
                // Unwired min/max ports default to ZERO / ONE (not cleared gather zeros).
                let min_v = if min_wired { in0 } else { ZERO };
                let max_v = if max_wired {
                    ports[1]
                } else {
                    match tag {
                        KindTag::RandomCount { .. } => crate::foundation::from_count(1),
                        _ => ONE,
                    }
                };
                let gate = ports[2];
                let prev = self.prev_in[ki];
                let rising = !is_truthy(prev) && is_truthy(gate);
                let sample = if require_gate { rising } else { true };
                if sample {
                    let u = next_rng_u32(self.rng);
                    let o = match tag {
                        KindTag::RandomCount { .. } => random_count_in_range(u, min_v, max_v),
                        _ => random_level_in_range(u, min_v, max_v),
                    };
                    ports[3] = o;
                    // Last sample is stashed in `counter` (shared rune storage).
                    #[cfg(feature = "signal-f32")]
                    {
                        self.counter[ki] = o.to_bits() as i32;
                    }
                    #[cfg(feature = "signal-i32")]
                    {
                        self.counter[ki] = o;
                    }
                } else {
                    #[cfg(feature = "signal-f32")]
                    {
                        ports[3] = f32::from_bits(self.counter[ki] as u32);
                    }
                    #[cfg(feature = "signal-i32")]
                    {
                        ports[3] = self.counter[ki];
                    }
                }
                self.prev_in[ki] = gate;
            }
            KindTag::SqrtLevel => {
                let i = in0;
                let o = level_sqrt(i);
                ports[1] = o;
            }
            KindTag::SqrtCount => {
                let i = in0;
                let o = count_sqrt(i);
                ports[1] = o;
            }
            KindTag::ConvertBoolToLevel | KindTag::ConvertIdentity => {
                let i = in0;
                ports[1] = i;
            }
            KindTag::ConvertBoolToCount => {
                let i = in0;
                let o = crate::foundation::from_count(i32::from(is_truthy(i)));
                ports[1] = o;
            }
            KindTag::ConvertLevelToBool | KindTag::ConvertCountToBool => {
                let i = in0;
                ports[1] = if is_truthy(i) { ONE } else { ZERO };
            }
            KindTag::ConvertLevelToCount => {
                let i = in0;
                ports[1] = level_to_count(i);
            }
            KindTag::ConvertCountToLevel => {
                let i = in0;
                ports[1] = count_to_level(i);
            }
            KindTag::Xor => {
                let a = is_truthy(in0);
                let b = is_truthy(ports[1]);
                ports[2] = if a ^ b { ONE } else { ZERO };
            }
            KindTag::FallingToZero => {
                let i = in0;
                let prev = self.prev_in[ki];
                let o = if is_truthy(prev) && !is_truthy(i) {
                    ONE
                } else {
                    ZERO
                };
                self.prev_in[ki] = i;
                ports[1] = o;
            }
            KindTag::Change => {
                let i = in0;
                let prev = self.prev_in[ki];
                let o = if is_truthy(prev) != is_truthy(i) {
                    ONE
                } else {
                    ZERO
                };
                self.prev_in[ki] = i;
                ports[1] = o;
            }
            KindTag::Clamp { min, max } => {
                debug_assert!(min <= max);
                let i = in0;
                let o = if i < min {
                    min
                } else if i > max {
                    max
                } else {
                    i
                };
                ports[1] = o;
            }
            KindTag::SignalOut => {
                let v = in0;
                self.out_signals.push(SignalOutSample {
                    path: HostPathId::new(self.owner, step.act),
                    value: v,
                });
            }
            KindTag::EmitCommand { enable_wired } => {
                let trig = in0;
                // Unwired enable is treated as always on.
                let enable = if enable_wired { ports[1] } else { ONE };
                let payload = ports[2];
                let prev = self.prev_in[ki];
                if !is_truthy(prev) && is_truthy(trig) && is_truthy(enable) {
                    push_emit(
                        self.out_emits,
                        self.dropped_emits,
                        plan.max_emits_per_tick,
                        CmdId::new(self.owner, step.act),
                        payload,
                    );
                }
                self.prev_in[ki] = trig;
            }
        }
    }
}

/// One knot's fixed-size port row, so slot accesses need no further bounds checks.
#[inline]
fn port_row(port_vals: &mut [Signal], base: usize) -> &mut [Signal; MAX_PORTS] {
    (&mut port_vals[base..base + MAX_PORTS])
        .try_into()
        .expect("every knot owns a full port row")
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

fn compare(op: CompareOp, lhs: Signal, rhs: Signal) -> bool {
    match op {
        CompareOp::Eq => lhs == rhs,
        CompareOp::Ne => lhs != rhs,
        CompareOp::Lt => lhs < rhs,
        CompareOp::Lte => lhs <= rhs,
        CompareOp::Gt => lhs > rhs,
        CompareOp::Gte => lhs >= rhs,
    }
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

/// Public-for-tests digitize via the same precompute path as loom (shipped code).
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
            map_linear_from_tag_for_test(KindTag::Not, ONE, from_count(7)),
            from_count(7)
        );
        assert_eq!(
            digitize_from_tag_for_test(KindTag::Not, ONE, from_count(9)),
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
        if i <= 0 {
            0
        } else {
            isqrt_u48((i as u64) * (ONE as u64)) as i32
        }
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
        if i <= 0 {
            0
        } else {
            isqrt_u32(i as u32) as i32
        }
    }
}

/// `no_std` square root for the float signal path.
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

/// Floor square root of `0 < n < 2^48`, enough for a Level times `ONE`.
///
/// The table estimate of `1 / sqrt(n)` takes one Newton step. Subtracting 2 keeps it below
/// the true value, so the product is the root or one less and a single comparison settles it.
/// Nothing divides, because constrained 32-bit targets divide 64-bit values in software.
#[cfg(feature = "signal-i32")]
#[inline]
fn isqrt_u48(n: u64) -> u64 {
    debug_assert!(n > 0 && n < 1 << 48);
    let shift = n.leading_zeros() & !1;
    let m = (n << shift) >> 32;
    let y = inv_sqrt_estimate(m);
    let correction = (3 << 31) - ((m * ((y * y) >> 31)) >> 30);
    let y = ((y * correction) >> 32) - 2;
    let root = (m * y) >> (30 + (shift >> 1));
    let next = root + 1;
    if next * next <= n {
        next
    } else {
        root
    }
}

/// Floor square root of `n > 0`. The table estimate alone is within one of the root here.
#[cfg(feature = "signal-i32")]
#[inline]
fn isqrt_u32(n: u32) -> u32 {
    debug_assert!(n > 0);
    let shift = n.leading_zeros() & !1;
    let m = u64::from(n << shift);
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
/// Entries below 64 are unused; the full 256 let a mask replace the bounds check.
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
    for root in (1..65_536u64).chain((65_536..1 << 24).step_by(251)) {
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
        let _ = i32_map_plan(KindTag::Not);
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
