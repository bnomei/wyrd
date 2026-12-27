//! Exercise named declarations across independent decisions, partial samples,
//! runtime replacement and checkpoint restore.

use wyrd::{from_level, pattern, weave, BindOpts, HandleError, HostTime, TimerMode};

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
            notify = KnotKind::emit_command("admit");
        }
        threads {
            enter -> hold.start;
            hold.active -> notify.trigger;
            hold.active -> open: Bool;
        }
    }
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
        Err(HandleError::ForeignRuntime { handle: "knot" })
    );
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
    let mut table = freight::bind().unwrap();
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
    let entries = table.runtime().inspect_state().entries;
    for (knot, value) in [
        ("damaged", 1.0),
        ("limit", 0.375),
        ("heat", 0.125),
        ("day", 4.0),
    ] {
        let knot = String::from(knot);
        assert!(entries.contains(&wyrd::RuntimeStateEntry::Sense { knot, value }));
    }
    assert!(table.runtime().outbox().signals().is_empty());
    (senses.damaged, senses.heat, senses.day) = (false, 0.125, 4);
    assert_eq!(table.eval(time, &senses).unwrap(), settled);
    let checkpoint = table.runtime().snapshot();
    table.runtime().inspect_checkpoint(&checkpoint).unwrap();
}
