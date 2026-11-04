//! Runtime snapshot continuation and compatibility contracts.

use wyrd::{
    BindOpts, CompileOpts, CompiledWeave, HostTime, KnotKind, RestoreError, Runtime, RuntimePreset,
    RuntimePresetEntry, Signal, SignalDomain, Weave, ONE, ZERO,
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
    for (t, input) in [ONE, ZERO, ONE, ZERO, ONE].into_iter().enumerate() {
        tick(&mut a, t as u64, input);
    }
    assert!(b.outbox().signals().is_empty());
    assert!(matches!(
        b.restore(&b.snapshot()),
        Err(RestoreError::InvalidPhase { .. })
    ));
    for t in 0..8 {
        tick(&mut b, t, ZERO);
        tick(&mut control, t, ZERO);
        assert_eq!(outbox_values(&b), outbox_values(&control));
        assert_eq!(
            format!("{:?}", b.snapshot()),
            format!("{:?}", control.snapshot())
        );
    }
    b.restore(&a.snapshot()).unwrap();
    assert_eq!(outbox_values(&b), (vec![], vec![], 0));
    for t in 5..12 {
        tick(&mut a, t, ZERO);
        tick(&mut b, t, ZERO);
        assert_eq!(outbox_values(&a), outbox_values(&b));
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
        assert!(instance.restore(&state).is_err(), "{field}");
        assert_eq!(
            runtime_state_to_json(&instance.snapshot()).unwrap(),
            before,
            "{field}"
        );
        assert_eq!(outbox_values(&instance), outbox_before, "{field}");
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
    let runtime = Runtime::bind_with_preset(weave, BindOpts::default(), &preset).unwrap();
    let report = runtime.inspect_state();
    assert!(report.entries.iter().any(|entry| matches!(entry, wyrd::RuntimeStateEntry::Flag { knot, value: true } if knot == "gate")));
    assert!(report.entries.iter().any(|entry| matches!(entry, wyrd::RuntimeStateEntry::Counter { knot, value: 7 } if knot == "score")));
}

#[cfg(feature = "serde-json")]
#[test]
fn checkpoint_json_round_trip_restores_fresh_runtime() {
    let graph = weave("json-checkpoint");
    let mut source = Runtime::bind(graph.clone(), BindOpts::default()).unwrap();
    tick(&mut source, 3, ONE);
    let text = wyrd::runtime_state_to_json(&source.snapshot()).unwrap();
    let state = wyrd::runtime_state_from_json(&text).unwrap();
    Runtime::bind_restored(graph, BindOpts::default(), &state).unwrap();
}
