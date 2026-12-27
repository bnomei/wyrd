//! Exercise named declarations across independent decisions, partial samples,
//! runtime replacement and checkpoint restore.

use wyrd::{
    from_level, pattern, view, weave, BindOpts, HandleError, HostTime, TimerMode, ViewError,
};

pattern! {
    pub mod range {
        id: "range";
        senses {
            fuel, distance: Count;
            staffed: Bool;
        }
        knots {
            spare = fuel - distance * 2;
            ready = staffed && spare >= 0;
        }
        exports {
            ready -> ready: Bool;
            spare -> spare: Count;
        }
    }
}

weave! {
    pub mod dispatch {
        id: "harbor.dispatch";
        senses {
            crew, backup, storm, closed: Bool;
            fuel, distance, tide, standing: Count;
        }
        patterns {
            direct = range { fuel, distance, staffed: crew };
            detour = range { fuel, distance: distance + 2, staffed: backup };
        }
        knots {
            urgent = any(storm, tide <= 1);
            margin = if urgent { direct.spare * 3 } else { direct.spare - 7 };
            offer = last {
                normal: direct.ready                  => margin;
                rescue: direct.ready && urgent        => 48;
                divert: all(detour.ready, urgent)     => 13;
                cancel: closed                        => 0;
            } else 0;
            take = offer.matched && offer.out > standing;
        }
        threads {
            offer.out     -> bid: Count;
            offer.matched -> considered: Bool;
            take          -> replace: Bool;
        }
    }
}

#[test]
fn each_offer_is_independent_even_within_one_tick() {
    let mut director = dispatch::bind().unwrap();
    let mut senses = dispatch::Senses {
        crew: true,
        backup: false,
        storm: false,
        closed: false,
        fuel: 10,
        distance: 3,
        tide: 2,
        standing: -4,
    };
    let mut evaluate = |s: &dispatch::Senses| {
        let result = director.eval(HostTime { tick: 77 }, s).unwrap();
        (result.bid, result.considered, result.replace)
    };
    assert_eq!(evaluate(&senses), (-3, true, true));
    senses.tide = 1;
    assert_eq!(evaluate(&senses), (48, true, true));
    senses.backup = true;
    senses.standing = 13;
    assert_eq!(evaluate(&senses), (13, true, false));
    senses.closed = true;
    assert_eq!(evaluate(&senses), (0, true, false));
    senses.closed = false;
    senses.fuel = 5;
    assert_eq!(evaluate(&senses), (0, false, false));
    senses.fuel = 10;
    assert_eq!(evaluate(&senses), (13, true, false));

    let graph = dispatch::weave().unwrap();
    assert!(graph.knots().iter().any(|k| k.id == "direct/spare"));
    assert!(graph.knots().iter().any(|k| k.id.contains("divert")));
    let mut opts = BindOpts::default();
    opts.budget.max_chain_depth = 2;
    assert!(dispatch::bind_with(opts).is_err());
}

weave! {
    mod market {
        id: "market";
        senses {
            stock, held, price, days, delay: Count;
            insured: Bool;
        }
        knots {
            units = stock - held;
            proceeds = units * price;
            clearance = if days == 1 { proceeds / 2 } else if days != 0 { proceeds } else { -units };
            late = (days < delay || days == 0) && !insured;
            score = last {
                units > 0 => clearance;
                late => -2147483648;
            } else 0;
            active = score.matched && late != true;
        }
        threads {
            active.out -> open: Bool;
            score.out -> net: Count;
        }
    }
}

#[test]
fn deadline_discount_and_losses_use_whole_counts() {
    let mut planner = market::bind().unwrap();
    for (days, insured, net, open) in [
        (2, false, 15, true),
        (1, true, 7, true),
        (0, true, -3, true),
        (1, false, i32::MIN, false),
        (2, false, 15, true),
    ] {
        let result = planner
            .eval(
                HostTime { tick: 6 },
                &market::Senses {
                    stock: 5,
                    held: 2,
                    price: 5,
                    days,
                    delay: 2,
                    insured,
                },
            )
            .unwrap();
        assert_eq!((result.net, result.open), (net, open));
    }
}

#[derive(Clone, Copy)]
enum Fact {
    Ready,
    Cold,
    Fragile,
}

const FREIGHT: &[(&str, &[Fact], i32)] = &[
    ("ship", &[Fact::Ready], 15),
    ("chill", &[Fact::Ready, Fact::Cold], 38),
    ("hold", &[Fact::Ready, Fact::Cold, Fact::Fragile], -5),
];

weave! {
    mod freight {
        id: "freight";
        senses {
            loaded, damaged: Bool;
            limit, heat: Level;
            day, due: Count;
        }
        knots {
            out = last {
                !damaged && heat < 1.0 => heat;
            } else 0.5;
            choice = last from FREIGHT {
                Fact::Ready   => loaded && day <= due;
                Fact::Cold    => heat < limit;
                Fact::Fragile => damaged;
            } else -1;
        }
        threads {
            choice.out -> bid: Count;
            out.out -> fallback: Level;
        }
    }
}

#[test]
fn mapped_tables_compare_typed_facts_and_preserve_signed_values() {
    let mut table = freight::bind().unwrap();
    for (day, heat, damaged, bid, fallback) in [
        (5, 0.125, true, -5, 0.5),
        (5, 0.25, true, 15, 0.5),
        (4, 0.125, false, 38, 0.125),
        (6, 0.125, false, -1, 0.125),
        (5, 0.875, false, 15, 0.875),
        (5, 1.0, false, 15, 0.5),
    ] {
        let out = table
            .eval(
                HostTime { tick: 1 },
                &freight::Senses {
                    loaded: true,
                    damaged,
                    day,
                    due: 5,
                    limit: from_level(0.25),
                    heat: from_level(heat),
                },
            )
            .unwrap();
        assert_eq!((out.bid, out.fallback), (bid, from_level(fallback)));
    }
}

weave! {
    mod lock {
        id: "canal.lock";
        mode: persistent;
        senses { requested, blocked: Bool; }
        knots {
            enter = requested && !blocked;
            hold = KnotKind::timer(TimerMode::PulseHold, 2);
            cycles = KnotKind::counter();
            notify = KnotKind::emit_command("admit");
        }
        threads {
            enter -> hold.start;
            hold.active -> cycles.inc;
            hold.active -> notify.trigger;
            hold.active -> open: Bool;
        }
        view {
            tick;
            held(requested);
            remaining(hold) -> left;
            count(cycles);
            signal(open);
        }
    }
}

view! {
    mod station {
        tick;
        held(requested): Bool;
        signal(_) -> ready: Bool;
    }
}

view! {
    mod progress {
        remaining("hold") -> left;
        count(cycles);
        signal(open): Bool;
    }
}

#[test]
fn readers_share_a_plan_and_a_checked_save_but_never_advance_state() {
    fn shareable<T: Send + Sync>() {}
    fn exact<T: Eq>() {}
    shareable::<station::Reader>();
    exact::<lock::View>();
    exact::<lock::Senses>();
    exact::<lock::Signals>();
    let mut gate = lock::bind().unwrap();
    let plan = gate.runtime().compiled();
    let meter = station::bind(
        &plan,
        station::Names {
            ready: &String::from("open"),
        },
    )
    .unwrap();
    let progress = progress::bind(&plan.clone()).unwrap();
    let mut sibling = plan.instantiate(None).unwrap();
    assert!(!meter.read(&sibling).unwrap().ready);
    let mut senses = lock::Senses {
        requested: true,
        blocked: false,
    };
    gate.sample(HostTime { tick: 7 }, &senses).unwrap();
    assert_eq!(
        gate.view().unwrap(),
        lock::View {
            tick: 7,
            requested: true,
            left: 0,
            cycles: 0,
            open: false,
        }
    );
    let invalid = gate.view_at(&gate.runtime().snapshot()).unwrap_err();
    assert!(matches!(
        invalid,
        ViewError::InvalidCheckpoint(wyrd::RestoreError::InvalidPhase { .. })
    ));
    assert!(invalid.to_string().contains("checkpoint"));
    #[cfg(feature = "std")]
    assert!(std::error::Error::source(&invalid)
        .unwrap()
        .is::<wyrd::RestoreError>());
    gate.loom();
    let first = gate.view().unwrap();
    assert_eq!((first.open, first.left, first.cycles), (true, 1, 1));
    assert_eq!(gate.runtime().outbox().emits().len(), 1);
    let save = gate.runtime().snapshot();
    sibling.restore(&save).unwrap();
    assert!(sibling.outbox().signals().is_empty());
    let checked = plan.checked_state(&save).unwrap();
    assert_eq!(
        meter.read(checked).unwrap(),
        station::View {
            tick: 7,
            requested: true,
            ready: true
        }
    );
    assert_eq!(progress.read(checked), progress.read(&sibling));
    assert_eq!(meter.read(&sibling), meter.read(gate.runtime()));
    assert_eq!(sibling.snapshot(), save);

    senses.requested = false;
    gate.sample(HostTime { tick: 8 }, &senses).unwrap();
    gate.loom();
    let last = gate.view().unwrap();
    assert_eq!(
        (last.tick, last.requested, last.left, last.open),
        (8, false, 0, true)
    );
    assert_eq!(gate.view_at(&save).unwrap(), first);
    gate.loom();
    assert!(!gate.view().unwrap().open);
    assert_eq!(gate.runtime().outbox().signals().len(), 2);

    let other = lock::bind().unwrap();
    let foreign = other.runtime().compiled();
    assert_eq!(plan.fingerprint(), foreign.fingerprint());
    assert_eq!(meter.read(other.runtime()), Err(ViewError::ForeignPlan));
    assert_eq!(
        meter.read(foreign.checked_state(&save).unwrap()),
        Err(ViewError::ForeignPlan)
    );
    assert_eq!(other.view_at(&save).unwrap(), first);
}

weave! {
    mod monitor {
        id: "monitor";
        mode: persistent;
        senses { idle: Bool; flow: Count; }
        knots {
            boot = KnotKind::OnStart;
            ready = KnotKind::flag(wyrd::FlagPriority::SetWins, false);
            draw = KnotKind::random(false, wyrd::SignalDomain::Level);
            z_edge = KnotKind::change();
            a_edge = KnotKind::rising_from_zero();
            z_ring = KnotKind::Delay { ticks: 2 };
            a_ring = KnotKind::Delay { ticks: 3 };
            direct = KnotKind::Delay { ticks: 0 };
            high = KnotKind::counter();
            low = KnotKind::counter();
            shadow = KnotKind::signal_out("pulse", wyrd::SignalDomain::Bool);
        }
        threads {
            boot.out -> ready.set;
            boot.out -> low.dec;
            flow -> z_edge.in;
            idle -> a_edge.in;
            flow -> z_ring.in;
            flow -> a_ring.in;
            flow -> direct.in;
            idle -> shadow.in;
            boot.out -> pulse: Bool;
            draw.out -> level: Level;
            flow -> rate: Count;
        }
        view {
            completed(boot);
            latched(ready);
            last_sample(draw);
            signal(level);
            held(flow);
            signal(rate);
            previous(z_edge) -> prior;
            signal(pulse);
            sink(shadow): Bool;
            queue(a_ring) -> recent;
        }
    }
}

view! {
    mod audit {
        any(held(*)) -> active;
        any(previous(*)) -> changed;
        min(count(*)) -> lowest;
        previous(*) -> edges;
        queue(*) -> queues;
    }
}

#[test]
fn borrowed_traces_keep_logical_order_and_distinguish_memory_from_levels() {
    use wyrd::{from_count, ZERO};
    #[cfg(feature = "signal-i32")]
    {
        fn exact<T: Eq>() {}
        exact::<audit::View<'_>>();
        exact::<monitor::View<'_>>();
        exact::<freight::Senses>();
        exact::<freight::Signals>();
    }
    let mut graph = monitor::bind().unwrap();
    let plan = graph.runtime().compiled();
    let trace = audit::bind(&plan).unwrap();
    let start = graph.view().unwrap();
    assert!(!start.boot && !start.ready && !start.pulse);
    assert_eq!(start.draw, ZERO);
    let mut history = [ZERO; 3];
    let mut previous = None;
    for (tick, flow) in [-7, 0, 2, 4, 4, 4, 4].into_iter().enumerate() {
        graph
            .sample(
                HostTime { tick: tick as u64 },
                &monitor::Senses { idle: false, flow },
            )
            .unwrap();
        let pending = trace.read(graph.runtime()).unwrap();
        assert_eq!(
            (pending.active, pending.changed),
            (flow != 0, history[2] != ZERO)
        );
        graph.loom();
        history.rotate_left(1);
        history[2] = from_count(flow);
        let save = graph.runtime().snapshot();
        let view = graph.view().unwrap();
        assert!(view.boot && view.ready && !view.shadow);
        assert_eq!(view.pulse, tick == 0);
        assert_eq!(view.draw, view.level);
        assert_eq!(
            (view.flow, view.rate, view.prior),
            (flow, flow, from_count(flow))
        );
        assert_eq!(graph.view_at(&save).unwrap(), view);
        let group = trace.read(plan.checked_state(&save).unwrap()).unwrap();
        assert_eq!(group, trace.read(graph.runtime()).unwrap());
        assert_eq!(group.lowest, Some(-1));
        assert_eq!(group.edges.len(), 2);
        assert_eq!(group.queues.len(), 3);
        if tick == 0 {
            // Traces are diagnostics for the selected knots, not a dump of the whole plan.
            let debug = format!("{group:?}");
            assert!(debug.contains("z_edge") && debug.contains("a_ring"));
            assert!(!debug.contains("shadow"));
        }
        assert!(group
            .edges
            .iter()
            .eq([("a_edge", ZERO), ("z_edge", from_count(flow))]));
        let mut rings = group.queues.iter();
        assert_eq!(rings.next(), Some(("a_ring", view.recent)));
        let (front, back) = view.recent.as_slices();
        assert_eq!(view.recent.len(), 3);
        assert!(front.iter().chain(back).copied().eq(history));
        let (name, queue) = rings.next().unwrap();
        assert_eq!(name, "direct");
        assert!(queue.is_empty());
        let (name, queue) = rings.last().unwrap();
        assert_eq!(name, "z_ring");
        assert!(queue.iter().eq(history[1..].iter().copied()));
        if tick == 6 {
            // Equal logical contents at different ring heads.
            assert_eq!(
                group,
                trace
                    .read(plan.checked_state(previous.as_ref().unwrap()).unwrap())
                    .unwrap()
            );
        }
        previous = Some(save);
    }
}

#[test]
fn counter_memory_is_exact_even_when_the_output_rounds() {
    use wyrd::{KnotKind, Runtime, RuntimePreset, RuntimePresetEntry, SignalDomain};
    view! { mod totals { count(score); signal(display): Count; } }
    let graph = weave! {
        id: "score";
        knots {
            score = KnotKind::counter();
            display = KnotKind::signal_out("display", SignalDomain::Count);
        }
        threads { score.count -> display.in; }
    }
    .unwrap();
    let mut preset = RuntimePreset::new();
    preset.push(RuntimePresetEntry::Counter {
        knot: "score".into(),
        value: 16_777_217,
    });
    let mut rt = Runtime::bind_with_preset(graph, BindOpts::default(), &preset).unwrap();
    let reader = totals::bind(&rt.compiled()).unwrap();
    rt.loom();
    let totals = reader.read(&rt).unwrap();
    assert_eq!(totals.score, 16_777_217);
    #[cfg(feature = "signal-f32")]
    assert_eq!(totals.display, 16_777_216);
    #[cfg(feature = "signal-i32")]
    assert_eq!(totals.display, 16_777_217);
}

#[test]
fn binding_rejects_ambiguous_paths_wrong_domains_and_missing_knots() {
    use wyrd::{
        __private::{Selector, ViewLayout},
        RecipeResolveError, SignalDomain,
    };
    let graph = monitor::bind().unwrap();
    let plan = graph.runtime().compiled();
    for selector in [
        Selector::Signal("pulse", SignalDomain::Bool),
        Selector::Signal("level", SignalDomain::Count),
        Selector::Held("idle", SignalDomain::Level),
        Selector::Remaining("ready"),
        Selector::Previous("low"),
    ] {
        assert!(matches!(
            ViewLayout::bind(&plan, [selector]),
            Err(RecipeResolveError::Invalid { .. })
        ));
    }
    assert!(
        matches!(progress::bind(&plan), Err(RecipeResolveError::Missing { name, .. }) if name == "hold")
    );
    let layout = ViewLayout::bind(&plan, [Selector::Count("low")]).unwrap();
    let read = layout.read(graph.runtime()).unwrap();
    assert_eq!(read.count(1), Err(ViewError::InvalidSelector));
    assert_eq!(read.latched(0), Err(ViewError::InvalidSelector));
    assert!(ViewError::InvalidSelector.to_string().contains("selector"));
    assert!(ViewError::ForeignPlan
        .to_string()
        .contains("compiled weave"));
    #[cfg(feature = "std")]
    assert!(std::error::Error::source(&ViewError::ForeignPlan).is_none());
}

#[test]
fn empty_groups_and_tick_only_reads_still_check_plan_identity() {
    view! { mod clock { tick; } }
    let make = || {
        wyrd::Runtime::bind(
            wyrd::weave! {
                id: "quiet"; knots { start = wyrd::KnotKind::OnStart; } threads {}
            }
            .unwrap(),
            BindOpts::default(),
        )
        .unwrap()
    };
    let graph = make();
    let plan = graph.compiled();
    let reader = audit::bind(&plan).unwrap();
    let empty = reader.read(&graph).unwrap();
    assert!(!empty.active && !empty.changed);
    assert_eq!(empty.lowest, None);
    assert!(empty.edges.is_empty() && empty.queues.is_empty());
    let other = make();
    assert_eq!(reader.read(&other), Err(ViewError::ForeignPlan));
    assert_eq!(
        clock::bind(&plan).unwrap().read(&other),
        Err(ViewError::ForeignPlan)
    );
}

#[test]
fn explicit_settles_own_timer_and_command_history() {
    let mut lock = lock::bind().unwrap();
    let mut step = |tick, requested, blocked| {
        lock.sample(HostTime { tick }, &lock::Senses { requested, blocked })
            .unwrap();
        lock.loom();
        (
            lock.signals().unwrap().open,
            lock.runtime().outbox().emits().len(),
        )
    };
    assert_eq!(step(0, true, true), (false, 0));
    assert_eq!(step(1, true, false), (true, 1));
    assert_eq!(step(2, false, false), (true, 0));
    assert_eq!(step(3, false, false), (false, 0));
    assert_eq!(step(4, true, false), (true, 1));

    let checkpoint = lock.runtime().snapshot();
    let mut resumed = lock::bind().unwrap();
    resumed.runtime_mut().restore(&checkpoint).unwrap();
    let idle = lock::Senses {
        requested: false,
        blocked: false,
    };
    for (tick, expected) in [(5, true), (6, false)] {
        resumed.sample(HostTime { tick }, &idle).unwrap();
        resumed.loom();
        assert_eq!(resumed.signals().unwrap().open, expected);
        assert!(resumed.runtime().outbox().emits().is_empty());
    }
}

#[test]
fn a_replaced_runtime_rejects_the_binding_and_keeps_its_own_senses() {
    let mut lock = lock::bind().unwrap();
    assert!(!lock.signals().unwrap().open, "readable before any settle");
    let request = lock::Senses {
        requested: true,
        blocked: false,
    };
    lock.sample(HostTime { tick: 1 }, &request).unwrap();
    lock.loom();
    let checkpoint = lock.runtime().snapshot();

    // The replacement has the same graph, but its handles have another owner.
    let graph = lock::weave().unwrap();
    *lock.runtime_mut() = wyrd::Runtime::bind(graph, BindOpts::default()).unwrap();
    lock.loom();
    lock.runtime_mut().restore(&checkpoint).unwrap();
    lock.runtime_mut().loom();
    let idle = lock::Senses {
        requested: false,
        blocked: false,
    };
    assert_eq!(
        lock.sample(HostTime { tick: 9 }, &idle),
        Err(HandleError::ForeignRuntime { handle: "sense" })
    );
    assert_eq!(
        lock.signals(),
        Err(HandleError::ForeignRuntime { handle: "output" })
    );
    assert_eq!(lock.view(), Err(ViewError::ForeignPlan));
    let report = lock.runtime().inspect_state();
    assert_eq!(
        report.tick, 9,
        "the frame starts before the senses are checked"
    );
    let requested = wyrd::RuntimeStateEntry::Sense {
        knot: "requested".into(),
        value: wyrd::ONE,
    };
    assert!(report.entries.contains(&requested));
}

#[test]
fn typed_sense_blocks_require_consecutive_inputs_of_the_declared_domain() {
    use wyrd::{
        __private::{Evaluation, SenseBlock},
        Bool, Count, RecipeResolveError,
    };

    let table = freight::bind().unwrap();
    let rt = table.runtime();
    for names in [
        ["damaged", "loaded"],
        ["loaded", "loaded"],
        ["damaged", "heat"],
    ] {
        assert!(matches!(
            SenseBlock::<Bool, 0, 2>::resolve(rt, names),
            Err(RecipeResolveError::Invalid { .. })
        ));
    }
    assert!(SenseBlock::<Count, 0, 1>::resolve(rt, ["loaded"]).is_err());
    assert!(SenseBlock::<Count, 99, 0>::resolve(rt, []).is_err());
    // A short row would leave the last sense at its previous settled value.
    assert!(Evaluation::<5, 0>::resolve(rt, []).is_err());
    assert!(Evaluation::<99, 0>::resolve(rt, []).is_err());
    assert!(Evaluation::<6, 1>::resolve(rt, ["loaded"]).is_err());
    let days = SenseBlock::<Count, 4, 2>::resolve(rt, ["day", "due"]).unwrap();
    let mut other = wyrd::Runtime::bind(freight::weave().unwrap(), BindOpts::default()).unwrap();
    let loaded = other.sense_id("loaded").unwrap();
    let sample = Evaluation::<6, 0>::resolve(&other, []).unwrap();
    other.begin_frame(HostTime { tick: 1 });
    assert_eq!(
        sample.run(&mut other, |writer| {
            writer.set_sense(loaded, wyrd::ONE)?;
            days.write(writer, [3, 7])
        }),
        Err(HandleError::ForeignRuntime { handle: "sense" })
    );
    assert!(other.outbox().signals().is_empty());
    assert!(other
        .inspect_state()
        .entries
        .contains(&wyrd::RuntimeStateEntry::Sense {
            knot: "loaded".into(),
            value: wyrd::ONE,
        }));
    let eval = Evaluation::<6, 0>::resolve(rt, []).unwrap();
    assert_eq!(
        eval.run(&mut other, |_| Ok(())),
        Err(HandleError::ForeignRuntime { handle: "knot" })
    );
}

#[cfg(feature = "signal-f32")]
#[test]
fn a_rejected_level_keeps_earlier_writes_and_does_not_settle() {
    view! {
        mod sample {
            held(damaged): Bool;
            held(limit): Level;
            held(heat): Level;
            held(day): Count;
            signal(bid): Count;
        }
    }
    let mut table = freight::bind().unwrap();
    let reader = sample::bind(&table.runtime().compiled()).unwrap();
    let mut senses = freight::Senses {
        loaded: true,
        damaged: false,
        limit: 0.25,
        heat: 0.125,
        day: 4,
        due: 5,
    };
    let time = HostTime { tick: 1 };
    let settled = table.eval(time, &senses).unwrap();
    senses.limit = 0.375;
    (senses.damaged, senses.heat, senses.day) = (true, f32::NAN, 8);
    let error = table.eval(time, &senses).unwrap_err();
    assert_eq!(
        error,
        HandleError::DomainValue {
            sense: table.runtime().sense_id("heat").unwrap(),
            domain: wyrd::SignalDomain::Level,
        }
    );
    assert_eq!(
        reader.read(table.runtime()).unwrap(),
        sample::View {
            damaged: true,
            limit: 0.375,
            heat: 0.125,
            day: 4,
            bid: settled.bid,
        }
    );
    assert!(table.runtime().outbox().signals().is_empty());
    (senses.damaged, senses.heat, senses.day) = (false, 0.125, 4);
    assert_eq!(table.eval(time, &senses).unwrap(), settled);
    let checkpoint = table.runtime().snapshot();
    table.runtime().inspect_checkpoint(&checkpoint).unwrap();
}
