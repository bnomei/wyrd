//! Runtime snapshot continuation and compatibility contracts.

mod common;

use common::signal_out_value;
use wyrd::{
    BindOpts, CalcOp, CompileOpts, CompiledWeave, FlagPriority, HostTime, KnotKind, PortSlot,
    RestoreError, Runtime, RuntimePreset, RuntimePresetEntry, Signal, SignalDomain, Weave, ONE,
    ZERO,
};

fn weave(id: &str) -> Weave {
    weave_named(id, "value", "pulse")
}

fn weave_named(id: &str, output_path: &str, command_name: &str) -> Weave {
    let mut builder = Weave::builder(id).unwrap();
    let input = builder
        .knot("input", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let delay = builder.knot("delay", KnotKind::Delay { ticks: 2 }).unwrap();
    let counter = builder.knot("counter", KnotKind::counter()).unwrap();
    let output = builder
        .knot(
            "output",
            KnotKind::signal_out(output_path, SignalDomain::Count),
        )
        .unwrap();
    let emit = builder
        .knot("emit", KnotKind::emit_command(command_name))
        .unwrap();

    let from = builder.output(&input, "out").unwrap();
    let to = builder.input(&delay, "in").unwrap();
    builder.connect(from, to).unwrap();
    let from = builder.output(&delay, "out").unwrap();
    let to = builder.input(&counter, "inc").unwrap();
    builder.connect(from, to).unwrap();
    let from = builder.output(&counter, "count").unwrap();
    let to = builder.input(&output, "in").unwrap();
    builder.connect(from, to).unwrap();
    let from = builder.output(&delay, "out").unwrap();
    let to = builder.input(&emit, "trigger").unwrap();
    builder.connect(from, to).unwrap();
    builder.build().unwrap()
}

fn thread_order_weave(reverse: bool) -> Weave {
    let mut builder = Weave::builder("thread-order").unwrap();
    let a = builder
        .knot("a", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let b = builder
        .knot("b", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let out_a = builder
        .knot("out-a", KnotKind::signal_out("a", SignalDomain::Bool))
        .unwrap();
    let out_b = builder
        .knot("out-b", KnotKind::signal_out("b", SignalDomain::Bool))
        .unwrap();
    let mut pairs = [(a, out_a), (b, out_b)];
    if reverse {
        pairs.reverse();
    }
    for (from_knot, to_knot) in pairs {
        let from = builder.output(&from_knot, "out").unwrap();
        let to = builder.input(&to_knot, "in").unwrap();
        builder.connect(from, to).unwrap();
    }
    builder.build().unwrap()
}

fn small_weave() -> Weave {
    let mut builder = Weave::builder("small-snapshot").unwrap();
    let input = builder
        .knot("input", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let output = builder
        .knot("output", KnotKind::signal_out("value", SignalDomain::Bool))
        .unwrap();
    let from = builder.output(&input, "out").unwrap();
    let to = builder.input(&output, "in").unwrap();
    builder.connect(from, to).unwrap();
    builder.build().unwrap()
}

fn tick(runtime: &mut Runtime, tick: u64, input: Signal) {
    runtime.begin_frame(HostTime { tick });
    let sense = runtime.sense_id("input").unwrap();
    runtime.port_writer().set_sense(sense, input).unwrap();
    runtime.loom();
}

fn outbox_values(runtime: &Runtime) -> (Vec<Signal>, Vec<Signal>, usize) {
    let outbox = runtime.outbox();
    (
        outbox.signals().iter().map(|sample| sample.value).collect(),
        outbox.emits().iter().map(|emit| emit.payload).collect(),
        outbox.dropped_emits(),
    )
}

#[test]
fn fingerprint_golden_value() {
    let runtime = Runtime::bind(
        weave("fingerprint-golden"),
        BindOpts {
            seed: Some(wyrd::Seed(0x1234_5678_9abc_def0)),
            max_emits_per_tick: 3,
            ..BindOpts::default()
        },
    )
    .unwrap();
    #[cfg(feature = "signal-f32")]
    assert_eq!(runtime.runtime_fingerprint(), 0xddad_f76c_11e4_dd56);
    #[cfg(feature = "signal-i32")]
    assert_eq!(runtime.runtime_fingerprint(), 0xbf4d_e68c_0afa_1017);
    let plan = CompiledWeave::compile(
        weave("fingerprint-golden"),
        CompileOpts {
            max_emits_per_tick: 3,
            ..CompileOpts::default()
        },
    )
    .unwrap();
    assert_eq!(
        plan.instantiate(None).unwrap().runtime_fingerprint(),
        runtime.runtime_fingerprint()
    );
}

#[test]
fn compiled_instances_keep_state_phase_and_outboxes_independent() {
    let graph = weave("independent");
    let plan = CompiledWeave::compile(graph.clone(), CompileOpts::default()).unwrap();
    let mut a = plan.instantiate(None).unwrap();
    let mut b = plan.instantiate(None).unwrap();
    let mut control = Runtime::bind(graph, BindOpts::default()).unwrap();
    assert_eq!(a.tick(), 0);
    assert_eq!(plan.fingerprint(), control.compiled().fingerprint());
    for (t, input) in [ONE, ZERO, ONE, ZERO, ONE].into_iter().enumerate() {
        tick(&mut a, t as u64, input);
    }
    assert!(b.outbox().signals().is_empty());
    assert!(matches!(
        plan.checked_state(&b.snapshot()),
        Err(RestoreError::InvalidPhase { .. })
    ));
    assert!(matches!(
        b.restore(&b.snapshot()),
        Err(RestoreError::InvalidPhase { .. })
    ));
    for t in 0..8 {
        tick(&mut b, t, ZERO);
        tick(&mut control, t, ZERO);
        assert_eq!(outbox_values(&b), outbox_values(&control));
        assert_eq!(b.snapshot(), control.snapshot());
    }
    b.restore(&a.snapshot()).unwrap();
    assert_eq!(b.tick(), 4);
    assert_eq!(b.snapshot().tick(), 4);
    assert_eq!(outbox_values(&b), (vec![], vec![], 0));
    for t in 5..12 {
        tick(&mut a, t, ZERO);
        tick(&mut b, t, ZERO);
        assert_eq!(outbox_values(&a), outbox_values(&b));
    }
}

#[test]
fn checkpoint_identity_includes_unreported_state_and_raw_signal_bits() {
    fn exact<T: Eq>() {}
    exact::<wyrd::RuntimeState>();
    #[cfg(feature = "signal-i32")]
    {
        exact::<wyrd::RuntimeStateReport>();
        exact::<wyrd::RuntimeStateEntry>();
        exact::<wyrd::SignalOutSample>();
        exact::<wyrd::Emit>();
        exact::<wyrd::HostCommand>();
    }
    let mut rt = Runtime::bind(small_weave(), BindOpts::default()).unwrap();
    tick(&mut rt, 19, ZERO);
    let save = rt.snapshot();
    let report = rt.inspect_state();
    rt.reseed(wyrd::Seed(12));
    assert_eq!(rt.inspect_state(), report);
    assert_ne!(rt.snapshot(), save);
    rt.restore(&save).unwrap();
    assert_eq!(rt.snapshot(), save);
    #[cfg(feature = "signal-f32")]
    {
        let output = rt.required_knot("output").unwrap();
        rt.set_port_checked(output, PortSlot::new(0), -0.0).unwrap();
        assert_ne!(rt.snapshot(), save);
        rt.set_port_checked(output, PortSlot::new(0), f32::NAN)
            .unwrap();
        let invalid = rt.snapshot();
        assert_eq!(invalid, invalid.clone());
        assert!(rt.compiled().checked_state(&invalid).is_err());
    }
}

#[cfg(feature = "serde-json")]
#[test]
fn compiled_checkpoint_equivalence_and_rejection_atomicity() {
    use wyrd::{runtime_state_from_json, runtime_state_to_json};
    let graph = weave("checkpoint-equivalence");
    let plan = CompiledWeave::compile(graph.clone(), CompileOpts::default()).unwrap();
    let mut bound = Runtime::bind(graph, BindOpts::default()).unwrap();
    let mut instance = plan.instantiate(None).unwrap();
    for (t, input) in [ONE, ZERO, ZERO].into_iter().enumerate() {
        tick(&mut bound, t as u64, input);
        tick(&mut instance, t as u64, input);
        assert_eq!(
            runtime_state_to_json(&bound.snapshot()).unwrap(),
            runtime_state_to_json(&instance.snapshot()).unwrap()
        );
    }
    assert!(!instance.outbox().emits().is_empty());
    let before = runtime_state_to_json(&instance.snapshot()).unwrap();
    // FNV-1a of the exact v2 JSON captured from upstream 0ba00d9453998599,
    // before compiled-plan sharing. This guards wire shape as well as values.
    let digest = before.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    #[cfg(feature = "signal-f32")]
    assert_eq!(digest, 0xbd5d_21e0_71c4_16b6);
    #[cfg(feature = "signal-i32")]
    assert_eq!(digest, 0xc238_5405_3c13_c91a);
    let outbox_before = outbox_values(&instance);
    let wire: serde_json::Value = serde_json::from_str(&before).unwrap();
    for (field, value) in [
        ("fingerprint", serde_json::json!(0)),
        ("phase", serde_json::json!(1)),
        ("rng", serde_json::json!(0)),
        ("port_vals", serde_json::json!([])),
        ("delay_head", serde_json::json!([0, 2, 0, 0, 0])),
    ] {
        let mut bad = wire.clone();
        bad[field] = value;
        let state = runtime_state_from_json(&bad.to_string()).unwrap();
        assert_ne!(state, instance.snapshot());
        let error = instance.restore(&state).unwrap_err();
        assert_eq!(plan.checked_state(&state).err(), Some(error), "{field}");
        assert_eq!(
            runtime_state_to_json(&instance.snapshot()).unwrap(),
            before,
            "{field}"
        );
        assert_eq!(outbox_values(&instance), outbox_before, "{field}");
    }
    for field in [
        "sense_values",
        "prev_in",
        "prev_dec",
        "counter",
        "flag",
        "timer_left",
        "on_start_done",
        "delay_buf",
        "delay_head",
    ] {
        let mut bad = wire.clone();
        let entries = bad[field].as_array_mut().unwrap();
        entries.pop();
        let found = entries.len();
        let state = runtime_state_from_json(&bad.to_string()).unwrap();
        assert_ne!(state, instance.snapshot(), "{field}");
        assert_eq!(
            instance.restore(&state),
            Err(RestoreError::ShapeMismatch {
                field,
                expected: found + 1,
                found,
            })
        );
        // Saving a damaged checkpoint again must not hide the damage.
        let again = runtime_state_to_json(&state).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&again).unwrap(),
            bad
        );
    }
    let state = runtime_state_from_json(&before).unwrap();
    instance.restore(&state).unwrap();
    assert_eq!(outbox_values(&instance), (vec![], vec![], 0));
}

#[test]
fn fingerprint_covers_bind_policy_and_immutable_graph_identity() {
    let base = Runtime::bind(weave("fingerprint-fields"), BindOpts::default())
        .unwrap()
        .runtime_fingerprint();
    let changed_cap = Runtime::bind(
        weave("fingerprint-fields"),
        BindOpts {
            max_emits_per_tick: 7,
            ..BindOpts::default()
        },
    )
    .unwrap()
    .runtime_fingerprint();
    let changed_seed = Runtime::bind(
        weave("fingerprint-fields"),
        BindOpts {
            seed: Some(wyrd::Seed(9)),
            ..BindOpts::default()
        },
    )
    .unwrap()
    .runtime_fingerprint();
    let changed_path = Runtime::bind(
        weave_named("fingerprint-fields", "other-value", "pulse"),
        BindOpts::default(),
    )
    .unwrap()
    .runtime_fingerprint();
    let changed_command = Runtime::bind(
        weave_named("fingerprint-fields", "value", "other-pulse"),
        BindOpts::default(),
    )
    .unwrap()
    .runtime_fingerprint();

    for changed in [changed_cap, changed_path, changed_command] {
        assert_ne!(base, changed);
    }
    assert_eq!(
        base, changed_seed,
        "a restored RNG stream makes bind seed irrelevant"
    );
    assert_ne!(
        Runtime::bind(thread_order_weave(false), BindOpts::default())
            .unwrap()
            .runtime_fingerprint(),
        Runtime::bind(thread_order_weave(true), BindOpts::default())
            .unwrap()
            .runtime_fingerprint(),
    );
}

#[test]
fn restore_continues_stateful_graph_exactly() {
    let graph = weave("continuation");
    let mut uninterrupted = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    tick(&mut uninterrupted, 0, ONE);
    tick(&mut uninterrupted, 1, ZERO);
    let state = uninterrupted.snapshot();

    let mut restored = Runtime::bind(graph, BindOpts::default()).unwrap();
    restored.restore(&state).unwrap();

    for (tick_number, value) in [(2, ZERO), (3, ONE), (4, ZERO), (5, ZERO)] {
        tick(&mut uninterrupted, tick_number, value);
        tick(&mut restored, tick_number, value);
        assert_eq!(outbox_values(&restored), outbox_values(&uninterrupted));
    }
}

#[test]
fn loom_restores_constants_and_unwired_inputs_after_outside_writes() {
    let graph = wyrd::weave! {
        id: "outside-writes";
        knots {
            power = KnotKind::constant(ONE, SignalDomain::Bool);
            latch = KnotKind::flag(FlagPriority::ResetWins, true);
            lit = KnotKind::signal_out("lit", SignalDomain::Bool);
            open = KnotKind::signal_out("open", SignalDomain::Bool);
        }
        threads {
            // Only the latch's toggle input is wired. Each loom must clear
            // the unwired set and reset slots, even after a direct port write.
            power.out -> lit.in; power.out -> latch.toggle; latch.out -> open.in;
        }
    }
    .unwrap();
    let mut runtime = Runtime::bind(graph, BindOpts::default()).unwrap();
    let settle = |runtime: &mut Runtime, tick| {
        runtime.begin_frame(HostTime { tick });
        runtime.loom();
        outbox_values(runtime).0
    };
    assert_eq!(settle(&mut runtime, 0), [ONE, ONE]);

    let power = runtime.knot_id("power").unwrap();
    let latch = runtime.knot_id("latch").unwrap();
    let reset = PortSlot::new(1);
    runtime
        .set_port_checked(power, PortSlot::new(0), ZERO)
        .unwrap();
    runtime.set_port_checked(latch, reset, ONE).unwrap();
    let written = runtime.snapshot();
    assert_eq!(settle(&mut runtime, 1), [ONE, ONE]);

    // Restore must expose the written reset value until the next loom.
    runtime.restore(&written).unwrap();
    assert_eq!(runtime.get_port_checked(latch, reset), Ok(ONE));
    assert_eq!(settle(&mut runtime, 2), [ONE, ONE]);
    assert_eq!(runtime.get_port_checked(latch, PortSlot::new(0)), Ok(ZERO));
    assert_eq!(runtime.get_port_checked(latch, reset), Ok(ZERO));
    assert_eq!(runtime.get_port_checked(latch, PortSlot::new(2)), Ok(ONE));
}

#[test]
fn refreshed_snapshot_continues_like_a_fresh_snapshot() {
    let graph = weave("snapshot-refresh");
    let mut source = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    tick(&mut source, 0, ONE);
    tick(&mut source, 1, ZERO);
    let fresh = source.snapshot();
    let mut refreshed = Runtime::bind(small_weave(), BindOpts::default())
        .unwrap()
        .snapshot();
    source.snapshot_into(&mut refreshed);

    assert_eq!(fresh.format_version(), refreshed.format_version());
    assert_eq!(fresh.fingerprint(), refreshed.fingerprint());
    let mut from_fresh = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    let mut from_refreshed = Runtime::bind(graph, BindOpts::default()).unwrap();
    from_fresh.restore(&fresh).unwrap();
    from_refreshed.restore(&refreshed).unwrap();
    for (tick_number, value) in [(2, ZERO), (3, ONE), (4, ZERO)] {
        tick(&mut from_fresh, tick_number, value);
        tick(&mut from_refreshed, tick_number, value);
        assert_eq!(outbox_values(&from_fresh), outbox_values(&from_refreshed));
    }
}

#[test]
fn refresh_overwrites_incompatible_larger_state_without_stale_tails() {
    let large_graph = weave("snapshot-large");
    let mut large = Runtime::bind(large_graph.clone(), BindOpts::default()).unwrap();
    tick(&mut large, 0, ONE);
    tick(&mut large, 1, ZERO);
    tick(&mut large, 2, ZERO);
    assert!(!large.outbox().emits().is_empty());
    let mut state = large.snapshot();

    let small_graph = small_weave();
    let mut small = Runtime::bind(small_graph.clone(), BindOpts::default()).unwrap();
    tick(&mut small, 9, ONE);
    assert!(small.outbox().emits().is_empty());
    small.snapshot_into(&mut state);

    assert!(matches!(
        large.restore(&state),
        Err(RestoreError::FingerprintMismatch { .. })
    ));
    let mut restored = Runtime::bind(small_graph, BindOpts::default()).unwrap();
    restored.restore(&state).unwrap();
    assert_eq!(outbox_values(&restored), (Vec::new(), Vec::new(), 0));
    assert!(restored.outbox().emits().is_empty());
}

// The choice defers intermediate ports while the delay and counter advance.
fn choice_weave() -> Weave {
    Weave::compose("saved-choice", |c| {
        let input = c.bool_input("input")?;
        let late = c.delay("late", 3, &input)?;
        let steps = c.counter("steps", Some(&late), None, None)?;
        let idle = c.not("idle", &input)?;
        let both = c.and("both", &input, &late)?;
        let neither = c.and("neither", &idle, &late)?;
        let one = c.count_constant("one", 1)?;
        let next = c.calc("next", CalcOp::Add, &steps, &one)?;
        let choice = c.last(
            "choose",
            &one,
            &[
                ("input", &input, &one),
                ("late", &late, &next),
                ("idle", &idle, &steps),
                ("both", &both, &next),
                ("neither", &neither, &one),
            ],
        )?;
        c.signal_out("output", "value", &choice.out)
    })
    .unwrap()
}

#[test]
fn a_save_has_the_same_ports_for_every_plan_and_after_a_port_write() {
    let graph = choice_weave();
    let compile = || CompiledWeave::compile(graph.clone(), CompileOpts::default()).unwrap();
    let plans = [compile(), compile()];
    let names: Vec<_> = graph.knots().iter().map(|knot| knot.id.clone()).collect();
    let ports = |rt: &Runtime| -> Vec<Option<Signal>> {
        let knots = names.iter().map(|name| rt.knot_id(name).unwrap());
        knots
            .flat_map(|knot| (0..5).map(move |slot| (knot, PortSlot::new(slot))))
            .map(|(knot, slot)| rt.get_port_checked(knot, slot).ok())
            .collect()
    };
    let run = |rt: &mut Runtime, ticks: core::ops::Range<u64>| -> Vec<_> {
        let step = |now| {
            tick(rt, now, if now % 3 == 1 { ONE } else { ZERO });
            outbox_values(rt)
        };
        ticks.map(step).collect()
    };

    let mut source = plans[0].instantiate(None).unwrap();
    run(&mut source, 0..8);
    let settled = source.snapshot();
    let expected = ports(&source);
    // Writing back an unchanged port makes the next save store every port.
    let output = source.knot_id("output").unwrap();
    let value = source.get_port_checked(output, PortSlot::new(0)).unwrap();
    source
        .set_port_checked(output, PortSlot::new(0), value)
        .unwrap();
    let written = source.snapshot();
    assert_eq!(settled, written);
    assert_eq!(written, settled);
    assert_eq!(format!("{settled:?}"), format!("{written:?}"));
    let future = run(&mut source, 8..14);

    for (plan, save) in plans.iter().flat_map(|p| [(p, &settled), (p, &written)]) {
        let mut copy = plan.instantiate(None).unwrap();
        run(&mut copy, 0..3);
        copy.restore(save).unwrap();
        assert_eq!(ports(&copy), expected);
        assert_eq!(&copy.snapshot(), save);
        assert_eq!(run(&mut copy, 8..14), future);
        assert_eq!(copy.snapshot(), source.snapshot());
        assert_ne!(&copy.snapshot(), save);

        copy.restore(save).unwrap();
        let steps = copy.knot_id("steps").unwrap();
        let count = PortSlot::new(3);
        assert_eq!(
            copy.get_port_checked(steps, count).unwrap(),
            wyrd::from_count(2)
        );
        copy.set_port_checked(steps, count, wyrd::from_count(9))
            .unwrap();
        let differing = ports(&copy)
            .iter()
            .zip(&expected)
            .filter(|(now, then)| now != then)
            .count();
        assert_eq!(differing, 1);
        assert_ne!(&copy.snapshot(), save);
    }
}

#[cfg(feature = "serde-json")]
#[test]
fn unused_entries_of_a_decoded_save_survive_later_saves() {
    use wyrd::{runtime_state_from_json, runtime_state_to_json};
    let graph = choice_weave();
    let position = |name: &str| graph.knots().iter().position(|knot| knot.id == name);
    let stateful = [position("late"), position("steps")];
    let plan = CompiledWeave::compile(graph.clone(), CompileOpts::default()).unwrap();
    let mut clean = plan.instantiate(None).unwrap();
    for now in 0..6 {
        tick(&mut clean, now, if now % 2 == 0 { ONE } else { ZERO });
    }
    let encode = |state| runtime_state_to_json(&state).unwrap();
    let edit = |text: &str| {
        let mut wire: serde_json::Value = serde_json::from_str(text).unwrap();
        for knot in (0..graph.knots().len()).filter(|&knot| !stateful.contains(&Some(knot))) {
            wire["counter"][knot] = serde_json::json!(knot + 1);
            wire["timer_left"][knot] = serde_json::json!(knot + 2);
            wire["flag"][knot] = serde_json::json!(knot % 2 == 0);
        }
        runtime_state_from_json(&wire.to_string()).unwrap()
    };

    let saved = clean.snapshot();
    let edited = edit(&encode(saved.clone()));
    let mut other = plan.instantiate(None).unwrap();
    other.restore(&edited).unwrap();
    assert_eq!(other.snapshot(), edited);
    assert_ne!(other.snapshot(), saved);
    for now in 6..10 {
        for rt in [&mut clean, &mut other] {
            tick(rt, now, if now % 2 == 0 { ONE } else { ZERO });
        }
        assert_eq!(outbox_values(&other), outbox_values(&clean));
        assert_eq!(other.inspect_state(), clean.inspect_state());
        assert_eq!(other.snapshot(), edit(&encode(clean.snapshot())));
    }
    let last = other.snapshot();
    other.restore(&saved).unwrap();
    assert_eq!(encode(other.snapshot()), encode(saved));
    other.restore(&last).unwrap();
    assert_eq!(encode(other.snapshot()), encode(last));
}

#[cfg(feature = "serde-json")]
#[test]
fn a_decoded_save_equals_its_source_until_any_entry_changes() {
    use wyrd::{runtime_state_from_json, runtime_state_to_json};
    let graph = choice_weave();
    let plan = CompiledWeave::compile(graph.clone(), CompileOpts::default()).unwrap();
    let mut rt = plan.instantiate(None).unwrap();
    for now in 0..6 {
        tick(&mut rt, now, if now % 2 == 0 { ONE } else { ZERO });
    }
    let saved = rt.snapshot();
    let text = runtime_state_to_json(&saved).unwrap();
    let decoded = runtime_state_from_json(&text).unwrap();
    assert_eq!(saved, decoded);
    assert_eq!(decoded, saved);

    let wire: serde_json::Value = serde_json::from_str(&text).unwrap();
    let assert_differs = |field: &str, entries: &[usize]| {
        let mut edited = wire.clone();
        for &index in entries {
            let entry = &mut edited[field][index];
            *entry = match entry.as_bool() {
                Some(flag) => (!flag).into(),
                None => (entry.as_i64().unwrap() ^ 1).into(),
            };
        }
        let edited = runtime_state_from_json(&edited.to_string()).unwrap();
        assert_ne!(saved, edited, "{field} {entries:?}");
        assert_ne!(edited, saved, "{field} {entries:?}");
    };
    let arrays = wire.as_object().unwrap().iter();
    let arrays: Vec<_> = arrays
        .filter_map(|(k, v)| Some((k, v.as_array()?.len())))
        .collect();
    assert_eq!(arrays.len(), 10);
    for (field, len) in arrays {
        (0..len).for_each(|index| assert_differs(field, &[index]));
    }

    // A wrong output must not pass because every port that reads it agrees.
    let port = |end: &wyrd::PortRefDef| {
        let knot = graph.knots().iter().position(|knot| knot.id == end.knot);
        let knot = knot.unwrap();
        let slot = wyrd::slot_of(&graph.knots()[knot].kind, &end.port).unwrap();
        knot * 8 + usize::from(slot)
    };
    for source in graph.threads().iter().map(|thread| &thread.from) {
        let threads = graph.threads().iter();
        let readers = threads.filter(|thread| thread.from == *source);
        let mut ports: Vec<_> = readers.map(|thread| port(&thread.to)).collect();
        ports.push(port(source));
        assert_differs("port_vals", &ports);
    }
}

#[cfg(feature = "signal-f32")]
#[test]
fn restore_names_where_an_overflow_was_saved() {
    let graph = Weave::compose("overflow", |c| {
        let input = c.level_input("input")?;
        let square = c.calc("square", CalcOp::Mul, &input, &input)?;
        let late = c.delay("late", 2, &square)?;
        c.signal_out("output", "value", &late)
    })
    .unwrap();
    let plan = CompiledWeave::compile(graph, CompileOpts::default()).unwrap();
    let mut rt = plan.instantiate(None).unwrap();
    tick(&mut rt, 0, ONE);
    let valid = rt.snapshot();
    // Eight slots per knot put `square.out` at 10 and `late.out` at 17.
    let mut save = rt.snapshot();
    for (now, input, field, knot) in [
        (1, 1e30, "port_vals", 10),
        (2, 1.0, "delay_buf", 1),
        (3, 1.0, "port_vals", 17),
    ] {
        tick(&mut rt, now, input);
        rt.snapshot_into(&mut save);
        let mut other = plan.instantiate(None).unwrap();
        other.restore(&valid).unwrap();
        let domain = SignalDomain::Level;
        let expected = RestoreError::InvalidSignal {
            field,
            knot,
            domain,
        };
        assert_eq!(plan.checked_state(&save).err(), Some(expected.clone()));
        assert_eq!(other.restore(&save), Err(expected));
        assert_eq!(other.snapshot(), valid);
    }
    tick(&mut rt, 4, 1.0);
    rt.snapshot_into(&mut save);
    assert!(plan.checked_state(&save).is_ok());
}

#[test]
fn snapshot_crosses_owner_boundary_but_rebuilds_local_handles() {
    let graph = weave("owners");
    let mut source = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    tick(&mut source, 0, ONE);
    tick(&mut source, 1, ZERO);
    let state = source.snapshot();

    let mut destination = Runtime::bind(graph, BindOpts::default()).unwrap();
    destination.restore(&state).unwrap();
    assert!(destination.outbox().signals().is_empty());
    assert!(destination.outbox().emits().is_empty());
}

#[test]
fn incompatible_bind_options_reject_without_mutation() {
    let graph = weave("fingerprint");
    let mut source = Runtime::bind(
        graph.clone(),
        BindOpts {
            max_emits_per_tick: 0,
            ..BindOpts::default()
        },
    )
    .unwrap();
    tick(&mut source, 0, ONE);
    let incompatible = source.snapshot();

    let mut target = Runtime::bind(graph, BindOpts::default()).unwrap();
    tick(&mut target, 0, ZERO);
    let before = target.snapshot();
    assert!(matches!(
        target.restore(&incompatible),
        Err(RestoreError::FingerprintMismatch { .. })
    ));
    let after = target.snapshot();
    assert_eq!(before.format_version(), after.format_version());
    assert_eq!(before.fingerprint(), after.fingerprint());
    tick(&mut target, 1, ZERO);
    assert_eq!(outbox_values(&target).0, vec![ZERO]);
}

#[test]
fn fresh_restore_does_not_replay_outbox_and_reports_named_state() {
    let graph = weave("fresh-restore");
    let mut source = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    tick(&mut source, 0, ONE);
    let state = source.snapshot();
    let restored = Runtime::bind_restored(graph, BindOpts::default(), &state).unwrap();
    assert!(restored.outbox().signals().is_empty());
    assert!(restored.outbox().emits().is_empty());
    assert!(restored.inspect_state().entries.iter().any(
        |entry| matches!(entry, wyrd::RuntimeStateEntry::Sense { knot, .. } if knot == "input")
    ));
}

#[test]
fn checkpoint_report_keeps_authored_order_and_snapshot_time() {
    use wyrd::RuntimeStateEntry::*;
    let graph = wyrd::weave! {
        id: "state-report";
        knots {
            start = KnotKind::OnStart;
            timer = KnotKind::timer(wyrd::TimerMode::PulseHold, 3);
            input = KnotKind::signal_in(SignalDomain::Bool);
            ring = KnotKind::Delay { ticks: 3 };
            pass = KnotKind::Delay { ticks: 0 };
            edge = KnotKind::rising_from_zero();
            random = KnotKind::random(false, SignalDomain::Level);
            output = KnotKind::signal_out("sample", SignalDomain::Level);
        }
        threads {
            start.out -> timer.start;
            input.out -> ring.in;
            input.out -> pass.in;
            input.out -> edge.in;
            random.out -> output.in;
        }
    }
    .unwrap();
    let mut runtime = Runtime::bind(graph, BindOpts::default()).unwrap();
    tick(&mut runtime, 8, ONE);
    let sample = runtime.outbox().signals()[0].value;
    let checkpoint = runtime.snapshot();
    let saved = runtime.inspect_state();
    assert_eq!(saved.version, checkpoint.format_version());
    assert_eq!(saved.fingerprint, checkpoint.fingerprint());
    assert_eq!(checkpoint.numeric_path(), wyrd::NumericPath::compiled());
    assert_eq!(saved.numeric_path, checkpoint.numeric_path());
    assert_eq!(saved.tick, 8);
    assert_eq!(
        saved.entries,
        vec![
            Edge {
                knot: "edge".into(),
                previous: ONE
            },
            Sense {
                knot: "input".into(),
                value: ONE
            },
            Delay {
                knot: "pass".into(),
                len: 0,
                head: 0,
                values: vec![]
            },
            Random {
                knot: "random".into(),
                last_sample: sample,
                stream_is_opaque: true
            },
            // The first write is in physical slot zero, but will be the last output.
            Delay {
                knot: "ring".into(),
                len: 3,
                head: 1,
                values: vec![ZERO, ZERO, ONE]
            },
            OnStart {
                knot: "start".into(),
                completed: true
            },
            Timer {
                knot: "timer".into(),
                remaining: 2
            },
        ]
    );
    tick(&mut runtime, 9, ZERO);
    let live = runtime.inspect_state();
    assert_ne!(live, saved);
    assert_eq!(runtime.inspect_checkpoint(&checkpoint).unwrap(), saved);
    assert_eq!(runtime.inspect_state(), live);
}

#[test]
fn preset_uses_authored_names_and_is_atomic() {
    let mut builder = Weave::builder("preset").unwrap();
    let flag = builder
        .knot("gate", KnotKind::flag(wyrd::FlagPriority::SetWins, false))
        .unwrap();
    let counter = builder.knot("score", KnotKind::counter()).unwrap();
    let sense = builder
        .knot("input", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let _ = (flag, counter, sense);
    let weave = builder.build().unwrap();
    let mut preset = RuntimePreset::new();
    preset.push(RuntimePresetEntry::Flag {
        knot: "gate".into(),
        value: true,
    });
    preset.push(RuntimePresetEntry::Counter {
        knot: "score".into(),
        value: 7,
    });
    preset.push(RuntimePresetEntry::Sense {
        knot: "input".into(),
        value: ONE,
    });
    assert!(matches!(preset.entries(), [
        RuntimePresetEntry::Flag { knot: flag, value: true },
        RuntimePresetEntry::Counter { knot: counter, value: 7 },
        RuntimePresetEntry::Sense { knot: sense, value }
    ] if flag == "gate" && counter == "score" && sense == "input" && *value == ONE));
    let runtime = Runtime::bind_with_preset(weave, BindOpts::default(), &preset).unwrap();
    let report = runtime.inspect_state();
    assert!(report.entries.iter().any(|entry| matches!(entry, wyrd::RuntimeStateEntry::Flag { knot, value: true } if knot == "gate")));
    assert!(report.entries.iter().any(|entry| matches!(entry, wyrd::RuntimeStateEntry::Counter { knot, value: 7 } if knot == "score")));
    assert!(report.entries.iter().any(|entry| matches!(entry, wyrd::RuntimeStateEntry::Sense { knot, value } if knot == "input" && *value == ONE)));
}

#[test]
fn preset_rejects_duplicate_missing_wrong_kind_and_invalid_values() {
    use wyrd::{PresetError, RuntimePresetEntry::*};
    let graph = weave("bad-presets");
    let flag = |knot: &str| Flag {
        knot: knot.into(),
        value: true,
    };
    let counter = |knot: &str| Counter {
        knot: knot.into(),
        value: 7,
    };
    let sense = |knot: &str, value| Sense {
        knot: knot.into(),
        value,
    };
    for (entries, expected) in [
        (
            vec![sense("input", ONE), sense("input", ZERO)],
            PresetError::Duplicate {
                knot: "input".into(),
            },
        ),
        (
            vec![flag("absent")],
            PresetError::Missing {
                knot: "absent".into(),
            },
        ),
        (
            vec![flag("input")],
            PresetError::WrongKind {
                knot: "input".into(),
                expected: "Flag",
            },
        ),
        (
            vec![counter("input")],
            PresetError::WrongKind {
                knot: "input".into(),
                expected: "Counter",
            },
        ),
        (
            vec![sense("counter", ONE)],
            PresetError::WrongKind {
                knot: "counter".into(),
                expected: "SignalIn",
            },
        ),
        (
            vec![sense("input", -ONE)],
            PresetError::InvalidSignal {
                knot: "input".into(),
                domain: SignalDomain::Bool,
            },
        ),
    ] {
        let mut preset = RuntimePreset::new();
        for entry in entries {
            preset.push(entry);
        }
        assert_eq!(
            Runtime::bind_with_preset(graph.clone(), BindOpts::default(), &preset).err(),
            Some(expected)
        );
    }
}

#[cfg(feature = "serde-json")]
#[test]
fn checkpoint_json_round_trip_restores_fresh_runtime() {
    let graph = weave("json-checkpoint");
    let mut source = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    tick(&mut source, 3, ONE);
    let text = wyrd::runtime_state_to_json(&source.snapshot()).unwrap();
    let state = wyrd::runtime_state_from_json(&text).unwrap();
    let restored = Runtime::bind_restored(graph, BindOpts::default(), &state).unwrap();
    assert_eq!(restored.inspect_state(), source.inspect_state());
}

#[cfg(feature = "serde-ron")]
#[test]
fn checkpoint_ron_round_trip_continues_with_pending_delay() {
    let graph = weave("ron-checkpoint");
    let mut source = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    tick(&mut source, 3, ONE);
    let text = wyrd::runtime_state_to_ron(&source.snapshot()).unwrap();
    let state = wyrd::runtime_state_from_ron(&text).unwrap();
    let mut restored = Runtime::bind_restored(graph, BindOpts::default(), &state).unwrap();
    assert_eq!(restored.inspect_state(), source.inspect_state());
    for t in 4..=6 {
        tick(&mut restored, t, ZERO);
        tick(&mut source, t, ZERO);
        assert_eq!(outbox_values(&restored), outbox_values(&source));
    }
}

#[cfg(feature = "serde-json")]
#[test]
fn checkpoint_json_diagnostics_identify_the_failed_operation() {
    use wyrd::RuntimeStateJsonCodecError;
    let error = wyrd::runtime_state_from_json("{}").unwrap_err();
    assert!(matches!(error, RuntimeStateJsonCodecError::Parse(_)));
    assert!(error
        .to_string()
        .starts_with("runtime checkpoint JSON parse error: missing field"));
    let error = RuntimeStateJsonCodecError::Serialize(serde::ser::Error::custom("bad value"));
    assert_eq!(
        error.to_string(),
        "runtime checkpoint JSON serialization error: bad value"
    );
}

#[cfg(feature = "serde-ron")]
#[test]
fn checkpoint_ron_diagnostics_identify_the_failed_operation() {
    use wyrd::RuntimeStateRonCodecError;
    let error = wyrd::runtime_state_from_ron("()").unwrap_err();
    let RuntimeStateRonCodecError::Parse(source) = &error else {
        panic!("expected a parse error")
    };
    assert_eq!(
        error.to_string(),
        format!("runtime checkpoint RON parse error: {source}")
    );
    let error = RuntimeStateRonCodecError::Serialize(serde::ser::Error::custom("bad value"));
    assert_eq!(
        error.to_string(),
        "runtime checkpoint RON serialization error: bad value"
    );
}

/// The nested And receives the delayed value through a Select rather than directly.
fn delayed_gates() -> Runtime {
    let weave = Weave::compose("delayed-gates", |c| {
        let input = c.bool_input("input")?;
        let (yes, no) = (c.bool_constant("yes", true)?, c.bool_constant("no", false)?);
        let late = c.delay("delay", 1, &input)?;
        let passed = c.select("passed", &yes, &no, &late)?;
        for (id, wire) in [
            ("not", c.not("a", &late)?),
            ("and", c.and("b", &late, &yes)?),
            ("or", c.or("c", &late, &no)?),
            ("xor", c.xor("d", &late, &yes)?),
            ("select", c.select("picked", &late, &no, &yes)?),
            ("nested", c.and("e", &passed, &yes)?),
        ] {
            c.signal_out(format!("{id}-out"), id, &wire)?;
        }
        Ok(())
    });
    Runtime::bind(weave.unwrap(), BindOpts::default()).unwrap()
}

fn signals_by_path(rt: &Runtime) -> [Signal; 6] {
    ["not", "and", "or", "xor", "select", "nested"].map(|path| signal_out_value(rt, path))
}

#[test]
fn gates_follow_a_delayed_bit() {
    let mut rt = delayed_gates();
    let input = rt.sense_id("input").unwrap();
    for (tick, sample) in [ONE, ZERO, ONE].into_iter().enumerate() {
        rt.begin_frame(HostTime { tick: tick as u64 });
        rt.port_writer().set_sense(input, sample).unwrap();
        rt.loom();
        let expected = if tick == 1 {
            [ZERO, ONE, ONE, ZERO, ONE, ONE]
        } else {
            [ONE, ZERO, ZERO, ONE, ZERO, ZERO]
        };
        assert_eq!(signals_by_path(&rt), expected, "tick {tick}");
    }
}

/// Inject a noncanonical Bool through the checkpoint. Gates must treat 0.5
/// as true without rewriting the delay's output to `ONE`.
#[cfg(feature = "serde-json")]
#[test]
fn gates_read_a_restored_fraction_as_true() {
    use wyrd::{runtime_state_from_json, runtime_state_to_json};

    let mut rt = delayed_gates();
    rt.loom();
    let text = runtime_state_to_json(&rt.snapshot()).unwrap();
    let mut wire: serde_json::Value = serde_json::from_str(&text).unwrap();
    let fraction = wyrd::from_level(0.5);
    #[cfg(feature = "signal-f32")]
    let word = fraction.to_bits();
    #[cfg(feature = "signal-i32")]
    let word = fraction;
    wire["delay_buf"] = serde_json::json!([word]);
    rt.restore(&runtime_state_from_json(&wire.to_string()).unwrap())
        .unwrap();
    rt.loom();
    assert_eq!(signals_by_path(&rt), [ZERO, ONE, ONE, ZERO, ONE, ONE]);
    let delay = rt.knot_id("delay").unwrap();
    assert_eq!(rt.get_port_checked(delay, PortSlot::new(1)), Ok(fraction));
}
