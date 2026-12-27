//! Check generated graphs against the public authoring and runtime contracts,
//! including wire ownership, shared groups and source-ordered overrides.

mod common;

use common::{signal_out_truthy, signal_out_value};
use wyrd::{
    from_count, from_level, pattern, port_slot, validate, weave, BindOpts, Budget, BuildError,
    CalcOp, CompareOp, ComposeError, FlagPriority, HostTime, KnotKind, Level, LevelWire, Runtime,
    SignalDomain, TimerMode, Weave, ONE, ZERO,
};

#[test]
fn composer_matches_equivalent_declarative_weave() {
    let declarative = weave! {
        id: "two-plate";
        knots {
            a = KnotKind::signal_in(SignalDomain::Bool);
            b = KnotKind::signal_in(SignalDomain::Bool);
            both = KnotKind::and2();
            out = KnotKind::signal_out("door.open", SignalDomain::Bool);
        }
        threads { a.out -> both.in_0; b.out -> both.in_1; both.out -> out.in; }
    }
    .expect("declarative weave is valid");

    let composed = Weave::compose("two-plate", |composer| {
        let a = composer.bool_input("a")?;
        let b = composer.bool_input("b")?;
        let both = composer.and("both", &a, &b)?;
        composer.signal_out("out", "door.open", &both)
    })
    .expect("typed composer is valid");

    assert_eq!(composed, declarative);
}

#[test]
fn composer_supports_branching_and_example_semantics() {
    let weave = Weave::compose("cooldown", |composer| {
        let button = composer.bool_input("button")?;
        let edge = composer.rising("edge", &button)?;
        let cooling = composer.pulse_hold("hold", 2, &edge)?;
        composer.signal_out("shot", "shot", &edge)?;
        composer.signal_out("cooling", "cooling", &cooling)
    })
    .expect("fan-out is valid");

    assert_eq!(weave.threads().len(), 4);
    assert_eq!(weave.knots().len(), 5);
    assert!(weave
        .threads()
        .iter()
        .any(|thread| thread.from.knot == "edge" && thread.to.knot == "shot"));
    assert!(weave
        .threads()
        .iter()
        .any(|thread| thread.from.knot == "edge" && thread.to.knot == "hold"));
}

#[test]
fn raw_knot_and_thread_escape_hatch_keeps_full_catalog_access() {
    let weave = Weave::compose("raw-catalog", |composer| {
        let source = composer.knot("source", KnotKind::constant_count(2))?;
        let convert = composer.knot(
            "convert",
            KnotKind::convert(SignalDomain::Count, SignalDomain::Level),
        )?;
        let output = composer.knot("output", KnotKind::signal_out("level", SignalDomain::Level))?;
        let source_out = composer.output(&source, "out")?;
        let convert_in = composer.input(&convert, "in")?;
        let convert_out = composer.output(&convert, "out")?;
        let output_in = composer.input(&output, "in")?;
        composer.thread(&source_out, &convert_in)?;
        composer.thread(&convert_out, &output_in)
    })
    .expect("raw catalog composition is valid");

    assert_eq!(
        weave.knots()[1].kind,
        KnotKind::convert(SignalDomain::Count, SignalDomain::Level)
    );
}

#[test]
fn composer_preserves_structured_builder_and_validation_errors() {
    let duplicate = Weave::compose("duplicate", |composer| {
        composer.bool_constant("same", true)?;
        composer.bool_constant("same", false)?;
        Ok(())
    });
    assert!(matches!(duplicate, Err(ComposeError::Build(_))));
    assert!(matches!(
        BuildError::from(duplicate.unwrap_err()),
        BuildError::DuplicateKnotId { .. }
    ));

    let invalid = Weave::compose("invalid", |composer| {
        let source = composer.bool_constant("source", true)?;
        composer.signal_out("out", "out", &source)?;
        composer.knot("dangling", KnotKind::not())?;
        Ok(())
    });
    assert!(matches!(invalid, Err(ComposeError::Validation(_))));
    assert!(matches!(
        BuildError::from(invalid.unwrap_err()),
        BuildError::Validation(wyrd::ValidationError::UnconnectedRequired { .. })
    ));
}

#[test]
fn composer_helpers_cover_common_operations_and_pattern_inclusion() {
    let pulse = pattern! {
        id: "pulse";
        knots { constant = KnotKind::constant_bool(true); }
        exports { output out = constant.out; }
        threads { }
    }
    .expect("constant pattern is valid");

    let weave = Weave::compose("helpers", |composer| {
        let bool_in = composer.bool_input("bool-in")?;
        let level_in = composer.level_input("level-in")?;
        let count_in = composer.count_input("count-in")?;
        let bool_constant = composer.bool_constant("bool-constant", true)?;
        let level_constant = composer.level_constant("level-constant", 0.5)?;
        let count_constant = composer.count_constant("count-constant", 2)?;
        let started = composer.on_start("started")?;

        let inverted = composer.not("not", &bool_in)?;
        let conjunction = composer.and("and", &inverted, &bool_constant)?;
        let disjunction = composer.or("or", &conjunction, &started)?;
        let exclusive = composer.xor("xor", &disjunction, &bool_constant)?;
        let rising = composer.rising("rising", &exclusive)?;
        let _falling = composer.falling("falling", &exclusive)?;
        let _change = composer.change("change", &exclusive)?;
        let flag = composer.flag(
            "flag",
            FlagPriority::ResetWins,
            Some(&rising),
            Some(&bool_in),
            Some(&bool_constant),
        )?;
        let count = composer.counter(
            "counter",
            Some(&rising),
            Some(&bool_in),
            Some(&bool_constant),
        )?;
        let hold = composer.pulse_hold("hold", 2, &rising)?;
        let fed = composer.fed_countdown("fed", 2, &bool_in)?;
        let _bool_compare = composer.compare("bool-compare", CompareOp::Eq, &flag, &hold)?;
        let _count_compare =
            composer.compare_constant("count-compare", CompareOp::Gte, &count, from_count(1))?;
        let calc = composer.calc("calc", CalcOp::Add, &level_in, &level_constant)?;
        let mapped = composer.map("map", &calc, ZERO, ONE, ZERO, ONE)?;
        let threshold = composer.threshold("threshold", &mapped, ONE, ZERO, false)?;
        let delayed = composer.delay("delay", 1, &mapped)?;
        let absolute = composer.abs("abs", &delayed)?;
        let negated = composer.neg("neg", &absolute)?;
        let rooted = composer.sqrt("sqrt", &negated)?;
        let clamped = composer.clamp("clamp", &rooted, ZERO, ONE)?;
        let digitized = composer.digitize("digitize", &clamped, 2)?;
        let random = composer.random(
            "random",
            false,
            Some(&level_constant),
            Some(&digitized),
            Some(&bool_in),
        )?;
        let selected = composer.select("select", &threshold.out, &random, &level_constant)?;
        let converted: LevelWire = composer.convert("convert", &count_in)?;
        let instance = composer.include("included", &pulse)?;
        let sink = composer.knot(
            "included-sink",
            KnotKind::signal_out("included", SignalDomain::Bool),
        )?;
        let sink_input = composer.input(&sink, "in")?;
        composer.thread(&instance.output("out")?, &sink_input)?;

        composer.signal_out("selected-out", "selected", &selected)?;
        composer.signal_out("count-constant-out", "count-constant", &count_constant)?;
        composer.signal_out("converted-out", "converted", &converted)?;
        composer.signal_out("fed-out", "fed", &fed)?;
        composer.signal_out("threshold-up-out", "threshold-up", &threshold.crossed_up)?;
        composer.signal_out(
            "threshold-down-out",
            "threshold-down",
            &threshold.crossed_down,
        )?;
        composer.emit("emit", "event", &rising)
    })
    .expect("all semantic helpers lower through the builder");

    assert!(weave
        .knots()
        .iter()
        .any(|knot| knot.id == "included/constant"));
    assert!(weave
        .knots()
        .iter()
        .any(|knot| knot.kind == KnotKind::timer(TimerMode::FedCountdown, 2)));
    assert!(weave.threads().len() > 30);
}

#[test]
fn composer_optional_wires_and_count_threshold_are_validated() {
    let weave = Weave::compose("optional-wires", |composer| {
        let count = composer.count_input("count")?;
        let threshold = composer.threshold("threshold", &count, from_count(2), ZERO, true)?;
        let random = composer.random::<Level>("random", false, None, None, None)?;

        composer.signal_out("threshold-out", "threshold", &threshold.out)?;
        composer.signal_out("random-out", "random", &random)
    })
    .expect("optional random ports are valid when its gate is not required");

    assert!(weave.knots().iter().any(|knot| knot.id == "threshold"));
    assert!(weave.knots().iter().any(|knot| knot.id == "random"));
}

#[test]
fn composer_propagates_threshold_build_errors() {
    let error = Weave::compose("duplicate-threshold", |composer| {
        let count = composer.count_input("count")?;
        composer.threshold("threshold", &count, from_count(2), ZERO, false)?;
        composer.threshold("threshold", &count, from_count(2), ZERO, false)?;
        Ok(())
    })
    .expect_err("the second threshold keeps the builder's duplicate-id error");

    assert!(matches!(error, ComposeError::Build(_)));
}

#[test]
fn compose_errors_format_both_sources() {
    let build = Weave::compose("build", |composer| {
        composer.bool_constant("same", true)?;
        composer.bool_constant("same", false)?;
        Ok(())
    })
    .expect_err("duplicate ids are build errors");
    assert!(build.to_string().contains("duplicate"));

    let validation = Weave::compose("validation", |composer| {
        composer.knot("not", KnotKind::not())?;
        Ok(())
    })
    .expect_err("unwired required ports fail final validation");
    assert!(validation.to_string().contains("required input"));
}

#[test]
fn empty_and_singleton_reductions_use_identities_and_pass_through_wires() {
    let weave = Weave::compose("identities", |c| {
        let yes = c.all("yes", &[])?;
        let no = c.any("no", &[])?;
        assert_eq!(c.all("one", &[&no])?.port(), no.port());
        assert_eq!(c.any("one", &[&yes])?.port(), yes.port());

        let empty = c.last("empty", &yes, &[])?;
        assert_eq!(empty.out.port(), yes.port());
        let low = c.level_constant("low", -0.5)?;
        let high = c.level_constant("high", 0.75)?;
        let single = c.last("single", &high, &[("only", &yes, &low)])?;
        assert_eq!(single.matched.port(), yes.port());
        c.signal_out("all-out", "all", &empty.out)?;
        c.signal_out("any-out", "any", &no)?;
        c.signal_out("matched-out", "matched", &empty.matched)?;
        c.signal_out("value-out", "value", &single.out)
    })
    .unwrap();
    assert_eq!(weave.knots().len(), 10);
    let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
    rt.begin_frame(HostTime { tick: 0 });
    rt.loom();
    assert!(signal_out_truthy(&rt, "all"));
    assert!(!signal_out_truthy(&rt, "any"));
    assert!(!signal_out_truthy(&rt, "matched"));
    assert_eq!(signal_out_value(&rt, "value"), from_level(-0.5));
}

#[test]
fn boolean_reductions_share_pairs_and_groups_but_keep_explicit_roots() {
    let weave = Weave::compose("grouping", |c| {
        let mut inputs = Vec::new();
        for i in 0..9 {
            inputs.push(c.bool_input(format!("bit-{i}"))?);
        }
        let bits: Vec<_> = inputs.iter().collect();
        let pair = c.all("pair", &[&inputs[0].clone(), bits[1]])?;
        let all = c.all("all", &bits)?;
        let other = c.all("other", &bits)?;
        let any = c.any("any", &bits)?;
        assert_ne!(all.port(), other.port());
        c.signal_out("pair-out", "pair", &pair)?;
        c.signal_out("all-out", "all", &all)?;
        c.signal_out("any-out", "any", &any)
    })
    .unwrap();

    // Four adjacent pairs (including the named pair), a group of four, then
    // the named roots combine that group with the unpaired ninth bit.
    let count = |kind| weave.knots().iter().filter(|k| k.kind == kind).count();
    assert_eq!(count(KnotKind::and2()), 6);
    assert_eq!(count(KnotKind::And { arity: 4 }), 1);
    assert_eq!(count(KnotKind::or2()), 5);
    assert_eq!(count(KnotKind::Or { arity: 4 }), 1);
    for id in ["pair", "all", "other", "any"] {
        assert!(weave.knots().iter().any(|k| k.id == id));
    }

    let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
    for mask in 0..512 {
        rt.begin_frame(HostTime { tick: mask });
        for i in 0..9 {
            let sense = rt.sense_id(&format!("bit-{i}")).unwrap();
            let bit = if mask & (1 << i) == 0 { ZERO } else { ONE };
            rt.port_writer().set_sense(sense, bit).unwrap();
        }
        rt.loom();
        assert_eq!(signal_out_truthy(&rt, "pair"), mask & 3 == 3);
        assert_eq!(signal_out_truthy(&rt, "all"), mask == 511);
        assert_eq!(signal_out_truthy(&rt, "any"), mask != 0);
    }
}

#[test]
fn shared_groups_cannot_hide_a_foreign_wire() {
    Weave::compose("outer", |outer| {
        let foreign = outer.bool_input("a")?;
        let error = Weave::compose("inner", |c| {
            let a = c.bool_input("a")?;
            let b = c.bool_input("b")?;
            c.all("pair", &[&a, &b])?;
            c.all("wide", &[&foreign, &b, &a])?;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error, ComposeError::Build(BuildError::ForeignHandle));
        Ok(())
    })
    .unwrap();
}

#[test]
fn last_uses_source_order_not_value_or_label_order() {
    let choices = [
        ("z", 42),
        ("a", 5),
        ("w", 30),
        ("d", 0),
        ("b", -7),
        ("c", 2),
        ("k", -1),
        ("x", 0),
    ];
    let weave = Weave::compose("ordered", |c| {
        let fallback = c.count_constant("default", 11)?;
        let no_row = c.count_constant("no-row", -1)?;
        let mut inputs = Vec::new();
        for (i, (label, value)) in choices.into_iter().enumerate() {
            inputs.push((
                label,
                c.bool_input(label)?,
                c.count_constant(format!("{label}-value"), value)?,
                c.count_constant(format!("{label}-index"), i as i32)?,
            ));
        }
        let mut rows: Vec<_> = inputs
            .iter()
            .map(|(label, bit, value, _)| (*label, bit, value))
            .collect();
        let indices: Vec<_> = inputs
            .iter()
            .map(|(label, bit, _, index)| (*label, bit, index))
            .collect();
        let result = c.last("choose", &fallback, &rows)?;
        let index = c.last("index", &no_row, &indices)?;
        // The reversed choice must read the Neg outputs, not their constant inputs.
        let mut negated = Vec::new();
        for (label, _, value, _) in &inputs {
            negated.push(c.neg(format!("{label}-negated"), value)?);
        }
        for (row, value) in rows.iter_mut().zip(&negated) {
            row.2 = value;
        }
        rows.reverse();
        let first = c.last("first", &fallback, &rows)?;
        c.signal_out("value-out", "value", &result.out)?;
        c.signal_out("index-out", "index", &index.out)?;
        c.signal_out("first-out", "first", &first.out)?;
        c.signal_out("matched-out", "matched", &result.matched)
    })
    .unwrap();
    for (label, _) in choices {
        assert!(weave
            .knots()
            .iter()
            .any(|k| k.id == format!("choose/row/{label}") && k.kind == KnotKind::Select));
    }
    let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
    for mask in 0..256 {
        rt.begin_frame(HostTime { tick: mask });
        let mut first = None;
        let mut last = None;
        for (i, (label, value)) in choices.iter().enumerate() {
            let sense = rt.sense_id(label).unwrap();
            let active = mask & (1 << i) != 0;
            if active {
                first.get_or_insert(-*value);
                last = Some((*value, i as i32));
            }
            rt.port_writer()
                .set_sense(sense, if active { ONE } else { ZERO })
                .unwrap();
        }
        rt.loom();
        let (value, index) = last.unwrap_or((11, -1));
        assert_eq!(
            signal_out_value(&rt, "value"),
            from_count(value),
            "mask {mask}"
        );
        assert_eq!(
            signal_out_value(&rt, "index"),
            from_count(index),
            "mask {mask}"
        );
        assert_eq!(
            signal_out_value(&rt, "first"),
            from_count(first.unwrap_or(11)),
            "mask {mask}"
        );
        assert_eq!(
            signal_out_truthy(&rt, "matched"),
            last.is_some(),
            "mask {mask}"
        );
    }

    // All rows matched. The first row still exposes 42 even though the last
    // one won with zero. A checkpoint must keep both values independently.
    let first = rt.required_knot("choose/row/z").unwrap();
    let slot = port_slot(&KnotKind::Select, "out").unwrap();
    let checkpoint = rt.snapshot();
    rt.set_port_checked(first, slot, from_count(-9)).unwrap();
    assert_eq!(rt.get_port_checked(first, slot), Ok(from_count(-9)));
    rt.restore(&checkpoint).unwrap();
    assert_eq!(rt.get_port_checked(first, slot), Ok(from_count(42)));
    let output = rt.required_knot("value-out").unwrap();
    assert_eq!(
        rt.get_port_checked(output, wyrd::PortSlot::new(0)),
        Ok(ZERO)
    );
}

#[test]
fn last_reads_threshold_crossings_from_the_current_pass() {
    let weave = Weave::compose("crossings", |c| {
        let level = c.count_input("level")?;
        let edge = c.threshold("edge", &level, from_count(2), ZERO, false)?;
        let up = c.bool_input("up")?;
        let down = c.bool_input("down")?;
        let mute = c.bool_input("mute")?;
        let off = c.bool_constant("off", false)?;
        let notify = c.last(
            "notify",
            &off,
            &[
                ("rise", &up, &edge.crossed_up),
                ("fall", &down, &edge.crossed_down),
                ("silent", &mute, &off),
            ],
        )?;
        c.signal_out("notify-out", "notify", &notify.out)
    })
    .unwrap();
    let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
    for (tick, (level, down, expected)) in [(2, ZERO, true), (2, ZERO, false), (1, ONE, true)]
        .into_iter()
        .enumerate()
    {
        rt.begin_frame(HostTime { tick: tick as u64 });
        for (name, value) in [("level", from_count(level)), ("up", ONE), ("down", down)] {
            let id = rt.sense_id(name).unwrap();
            rt.port_writer().set_sense(id, value).unwrap();
        }
        rt.loom();
        assert_eq!(signal_out_truthy(&rt, "notify"), expected, "tick {tick}");
    }
}

#[test]
fn last_from_maps_borrowed_terms_and_shares_the_named_pair() {
    enum Term {
        A,
        B,
        C,
    }
    let rows: &[(&str, &[Term], i32)] = &[
        ("pair", &[Term::A, Term::B], 9),
        ("extended", &[Term::A, Term::B, Term::C], -3),
    ];
    let weave = Weave::compose("mapped", |c| {
        let fallback = c.count_constant("default", 12)?;
        let a = c.bool_input("a")?;
        let b = c.bool_constant("b", true)?;
        let third = c.bool_input("third")?;
        let result = c.last_from("table", &fallback, rows, |term| match term {
            Term::A => &a,
            Term::B => &b,
            Term::C => &third,
        })?;
        c.signal_out("value-out", "value", &result.out)?;
        c.signal_out("matched-out", "matched", &result.matched)
    })
    .unwrap();
    assert_eq!(
        weave
            .knots()
            .iter()
            .filter(|k| k.kind == KnotKind::and2())
            .count(),
        2
    );
    for id in [
        "table/condition/pair",
        "table/value/extended",
        "table/row/extended",
    ] {
        assert!(weave.knots().iter().any(|k| k.id == id));
    }
    let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
    let a = rt.sense_id("a").unwrap();
    let third = rt.sense_id("third").unwrap();
    for (tick, first, last, expected) in [(0, ZERO, ONE, 12), (1, ONE, ZERO, 9), (2, ONE, ONE, -3)]
    {
        rt.begin_frame(HostTime { tick });
        rt.port_writer().set_sense(a, first).unwrap();
        rt.port_writer().set_sense(third, last).unwrap();
        rt.loom();
        assert_eq!(signal_out_value(&rt, "value"), from_count(expected));
        assert_eq!(signal_out_truthy(&rt, "matched"), first == ONE);
    }
}

#[test]
fn last_keeps_duplicate_label_diagnostics_across_groups() {
    let error = Weave::compose("duplicate-row", |c| {
        let bit = c.bool_input("bit")?;
        c.last(
            "choose",
            &bit,
            &[
                ("a", &bit, &bit),
                ("b", &bit, &bit),
                ("c", &bit, &bit),
                ("a", &bit, &bit),
            ],
        )?;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(
        error,
        ComposeError::Build(BuildError::DuplicateKnotId {
            knot_id: "choose/row/a".into()
        })
    );
}

#[test]
fn grouped_last_fits_the_default_budget_with_sixty_three_rows() {
    let weave = Weave::compose("many", |c| {
        let fallback = c.count_constant("default", -1)?;
        let mut inputs = Vec::new();
        for i in 0..63 {
            inputs.push((
                i.to_string(),
                c.bool_constant(format!("bit-{i}"), i <= 32)?,
                c.count_constant(format!("value-{i}"), i)?,
            ));
        }
        let rows: Vec<_> = inputs
            .iter()
            .map(|(label, bit, value)| (label.as_str(), bit, value))
            .collect();
        let result = c.last("many", &fallback, &rows)?;
        c.signal_out("value-out", "value", &result.out)?;
        c.signal_out("matched-out", "matched", &result.matched)
    })
    .unwrap();

    // Three levels of four: one select per row, 16 + 4 + 1 ORs, and
    // at most three selects per level on the way to the output.
    assert_eq!(weave.knots().len(), 127 + 63 + 21 + 2);
    assert_eq!(weave.threads().len(), 3 * 63 + 63 + 16 + 4 + 2);
    validate(
        &weave,
        &Budget {
            max_chain_depth: 10,
            ..Budget::default()
        },
    )
    .unwrap();
    let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
    rt.begin_frame(HostTime { tick: 0 });
    rt.loom();
    assert_eq!(signal_out_value(&rt, "value"), from_count(32));
    assert!(signal_out_truthy(&rt, "matched"));
}

/// Compare a plain scan to choices spanning multiple mask words and both
/// sides of the scan size limit. The first fact comes from a latch.
#[test]
fn wide_choices_match_a_plain_scan() {
    for count in [3, 40, 70, 130, 512, 513] {
        let labels: Vec<String> = (0..count).map(|i| format!("r{i}")).collect();
        let weave = Weave::compose("wide", |c| {
            let fallback = c.count_constant("default", -1)?;
            let mut facts = Vec::new();
            for i in 0..count {
                facts.push(c.bool_input(format!("fact-{i}"))?);
            }
            let mut inputs = Vec::new();
            let unset = c.not("unset", &facts[0])?;
            let (set, reset) = (Some(&facts[0]), Some(&unset));
            facts[0] = c.flag("latch", FlagPriority::SetWins, set, reset, None)?;
            for i in 0..count {
                let pair = [&facts[i], &facts[(i + 1) % count]];
                inputs.push((
                    match i % 5 {
                        0 => c.any(&format!("any-{i}"), &pair)?,
                        1 => {
                            let both = c.and(format!("both-{i}"), pair[0], pair[1])?;
                            c.and(format!("again-{i}"), &both, pair[0])?
                        }
                        _ => c.all(&format!("all-{i}"), &pair)?,
                    },
                    c.count_constant(format!("value-{i}"), i as i32)?,
                ));
            }
            let rows: Vec<_> = labels
                .iter()
                .zip(&inputs)
                .map(|(label, (condition, value))| (label.as_str(), condition, value))
                .collect();
            let result = c.last("choose", &fallback, &rows)?;
            c.signal_out("value-out", "value", &result.out)?;
            c.signal_out("matched-out", "matched", &result.matched)
        })
        .unwrap();
        let opts = BindOpts {
            budget: Budget {
                max_knots: u16::MAX,
                max_threads: u16::MAX,
                max_fan_out: u16::MAX,
                max_chain_depth: u16::MAX,
                ..Budget::default()
            },
            ..BindOpts::default()
        };
        let mut rt = Runtime::bind(weave, opts).unwrap();
        let senses: Vec<_> = (0..count)
            .map(|i| rt.sense_id(&format!("fact-{i}")).unwrap())
            .collect();
        let out = port_slot(&KnotKind::Select, "out").unwrap();
        // After the dense frames, move a single adjacent pair across the table
        // so a stale match from a later row would change the winner.
        let mut noise = 0x9e37_79b9_u32;
        for frame in 0..40 {
            let facts: Vec<bool> = (0..count)
                .map(|i| {
                    noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    if frame < 20 {
                        noise >> 28 < frame
                    } else {
                        i == (frame as usize * 31) % count || i == (frame as usize * 31 + 1) % count
                    }
                })
                .collect();
            rt.begin_frame(HostTime {
                tick: u64::from(frame),
            });
            for (&sense, &fact) in senses.iter().zip(&facts) {
                let value = if fact { ONE } else { ZERO };
                rt.port_writer().set_sense(sense, value).unwrap();
            }
            rt.loom();
            let holds = |i: usize| {
                let (a, b) = (facts[i], facts[(i + 1) % count]);
                if i % 5 == 0 {
                    a || b
                } else {
                    a && b
                }
            };
            let last = (0..count).rev().find(|&i| holds(i));
            let expected = last.map_or(-1, |i| i as i32);
            assert_eq!(
                signal_out_value(&rt, "value"),
                from_count(expected),
                "{count} rows, frame {frame}"
            );
            assert_eq!(signal_out_truthy(&rt, "matched"), last.is_some());
            // The fallback occupies the first slot of the first group of four.
            // Later groups start with a row value even when that row doesn't match.
            if frame % 8 == 0 {
                for i in (0..count).filter(|i| (i + 1) % 4 != 0) {
                    let start = (i + 1) / 4 * 4;
                    let inside = (start..=i).rev().find(|&row| holds(row));
                    let row = inside.map_or(start as i32 - 1, |row| row as i32);
                    let knot = rt.knot_id(&format!("choose/row/{}", labels[i])).unwrap();
                    assert_eq!(
                        rt.get_port_checked(knot, out),
                        Ok(from_count(row)),
                        "{count} rows, frame {frame}, row {i}"
                    );
                }
            }
        }
    }
}
