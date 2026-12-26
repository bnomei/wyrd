//! Seeded random draws, gate history and stream order across scheduled knots.

mod common;

use common::signal_out_value;
use wyrd::SignalDomain;
use wyrd::{BindOpts, CompileOpts, CompiledWeave, Runtime};
use wyrd::{CalcOp, HostTime, KnotKind, Seed, ONE, ZERO};
use wyrd::{ValidationError, Weave};

fn random_weave(require_gate: bool) -> Weave {
    let mut b = Weave::builder("r").unwrap();
    let k_g = b
        .knot("g", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let k_rnd = b
        .knot("rnd", KnotKind::random(require_gate, SignalDomain::Level))
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&k_g, "out").unwrap();
    let to = b.input(&k_rnd, "gate").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_rnd, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    b.build().unwrap()
}

#[test]
fn same_seed_same_stream() {
    let weave = random_weave(false);
    let opts = BindOpts {
        seed: Some(Seed(42)),
        ..BindOpts::default()
    };
    let mut a = Runtime::bind(weave.clone(), opts.clone()).unwrap();
    let mut b = Runtime::bind(weave.clone(), opts).unwrap();
    let mut vals_a = Vec::new();
    let mut vals_b = Vec::new();
    for t in 0..5u64 {
        a.begin_frame(HostTime { tick: t });
        a.loom();
        vals_a.push(signal_out_value(&a, "y"));
        b.begin_frame(HostTime { tick: t });
        b.loom();
        vals_b.push(signal_out_value(&b, "y"));
    }
    assert_eq!(vals_a, vals_b);
}

#[test]
fn shared_plan_instances_have_independent_rng_and_reseed() {
    let plan = CompiledWeave::compile(random_weave(false), CompileOpts::default()).unwrap();
    let mut a = plan.instantiate(Some(Seed(42))).unwrap();
    let mut b = plan.instantiate(Some(Seed(42))).unwrap();
    let mut control = Runtime::bind(
        random_weave(false),
        BindOpts {
            seed: Some(Seed(42)),
            ..BindOpts::default()
        },
    )
    .unwrap();
    let mut expected = Vec::new();
    for tick in 0..32 {
        a.begin_frame(HostTime { tick });
        a.loom();
        expected.push(signal_out_value(&a, "y"));
    }
    // Advancing and reseeding a must not advance or reseed b's stream.
    a.reseed(Seed(123));
    for (tick, expected) in expected.into_iter().enumerate() {
        b.begin_frame(HostTime { tick: tick as u64 });
        control.begin_frame(HostTime { tick: tick as u64 });
        b.loom();
        control.loom();
        assert_eq!(signal_out_value(&b, "y"), expected);
        assert_eq!(signal_out_value(&b, "y"), signal_out_value(&control, "y"));
    }
    let checkpoint = b.snapshot();
    a.restore(&checkpoint).unwrap();
    assert!(a.outbox().signals().is_empty());
    for tick in 32..48 {
        a.begin_frame(HostTime { tick });
        b.begin_frame(HostTime { tick });
        a.loom();
        b.loom();
        assert_eq!(signal_out_value(&a, "y"), signal_out_value(&b, "y"));
    }
}

#[test]
fn gate_rising_samples_once() {
    let weave = random_weave(true);
    let mut rt = Runtime::bind(
        weave.clone(),
        BindOpts {
            seed: Some(Seed(7)),
            ..BindOpts::default()
        },
    )
    .unwrap();
    let g = rt.sense_id("g").unwrap();

    rt.begin_frame(HostTime { tick: 0 });
    rt.port_writer().set_sense(g, ZERO).unwrap();
    rt.loom();
    let held0 = signal_out_value(&rt, "y"); // first sample false → hold 0
    assert_eq!(held0, ZERO);

    rt.begin_frame(HostTime { tick: 1 });
    rt.port_writer().set_sense(g, ONE).unwrap();
    rt.loom();
    let v1 = signal_out_value(&rt, "y");
    #[cfg(feature = "signal-f32")]
    {
        assert!((0.0..=1.0).contains(&v1));
    }
    #[cfg(feature = "signal-i32")]
    {
        assert!((ZERO..=ONE).contains(&v1));
    }

    rt.begin_frame(HostTime { tick: 2 });
    rt.port_writer().set_sense(g, ONE).unwrap(); // held — no new sample
    rt.loom();
    assert_eq!(signal_out_value(&rt, "y"), v1);

    rt.begin_frame(HostTime { tick: 3 });
    rt.port_writer().set_sense(g, ZERO).unwrap();
    rt.loom();
    assert_eq!(signal_out_value(&rt, "y"), v1); // still hold last

    rt.begin_frame(HostTime { tick: 4 });
    rt.port_writer().set_sense(g, ONE).unwrap();
    rt.loom();
    let v2 = signal_out_value(&rt, "y");
    assert_ne!(v1, v2);
}

#[test]
fn random_with_min_max_ports() {
    let mut b = Weave::builder("r").unwrap();
    let k_lo = b
        .knot("lo", KnotKind::constant(ZERO, SignalDomain::Level))
        .unwrap();
    let k_hi = b
        .knot("hi", KnotKind::constant(ONE, SignalDomain::Level))
        .unwrap();
    let k_rnd = b
        .knot("rnd", KnotKind::random(false, SignalDomain::Level))
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&k_lo, "out").unwrap();
    let to = b.input(&k_rnd, "min").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_hi, "out").unwrap();
    let to = b.input(&k_rnd, "max").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_rnd, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let mut rt = Runtime::bind(
        weave.clone(),
        BindOpts {
            seed: Some(Seed(99)),
            ..BindOpts::default()
        },
    )
    .unwrap();
    rt.begin_frame(HostTime { tick: 0 });
    rt.loom();
    let v = signal_out_value(&rt, "y");
    #[cfg(feature = "signal-f32")]
    {
        assert!((0.0..=1.0).contains(&v));
    }
    #[cfg(feature = "signal-i32")]
    {
        assert!((ZERO..=ONE).contains(&v));
    }
}

#[test]
fn random_min_eq_max_is_constant() {
    let mut b = Weave::builder("r").unwrap();
    let k_lo = b
        .knot("lo", KnotKind::constant(ONE, SignalDomain::Level))
        .unwrap();
    let k_hi = b
        .knot("hi", KnotKind::constant(ONE, SignalDomain::Level))
        .unwrap();
    let k_rnd = b
        .knot("rnd", KnotKind::random(false, SignalDomain::Level))
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&k_lo, "out").unwrap();
    let to = b.input(&k_rnd, "min").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_hi, "out").unwrap();
    let to = b.input(&k_rnd, "max").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_rnd, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let mut rt = Runtime::bind(
        weave.clone(),
        BindOpts {
            seed: Some(Seed(7)),
            ..BindOpts::default()
        },
    )
    .unwrap();
    rt.begin_frame(HostTime { tick: 0 });
    rt.loom();
    assert_eq!(signal_out_value(&rt, "y"), ONE);
}

#[test]
fn reseed_matches_fresh_bind() {
    let weave = random_weave(false);
    let opts = BindOpts {
        seed: Some(Seed(1)),
        ..BindOpts::default()
    };
    let mut rt = Runtime::bind(weave.clone(), opts.clone()).unwrap();
    rt.begin_frame(HostTime { tick: 0 });
    rt.loom();
    let first = signal_out_value(&rt, "y");
    rt.begin_frame(HostTime { tick: 1 });
    rt.loom();
    let second = signal_out_value(&rt, "y");
    assert_ne!(first, second);

    // Room retry: reseed to the same BindOpts seed restores the bind stream.
    rt.reseed(Seed(1));
    rt.begin_frame(HostTime { tick: 2 });
    rt.loom();
    let after = signal_out_value(&rt, "y");
    assert_eq!(after, first);

    let mut fresh = Runtime::bind(weave.clone(), opts).unwrap();
    fresh.begin_frame(HostTime { tick: 0 });
    fresh.loom();
    assert_eq!(signal_out_value(&fresh, "y"), after);
}

#[test]
fn require_gate_without_wire_rejected() {
    let mut b = Weave::builder("r").unwrap();
    let k_rnd = b
        .knot("rnd", KnotKind::random(true, SignalDomain::Level))
        .unwrap();
    let k_out = b
        .knot("out", KnotKind::signal_out("y", SignalDomain::Level))
        .unwrap();
    let from = b.output(&k_rnd, "out").unwrap();
    let to = b.input(&k_out, "in").unwrap();
    b.connect(from, to).unwrap();
    assert!(matches!(
        b.build(),
        Err(ValidationError::UnconnectedRequired { .. })
    ));
}

/// Both knots draw from one stream, so the first in topological order must draw
/// first even when its bounds take longer to settle.
#[test]
fn draws_follow_topological_order_whatever_feeds_them() {
    let runtime = |derived: bool| {
        let weave = Weave::compose("order", |c| {
            let zero = c.level_constant("zero", 0.0)?;
            // Two operations on zero, in a different order for each bound.
            let (mut first, mut second) = (zero.clone(), zero.clone());
            if derived {
                first = c.calc("first-add", CalcOp::Add, &zero, &zero)?;
                second = c.neg("second-neg", &zero)?;
                first = c.neg("first-neg", &first)?;
                second = c.calc("second-add", CalcOp::Add, &second, &zero)?;
            }
            first = c.random("first", false, Some(&first), None, None)?;
            second = c.random("second", false, Some(&second), None, None)?;
            c.signal_out("first-out", "first", &first)?;
            c.signal_out("second-out", "second", &second)?;
            Ok(())
        });
        let opts = BindOpts {
            seed: Some(Seed(5)),
            ..BindOpts::default()
        };
        Runtime::bind(weave.unwrap(), opts).unwrap()
    };
    let (mut direct, mut derived) = (runtime(false), runtime(true));
    for tick in 0..8 {
        for rt in [&mut direct, &mut derived] {
            rt.begin_frame(HostTime { tick });
            rt.loom();
        }
        let first = signal_out_value(&direct, "first");
        assert_ne!(first, signal_out_value(&direct, "second"));
        assert_eq!(signal_out_value(&derived, "first"), first);
        assert_eq!(
            signal_out_value(&derived, "second"),
            signal_out_value(&direct, "second")
        );
    }
}
