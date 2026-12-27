#![allow(dead_code)] // each bench binary uses a subset of helpers

//! Shared Divan fixtures for comparing weave setup and frame costs.

use wyrd::SignalDomain;
use wyrd::{
    from_count, from_level, CalcOp, CompareOp, FlagPriority, KnotKind, Seed, Signal, TimerMode,
    ONE, ZERO,
};
use wyrd::{BindOpts, Runtime};
use wyrd::{
    Budget, KnotDef, Pattern, PatternDef, PatternExportDef, PortRefDef, ThreadDef, Weave, WeaveDef,
};

/// Use the same raised limits for deep graphs in bind and instantiate benchmarks.
pub fn deep_budget() -> Budget {
    Budget {
        max_chain_depth: 512,
        max_knots: 512,
        max_threads: 1024,
        ..Budget::default()
    }
}

pub fn bind_deep(weave: &Weave) -> Runtime {
    bind_deep_owned(weave.clone())
}

pub fn bind_deep_owned(weave: Weave) -> Runtime {
    Runtime::bind(
        weave,
        BindOpts {
            budget: deep_budget(),
            ..BindOpts::default()
        },
    )
    .unwrap()
}

/// `n` counts only the Not knots, excluding the constant and output.
pub fn chain_not_weave(n: usize) -> Weave {
    let mut b = Weave::builder("chain").unwrap();
    let mut prev = b
        .knot("c0", KnotKind::constant(ONE, SignalDomain::Bool))
        .unwrap();
    for i in 0..n {
        let id = format!("n{i}");
        let next = b.knot(&id, KnotKind::not()).unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "in").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    b.build().unwrap()
}

pub fn chain_not(n: usize) -> (Weave, Runtime) {
    let weave = chain_not_weave(n);
    let rt = bind_deep(&weave);
    (weave, rt)
}

pub fn and_door() -> (Weave, Runtime) {
    let mut b = Weave::builder("door").unwrap();
    let pa = b
        .knot("plate_a", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let pb = b
        .knot("plate_b", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_both = b.knot("both", KnotKind::and2()).unwrap();
    let from = b.output(&pa, "out").unwrap();
    let to = b.input(&k_both, "in_0").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&pb, "out").unwrap();
    let to = b.input(&k_both, "in_1").unwrap();
    b.connect(from, to).unwrap();
    let k_door = b
        .knot(
            "door",
            KnotKind::signal_out("door.open", SignalDomain::Bool),
        )
        .unwrap();
    let from = b.output(&k_both, "out").unwrap();
    let to = b.input(&k_door, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

pub fn map_digitize_chain() -> (Weave, Runtime) {
    let mut b = Weave::builder("md").unwrap();
    let k_in = b
        .knot("in", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    let k_map = b
        .knot(
            "map",
            KnotKind::Map {
                domain: SignalDomain::Level,
                in_min: ZERO,
                in_max: ONE,
                out_min: ZERO,
                out_max: ONE,
            },
        )
        .unwrap();
    let k_dig = b
        .knot(
            "dig",
            KnotKind::Digitize {
                domain: SignalDomain::Level,
                steps: 8,
                in_min: ZERO,
                in_max: ONE,
                out_min: ZERO,
                out_max: ONE,
            },
        )
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&k_in, "out").unwrap();
    let to = b.input(&k_map, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_map, "out").unwrap();
    let to = b.input(&k_dig, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_dig, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

pub fn calc_abs_chain() -> (Weave, Runtime) {
    let mut b = Weave::builder("ca").unwrap();
    let k_a = b
        .knot("a", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    let k_b = b
        .knot("b", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    let k_add = b
        .knot(
            "add",
            KnotKind::Calc {
                domain: SignalDomain::Level,
                op: CalcOp::Add,
            },
        )
        .unwrap();
    let k_abs = b
        .knot(
            "abs",
            KnotKind::Abs {
                domain: SignalDomain::Level,
            },
        )
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&k_a, "out").unwrap();
    let to = b.input(&k_add, "a").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_b, "out").unwrap();
    let to = b.input(&k_add, "b").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_add, "out").unwrap();
    let to = b.input(&k_abs, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_abs, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

/// Vary one ring's length without changing the number of knots.
pub fn delay_chain(ticks: u16) -> (Weave, Runtime) {
    let mut b = Weave::builder("dl").unwrap();
    let k_in = b
        .knot("in", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_d = b.knot("d", KnotKind::Delay { ticks }).unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_in, "out").unwrap();
    let to = b.input(&k_d, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_d, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

pub fn random_gated() -> (Weave, Runtime) {
    let mut b = Weave::builder("rnd").unwrap();
    let k_g = b
        .knot("g", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_r = b
        .knot("r", KnotKind::random(true, SignalDomain::Level))
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&k_g, "out").unwrap();
    let to = b.input(&k_r, "gate").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_r, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(
        weave.clone(),
        BindOpts {
            seed: Some(Seed(0xBEEF_CAFE_u64)),
            ..BindOpts::default()
        },
    )
    .unwrap();
    (weave, rt)
}

/// Observe only the default threshold's gate, not its crossing pulses.
pub fn threshold_simple() -> (Weave, Runtime) {
    let mut b = Weave::builder("th").unwrap();
    let k_in = b
        .knot("in", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    let k_t = b
        .knot("t", KnotKind::threshold_default(SignalDomain::Level))
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_in, "out").unwrap();
    let to = b.input(&k_t, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_t, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

/// Each branch has its own SignalOut, so fan-out and outbox size grow together.
pub fn fanout_nots(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("fo").unwrap();
    let source = b
        .knot("c", KnotKind::constant(ONE, SignalDomain::Bool))
        .unwrap();
    for i in 0..n {
        let nid = format!("n{i}");
        let oid = format!("o{i}");
        let not = b.knot(&nid, KnotKind::not()).unwrap();
        let out = b
            .knot(
                &oid,
                KnotKind::signal_out(format!("y{i}"), SignalDomain::Bool),
            )
            .unwrap();
        let from = b.output(&source, "out").unwrap();
        let to = b.input(&not, "in").unwrap();
        b.connect(from, to).unwrap();
        let from = b.output(&not, "out").unwrap();
        let to = b.input(&out, "in").unwrap();
        b.connect(from, to).unwrap();
    }
    let weave = b.build().unwrap();
    let mut budget = deep_budget();
    budget.max_fan_out = 512;
    budget.soft_fan_out = 512;
    let rt = Runtime::bind(
        weave.clone(),
        BindOpts {
            budget,
            ..BindOpts::default()
        },
    )
    .unwrap();
    (weave, rt)
}

fn bind_scaled(weave: &Weave, extra: impl FnOnce(&mut Budget)) -> Runtime {
    let mut budget = deep_budget();
    extra(&mut budget);
    Runtime::bind(
        weave.clone(),
        BindOpts {
            budget,
            ..BindOpts::default()
        },
    )
    .unwrap()
}

/// Identity control for the range-changing Map chains.
pub fn chain_map(n: usize) -> (Weave, Runtime) {
    chain_map_ranges(n, SignalDomain::Level, ZERO, ONE, ZERO, ONE)
}

/// Each Map uses the same ranges but receives the previous knot's result.
pub fn chain_map_ranges(
    n: usize,
    domain: SignalDomain,
    in_min: Signal,
    in_max: Signal,
    out_min: Signal,
    out_max: Signal,
) -> (Weave, Runtime) {
    let mut b = Weave::builder("cmap").unwrap();
    let mut prev = b.knot("in", KnotKind::signal_in(domain)).unwrap();
    for i in 0..n {
        let id = format!("m{i}");
        let next = b
            .knot(
                &id,
                KnotKind::Map {
                    domain,
                    in_min,
                    in_max,
                    out_min,
                    out_max,
                },
            )
            .unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "in").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b.knot("out", KnotKind::signal_out("y", domain)).unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |_| {});
    (weave, rt)
}

pub fn chain_digitize(n: usize, steps: u16) -> (Weave, Runtime) {
    let mut b = Weave::builder("cdig").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    for i in 0..n {
        let id = format!("d{i}");
        let next = b
            .knot(
                &id,
                KnotKind::Digitize {
                    domain: SignalDomain::Level,
                    steps,
                    in_min: ZERO,
                    in_max: ONE,
                    out_min: ZERO,
                    out_max: ONE,
                },
            )
            .unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "in").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |_| {});
    (weave, rt)
}

/// All multipliers share the Level identity `ONE`. On `signal-i32`,
/// `from_count(1)` represents one Count, not a unit Level.
pub fn chain_calc_mul(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("cmul").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    let one = b
        .knot("one", KnotKind::constant(ONE, SignalDomain::Level))
        .unwrap();
    for i in 0..n {
        let id = format!("mul{i}");
        let next = b
            .knot(
                &id,
                KnotKind::Calc {
                    domain: SignalDomain::Level,
                    op: CalcOp::Mul,
                },
            )
            .unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "a").unwrap();
        b.connect(from, to).unwrap();
        let from = b.output(&one, "out").unwrap();
        let to = b.input(&next, "b").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |bud| {
        bud.max_fan_out = (n as u16).saturating_add(4).max(16);
        bud.soft_fan_out = bud.max_fan_out;
    });
    (weave, rt)
}

pub fn chain_sqrt(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("csqrt").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    for i in 0..n {
        let id = format!("s{i}");
        let next = b.knot(&id, KnotKind::sqrt(SignalDomain::Level)).unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "in").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |_| {});
    (weave, rt)
}

/// The serial delay path needs a budget of at least `n * ticks`.
pub fn chain_delays(n: usize, ticks: u16) -> (Weave, Runtime) {
    let mut b = Weave::builder("cdel").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    for i in 0..n {
        let id = format!("dl{i}");
        let next = b.knot(&id, KnotKind::Delay { ticks }).unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "in").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let path_sum = (n as u32).saturating_mul(ticks as u32).min(u16::MAX as u32) as u16;
    let rt = bind_scaled(&weave, |bud| {
        bud.max_delay_path_sum = path_sum.max(32);
    });
    (weave, rt)
}

/// `feed` drives both the flag's reset input and the countdown. A separate counter
/// reset lets the benchmark repeat the cycle without rebinding.
pub fn stateful_kit() -> (Weave, Runtime) {
    let mut b = Weave::builder("kit").unwrap();
    let k_start = b
        .knot("start", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_feed = b
        .knot("feed", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_reset = b
        .knot("reset", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_rise = b.knot("rise", KnotKind::rising_from_zero()).unwrap();
    let k_cnt = b.knot("cnt", KnotKind::counter()).unwrap();
    let k_flg = b
        .knot("flg", KnotKind::flag(FlagPriority::SetWins, false))
        .unwrap();
    let k_pulse = b
        .knot("pulse", KnotKind::timer(TimerMode::PulseHold, 2))
        .unwrap();
    // The cycle holds `feed` high for exactly two looms, enough to reach `active`.
    let k_fed = b
        .knot("fed", KnotKind::timer(TimerMode::FedCountdown, 2))
        .unwrap();
    let k_out_c = b
        .knot("out_c", KnotKind::signal_out("count", SignalDomain::Count))
        .unwrap();
    let k_out_f = b
        .knot("out_f", KnotKind::signal_out("flag", SignalDomain::Bool))
        .unwrap();
    let k_out_p = b
        .knot("out_p", KnotKind::signal_out("pulse", SignalDomain::Bool))
        .unwrap();
    let k_out_d = b
        .knot("out_d", KnotKind::signal_out("fed", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_start, "out").unwrap();
    let to = b.input(&k_rise, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_rise, "out").unwrap();
    let to = b.input(&k_cnt, "inc").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_reset, "out").unwrap();
    let to = b.input(&k_cnt, "reset").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_start, "out").unwrap();
    let to = b.input(&k_flg, "set").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_feed, "out").unwrap();
    let to = b.input(&k_flg, "reset").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_rise, "out").unwrap();
    let to = b.input(&k_pulse, "start").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_feed, "out").unwrap();
    let to = b.input(&k_fed, "feed").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_cnt, "count").unwrap();
    let to = b.input(&k_out_c, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_flg, "out").unwrap();
    let to = b.input(&k_out_f, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_pulse, "active").unwrap();
    let to = b.input(&k_out_p, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_fed, "active").unwrap();
    let to = b.input(&k_out_d, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

/// Retain the entire burst so the settle benchmark sees all `n` commands.
pub fn emit_storm(n: usize) -> (Weave, Runtime) {
    bind_emit_storm(n, (n as u16).saturating_add(1).max(8))
}

/// One rising edge triggers every command, regardless of the cap chosen at bind.
pub fn emit_storm_weave(n: usize) -> Weave {
    let mut b = Weave::builder("em").unwrap();
    let gate = b
        .knot("g", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    for i in 0..n {
        let id = format!("e{i}");
        let emit = b
            .knot(&id, KnotKind::emit_command(format!("cmd{i}")))
            .unwrap();
        let from = b.output(&gate, "out").unwrap();
        let to = b.input(&emit, "trigger").unwrap();
        b.connect(from, to).unwrap();
    }
    b.build().unwrap()
}

pub fn bind_emit_storm(n: usize, cap: u16) -> (Weave, Runtime) {
    let weave = emit_storm_weave(n);
    let mut budget = deep_budget();
    budget.max_fan_out = (n as u16).saturating_add(4).max(16);
    budget.soft_fan_out = budget.max_fan_out;
    let rt = Runtime::bind(
        weave.clone(),
        BindOpts {
            budget,
            max_emits_per_tick: cap,
            ..BindOpts::default()
        },
    )
    .unwrap();
    (weave, rt)
}

/// Alternating ranges keep each Map at its midpoint: 5 → 480 → 5.
pub fn map_general_cycle(pairs: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("map-general-cycle").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Count))
        .unwrap();
    for i in 0..pairs {
        for (suffix, in_min, in_max, out_min, out_max) in
            [("f", 0, 10, -37, 997), ("r", -37, 997, 0, 10)]
        {
            let next = b
                .knot(
                    format!("m{i}{suffix}"),
                    KnotKind::Map {
                        domain: SignalDomain::Count,
                        in_min: from_count(in_min),
                        in_max: from_count(in_max),
                        out_min: from_count(out_min),
                        out_max: from_count(out_max),
                    },
                )
                .unwrap();
            let from = b.output(&prev, "out").unwrap();
            let to = b.input(&next, "in").unwrap();
            b.connect(from, to).unwrap();
            prev = next;
        }
    }
    let out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Count))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |_| {});
    (weave, rt)
}

/// Each pair maps 7 → 21 → 7, avoiding both unit operands and repeated growth.
pub fn mul_div_cycle(pairs: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("mul-div-cycle").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Count))
        .unwrap();
    let three = b
        .knot(
            "three",
            KnotKind::constant(from_count(3), SignalDomain::Count),
        )
        .unwrap();
    for i in 0..pairs {
        for (suffix, op) in [("mul", CalcOp::Mul), ("div", CalcOp::Div)] {
            let next = b
                .knot(
                    format!("{suffix}{i}"),
                    KnotKind::Calc {
                        domain: SignalDomain::Count,
                        op,
                    },
                )
                .unwrap();
            let from = b.output(&prev, "out").unwrap();
            let to = b.input(&next, "a").unwrap();
            b.connect(from, to).unwrap();
            let from = b.output(&three, "out").unwrap();
            let to = b.input(&next, "b").unwrap();
            b.connect(from, to).unwrap();
            prev = next;
        }
    }
    let out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Count))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |budget| {
        budget.max_fan_out = (pairs.saturating_mul(2) as u16).saturating_add(1);
        budget.soft_fan_out = budget.max_fan_out;
    });
    (weave, rt)
}

fn bind_parallel(weave: &Weave, fan_out: usize) -> Runtime {
    bind_scaled(weave, |budget| {
        budget.max_fan_out = (fan_out as u16).saturating_add(1);
        budget.soft_fan_out = budget.max_fan_out;
    })
}

/// Fan out the midpoint so each Digitize sees 35, not the preceding result of 40.
pub fn parallel_digitize(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("parallel-digitize").unwrap();
    let input = b
        .knot("in", KnotKind::signal_in(SignalDomain::Count))
        .unwrap();
    let mut last = None;
    for i in 0..n {
        let knot = b
            .knot(
                format!("d{i}"),
                KnotKind::Digitize {
                    domain: SignalDomain::Count,
                    steps: 8,
                    in_min: from_count(0),
                    in_max: from_count(70),
                    out_min: from_count(0),
                    out_max: from_count(70),
                },
            )
            .unwrap();
        let from = b.output(&input, "out").unwrap();
        let to = b.input(&knot, "in").unwrap();
        b.connect(from, to).unwrap();
        last = Some(knot);
    }
    let out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Count))
        .unwrap();
    let from = b.output(&last.unwrap(), "out").unwrap();
    let to = b.input(&out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_parallel(&weave, n);
    (weave, rt)
}

/// Fan out the same non-square Count rather than taking successive roots.
pub fn parallel_sqrt(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("parallel-sqrt").unwrap();
    let input = b
        .knot("in", KnotKind::signal_in(SignalDomain::Count))
        .unwrap();
    let mut last = None;
    for i in 0..n {
        let knot = b
            .knot(format!("s{i}"), KnotKind::sqrt(SignalDomain::Count))
            .unwrap();
        let from = b.output(&input, "out").unwrap();
        let to = b.input(&knot, "in").unwrap();
        b.connect(from, to).unwrap();
        last = Some(knot);
    }
    let out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Count))
        .unwrap();
    let from = b.output(&last.unwrap(), "out").unwrap();
    let to = b.input(&out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_parallel(&weave, n);
    (weave, rt)
}

/// One Bool sense fans into independent Delay rings, isolating ring length from depth.
pub fn parallel_delays(n: usize, ticks: u16) -> (Weave, Runtime) {
    let mut b = Weave::builder("parallel-delays").unwrap();
    let input = b
        .knot("in", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let mut last = None;
    for i in 0..n {
        let knot = b.knot(format!("d{i}"), KnotKind::Delay { ticks }).unwrap();
        let from = b.output(&input, "out").unwrap();
        let to = b.input(&knot, "in").unwrap();
        b.connect(from, to).unwrap();
        last = Some(knot);
    }
    let out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&last.unwrap(), "out").unwrap();
    let to = b.input(&out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_parallel(&weave, n);
    (weave, rt)
}

/// Disconnected host senses used to isolate checked write throughput.
pub fn sense_bank(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("sense-bank").unwrap();
    for i in 0..n {
        let domain = match i % 3 {
            0 => SignalDomain::Bool,
            1 => SignalDomain::Level,
            _ => SignalDomain::Count,
        };
        b.knot(format!("s{i}"), KnotKind::signal_in(domain))
            .unwrap();
    }
    let weave = b.build().unwrap();
    let rt = bind_deep(&weave);
    (weave, rt)
}

/// Trade disconnected counters for host inputs while keeping the knot count fixed.
pub fn sense_density(total: usize, senses: usize) -> (Weave, Runtime) {
    assert!(senses <= total);
    let mut b = Weave::builder("sense-density").unwrap();
    for i in 0..senses {
        b.knot(format!("s{i}"), KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
    }
    for i in senses..total {
        b.knot(format!("c{i}"), KnotKind::counter()).unwrap();
    }
    let weave = b.build().unwrap();
    let rt = bind_deep(&weave);
    (weave, rt)
}

/// Independent Not chains let the host vary how many inputs change on a fixed graph.
pub fn activity_lanes(lanes: usize, depth: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("activity-lanes").unwrap();
    for lane in 0..lanes {
        let input = b
            .knot(format!("s{lane}"), KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let mut prev = input;
        for level in 0..depth {
            let next = b.knot(format!("n{lane}_{level}"), KnotKind::not()).unwrap();
            let from = b.output(&prev, "out").unwrap();
            let to = b.input(&next, "in").unwrap();
            b.connect(from, to).unwrap();
            prev = next;
        }
        let out = b
            .knot(
                format!("o{lane}"),
                KnotKind::signal_out(format!("y{lane}"), SignalDomain::Bool),
            )
            .unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&out, "in").unwrap();
        b.connect(from, to).unwrap();
    }
    let weave = b.build().unwrap();
    let rt = bind_deep(&weave);
    (weave, rt)
}

/// Match the shared Level operand and fan-out of `chain_calc_mul`.
pub fn chain_calc_div(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("cdiv").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Level))
        .unwrap();
    let one = b
        .knot("one", KnotKind::constant(ONE, SignalDomain::Level))
        .unwrap();
    for i in 0..n {
        let id = format!("div{i}");
        let next = b
            .knot(
                &id,
                KnotKind::Calc {
                    domain: SignalDomain::Level,
                    op: CalcOp::Div,
                },
            )
            .unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "a").unwrap();
        b.connect(from, to).unwrap();
        let from = b.output(&one, "out").unwrap();
        let to = b.input(&next, "b").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |bud| {
        bud.max_fan_out = (n as u16).saturating_add(4).max(16);
        bud.soft_fan_out = bud.max_fan_out;
    });
    (weave, rt)
}

/// Rising, falling and change detectors observe the same input history.
pub fn edges_pack() -> (Weave, Runtime) {
    let mut b = Weave::builder("edg").unwrap();
    let k_in = b
        .knot("in", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_r = b.knot("r", KnotKind::rising_from_zero()).unwrap();
    let k_f = b.knot("f", KnotKind::falling_to_zero()).unwrap();
    let k_c = b.knot("c", KnotKind::change()).unwrap();
    let k_or = b
        .knot("or", KnotKind::signal_out("rise", SignalDomain::Bool))
        .unwrap();
    let k_of = b
        .knot("of", KnotKind::signal_out("fall", SignalDomain::Bool))
        .unwrap();
    let k_oc = b
        .knot("oc", KnotKind::signal_out("chg", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_in, "out").unwrap();
    let to = b.input(&k_r, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_in, "out").unwrap();
    let to = b.input(&k_f, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_in, "out").unwrap();
    let to = b.input(&k_c, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_r, "out").unwrap();
    let to = b.input(&k_or, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_f, "out").unwrap();
    let to = b.input(&k_of, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_c, "out").unwrap();
    let to = b.input(&k_oc, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

/// Or and Xor share `a` and `b`; `sel` chooses between two constant values.
pub fn logic_pack() -> (Weave, Runtime) {
    let mut b = Weave::builder("log").unwrap();
    let k_a = b
        .knot("a", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_b = b
        .knot("b", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_sel = b
        .knot("sel", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_or = b.knot("or", KnotKind::or2()).unwrap();
    let k_xor = b.knot("xor", KnotKind::xor()).unwrap();
    let k_selk = b.knot("selk", KnotKind::select()).unwrap();
    let k_ca = b
        .knot("ca", KnotKind::constant(ZERO, SignalDomain::Bool))
        .unwrap();
    let k_cb = b
        .knot("cb", KnotKind::constant(ONE, SignalDomain::Bool))
        .unwrap();
    let k_oo = b
        .knot("oo", KnotKind::signal_out("or", SignalDomain::Bool))
        .unwrap();
    let k_ox = b
        .knot("ox", KnotKind::signal_out("xor", SignalDomain::Bool))
        .unwrap();
    let k_os = b
        .knot("os", KnotKind::signal_out("sel", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_a, "out").unwrap();
    let to = b.input(&k_or, "in_0").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_b, "out").unwrap();
    let to = b.input(&k_or, "in_1").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_a, "out").unwrap();
    let to = b.input(&k_xor, "a").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_b, "out").unwrap();
    let to = b.input(&k_xor, "b").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_sel, "out").unwrap();
    let to = b.input(&k_selk, "sel").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_ca, "out").unwrap();
    let to = b.input(&k_selk, "a").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_cb, "out").unwrap();
    let to = b.input(&k_selk, "b").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_or, "out").unwrap();
    let to = b.input(&k_oo, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_xor, "out").unwrap();
    let to = b.input(&k_ox, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_selk, "out").unwrap();
    let to = b.input(&k_os, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

/// `n` counts Neg/Clamp pairs, not individual knots.
pub fn chain_clamp_neg(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("ccl").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Count))
        .unwrap();
    for i in 0..n {
        let neg = format!("n{i}");
        let cl = format!("c{i}");
        let neg_knot = b
            .knot(
                &neg,
                KnotKind::Neg {
                    domain: SignalDomain::Count,
                },
            )
            .unwrap();
        let clamp = b
            .knot(
                &cl,
                KnotKind::clamp(from_count(-2), from_count(2), SignalDomain::Count),
            )
            .unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&neg_knot, "in").unwrap();
        b.connect(from, to).unwrap();
        let from = b.output(&neg_knot, "out").unwrap();
        let to = b.input(&clamp, "in").unwrap();
        b.connect(from, to).unwrap();
        prev = clamp;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Count))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |_| {});
    (weave, rt)
}

/// Only the first knot tests `Count >= 0`. Later comparisons test `Bool == ONE`.
pub fn chain_compare(n: usize) -> (Weave, Runtime) {
    let mut b = Weave::builder("ccmp").unwrap();
    let mut prev = b
        .knot("in", KnotKind::signal_in(SignalDomain::Count))
        .unwrap();
    for i in 0..n {
        let id = format!("cmp{i}");
        let (op, rhs_const, domain) = if i == 0 {
            (CompareOp::Gte, Some(from_count(0)), SignalDomain::Count)
        } else {
            (CompareOp::Eq, Some(ONE), SignalDomain::Bool)
        };
        let next = b
            .knot(&id, KnotKind::compare(op, rhs_const, domain))
            .unwrap();
        let from = b.output(&prev, "out").unwrap();
        let to = b.input(&next, "lhs").unwrap();
        b.connect(from, to).unwrap();
        prev = next;
    }
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&prev, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = bind_scaled(&weave, |_| {});
    (weave, rt)
}

/// Return a fresh runtime with the OnStart pulse still pending.
pub fn onstart_out() -> (Weave, Runtime) {
    let mut b = Weave::builder("ons").unwrap();
    let k_s = b.knot("s", KnotKind::OnStart).unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_s, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    (weave, rt)
}

/// Shared input for comparing clone, bind and instantiate on the same graph.
pub fn small_authored_weave() -> Weave {
    let mut b = Weave::builder("bind_me").unwrap();
    let k_in = b
        .knot("in", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_n = b.knot("n", KnotKind::not()).unwrap();
    let k_convert = b
        .knot(
            "convert",
            KnotKind::convert(SignalDomain::Bool, SignalDomain::Count),
        )
        .unwrap();
    let k_map = b
        .knot(
            "map",
            KnotKind::Map {
                domain: SignalDomain::Count,
                in_min: from_count(0),
                in_max: from_count(1),
                out_min: from_count(0),
                out_max: from_count(10),
            },
        )
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Count))
        .unwrap();
    let from = b.output(&k_in, "out").unwrap();
    let to = b.input(&k_n, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_n, "out").unwrap();
    let to = b.input(&k_convert, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_convert, "out").unwrap();
    let to = b.input(&k_map, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_map, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    b.build().unwrap()
}

/// The host applies two signal paths and an edge-triggered command.
pub fn shrine_chamber_weave() -> Weave {
    wyrd::weave! {
        id: "shrine-chamber";
        knots {
            crate_on_sun_pad = KnotKind::signal_in(SignalDomain::Bool);
            player_on_moon_pad = KnotKind::signal_in(SignalDomain::Bool);
            relic_placed = KnotKind::signal_in(SignalDomain::Bool);
            pads_ready = KnotKind::and2(); shrine_ready = KnotKind::and2(); unlock_edge = KnotKind::rising_from_zero();
            gate_latch = KnotKind::flag(FlagPriority::ResetWins, false); gate_open = KnotKind::signal_out("shrine.gate.open", SignalDomain::Bool);
            bridge_lever = KnotKind::signal_in(SignalDomain::Level); bridge_target = KnotKind::map(ZERO, ONE, ZERO, from_level(8.0), SignalDomain::Level); bridge_out = KnotKind::signal_out("shrine.bridge.target", SignalDomain::Level);
            player_at_exit = KnotKind::signal_in(SignalDomain::Bool); exit_ready = KnotKind::and2(); exit_edge = KnotKind::rising_from_zero(); transition = KnotKind::emit_command("world.request_transition");
        }
        threads {
            crate_on_sun_pad.out -> pads_ready.in_0; player_on_moon_pad.out -> pads_ready.in_1; pads_ready.out -> shrine_ready.in_0; relic_placed.out -> shrine_ready.in_1; shrine_ready.out -> unlock_edge.in; unlock_edge.out -> gate_latch.set; gate_latch.out -> gate_open.in;
            bridge_lever.out -> bridge_target.in; bridge_target.out -> bridge_out.in;
            gate_latch.out -> exit_ready.in_0; player_at_exit.out -> exit_ready.in_1; exit_ready.out -> exit_edge.in; exit_edge.out -> transition.trigger;
        }
    }
    .unwrap()
}

/// One rising edge starts a two-tick pulse.
pub fn monostable_pattern() -> Pattern {
    Pattern::try_from(PatternDef {
        id: "pat.mono".into(),
        inner: WeaveDef {
            id: "pat.mono.inner".into(),
            numeric: wyrd::NumericPath::compiled(),
            knots: vec![
                KnotDef {
                    id: "edge".into(),
                    kind: KnotKind::rising_from_zero(),
                },
                KnotDef {
                    id: "t".into(),
                    kind: KnotKind::timer(TimerMode::PulseHold, 2),
                },
            ],
            threads: vec![ThreadDef {
                from: PortRefDef::new("edge", "out"),
                to: PortRefDef::new("t", "start"),
            }],
        },
        inputs: vec![PatternExportDef::new("start", "edge", "in")],
        outputs: vec![PatternExportDef::new("active", "t", "active")],
    })
    .unwrap()
}

/// Count the whole built weave, including the parent trigger and sink.
pub fn expand_monostable_once() -> usize {
    let p = monostable_pattern();
    let mut b = Weave::builder("expand-bench").unwrap();
    let trigger = b
        .knot("trigger", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let sink = b
        .knot("sink", KnotKind::signal_out("sink", SignalDomain::Bool))
        .unwrap();
    let instance = b.include("hold1", &p).unwrap();
    let from = b.output(&trigger, "out").unwrap();
    let to = instance.input("start").unwrap();
    b.connect(from, to).unwrap();
    let from = instance.output("active").unwrap();
    let to = b.input(&sink, "in").unwrap();
    b.connect(from, to).unwrap();
    b.build().unwrap().knots().len()
}

pub fn weave_with_monostable_include() -> Weave {
    let pat = monostable_pattern();
    let mut b = Weave::builder("lvl").unwrap();
    let k_btn = b
        .knot("btn", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let exp = b.include("hold1", &pat).unwrap();
    let start = exp.input("start").unwrap();
    let active = exp.output("active").unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("lamp", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_btn, "out").unwrap();
    b.connect(from, start).unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(active, to).unwrap();
    b.build().unwrap()
}
