//! Exercise named declarations as a host: reuse a binding for independent
//! same-tick decisions, then check persistent state across frames and restore.

use wyrd::{from_level, pattern, weave, BindOpts, HostTime, TimerMode};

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
            heat: Level;
            day, due: Count;
        }
        knots {
            out = last {
                !damaged => heat;
            } else 0.5;
            choice = last from FREIGHT {
                Fact::Ready   => loaded && day <= due;
                Fact::Cold    => heat < 0.25;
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
    for (day, heat, damaged, expected) in [
        (5, 0.125, true, -5),
        (5, 0.25, true, 15),
        (4, 0.125, false, 38),
        (6, 0.125, false, -1),
    ] {
        let heat = from_level(heat);
        let out = table
            .eval(
                HostTime { tick: 1 },
                &freight::Senses {
                    loaded: true,
                    damaged,
                    day,
                    due: 5,
                    heat,
                },
            )
            .unwrap();
        let fallback = if damaged { from_level(0.5) } else { heat };
        assert_eq!((out.bid, out.fallback), (expected, fallback));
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
