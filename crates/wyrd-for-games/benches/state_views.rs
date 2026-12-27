//! Warm state reads on independent seven-knot lanes. Only `bind_groups` times
//! reader setup. Cycle timings are per batch; throughput counts host frames.

use divan::{black_box, counter::ItemsCount, Bencher};
use wyrd::{
    is_truthy, BindOpts, FlagPriority, HostTime, Runtime, RuntimeState, RuntimeStateEntry,
    RuntimeStateReport, SenseId, Weave, ONE, ZERO,
};

fn lanes(width: usize) -> (Runtime, Vec<SenseId>) {
    let graph = Weave::compose("lanes", |c| {
        for i in 0..width {
            let input = c.bool_input(format!("input{i}"))?;
            let delayed = c.delay(format!("delay{i}"), 4, &input)?;
            let edge = c.rising(format!("edge{i}"), &delayed)?;
            c.counter(format!("count{i}"), Some(&edge), None, Some(&input))?;
            c.flag(
                format!("ready{i}"),
                FlagPriority::ResetWins,
                Some(&edge),
                Some(&input),
                None,
            )?;
            let hold = c.pulse_hold(format!("hold{i}"), 2, &edge)?;
            c.signal_out(format!("out{i}"), format!("y{i}"), &hold)?;
        }
        Ok(())
    })
    .unwrap();
    let mut rt = Runtime::bind(graph, BindOpts::default()).unwrap();
    let inputs: Vec<_> = (0..width)
        .map(|i| rt.required_sense(&format!("input{i}")).unwrap())
        .collect();
    for tick in 0..10 {
        frame(&mut rt, &inputs, tick);
    }
    (rt, inputs)
}

fn frame(rt: &mut Runtime, inputs: &[SenseId], tick: u64) {
    rt.begin_frame(HostTime { tick });
    let mut writer = rt.port_writer();
    for (i, &id) in inputs.iter().enumerate() {
        let high = (tick + i as u64) % 5 == 0;
        writer.set_sense(id, if high { ONE } else { ZERO }).unwrap();
    }
    rt.loom();
    black_box(rt.outbox().signals());
}

wyrd::view! {
    mod gauges {
        tick;
        held(input0): Bool;
        latched(ready0);
        remaining(hold0) -> left;
        count(count0);
    }
}

// Extract the same fields in a single pass. Reports do not include output ports.
fn project(report: RuntimeStateReport) -> gauges::View {
    use RuntimeStateEntry::*;
    let mut view = gauges::View {
        tick: report.tick,
        input0: false,
        ready0: false,
        left: 0,
        count0: 0,
    };
    for entry in &report.entries {
        match entry {
            Sense { knot, value } if knot == "input0" => view.input0 = is_truthy(*value),
            Flag { knot, value } if knot == "ready0" => view.ready0 = *value,
            Timer { knot, remaining } if knot == "hold0" => view.left = *remaining,
            Counter { knot, value } if knot == "count0" => view.count0 = *value,
            _ => {}
        }
    }
    view
}

#[derive(Clone, Copy, Debug)]
enum Cycle {
    Reports,
    Views,
    ValidateOnly,
    Rollback,
}

/// Save the previous frame, sample, settle and consume outputs. Reports and views
/// read both frames; the controls just validate the save or restore and replay.
#[divan::bench(args = [Cycle::Reports, Cycle::Views, Cycle::ValidateOnly, Cycle::Rollback])]
fn cycles_100(bencher: Bencher, cycle: Cycle) {
    let (mut rt, inputs) = lanes(4);
    let plan = rt.compiled();
    let reader = gauges::bind(&plan).unwrap();
    let reports = |rt: &Runtime, save: &RuntimeState| {
        (
            project(rt.inspect_state()),
            project(rt.inspect_checkpoint(save).unwrap()),
        )
    };
    let views = |rt: &Runtime, save: &RuntimeState| {
        (
            reader.read(rt).unwrap(),
            reader.read(plan.checked_state(save).unwrap()).unwrap(),
        )
    };
    let mut save = rt.snapshot();
    for tick in 10..15 {
        rt.snapshot_into(&mut save);
        frame(&mut rt, &inputs, tick);
        assert_eq!(reports(&rt, &save), views(&rt, &save));
    }

    let mut expected = save.clone();
    let mut replay = save.clone();
    let mut tick = 15;
    bencher.counter(ItemsCount::new(100u64)).bench_local(|| {
        for _ in 0..100 {
            rt.snapshot_into(&mut save);
            frame(&mut rt, &inputs, tick);
            match cycle {
                Cycle::Reports => {
                    black_box(reports(&rt, &save));
                }
                Cycle::Views => {
                    black_box(views(&rt, &save));
                }
                Cycle::ValidateOnly => {
                    black_box(plan.checked_state(&save).unwrap());
                }
                Cycle::Rollback => {
                    rt.snapshot_into(&mut expected);
                    rt.restore(&save).unwrap();
                    frame(&mut rt, &inputs, tick);
                    rt.snapshot_into(&mut replay);
                    assert_eq!(black_box(&replay), &expected);
                }
            }
            tick += 1;
        }
    });
}

#[divan::bench]
fn validate_only(bencher: Bencher) {
    let (rt, _) = lanes(4);
    let plan = rt.compiled();
    let save = rt.snapshot();
    bencher.bench_local(|| black_box(plan.checked_state(black_box(&save)).unwrap()));
}

wyrd::view! {
    mod groups {
        any(held(*)) -> active;
        any(previous(*)) -> changed;
        min(count(*)) -> lowest;
        previous(*) -> edges;
        queue(*) -> queues;
    }
}

#[divan::bench(args = [1, 4, 16, 32])]
fn bind_groups(bencher: Bencher, width: usize) {
    let plan = lanes(width).0.compiled();
    bencher.bench_local(|| groups::bind(black_box(&plan)).unwrap());
}

#[divan::bench(args = [1, 4, 16, 32])]
fn read_groups(bencher: Bencher, width: usize) {
    let (rt, _) = lanes(width);
    let reader = groups::bind(&rt.compiled()).unwrap();
    let probe = reader.read(&rt).unwrap();
    assert_eq!(probe.edges.len(), width);
    assert_eq!(probe.queues.len(), width);
    bencher.bench_local(|| {
        let view = reader.read(black_box(&rt)).unwrap();
        let edges = view.edges.iter().filter(|(_, v)| is_truthy(*v)).count();
        let pending: usize = view
            .queues
            .iter()
            .map(|(_, q)| q.iter().filter(|&v| is_truthy(v)).count())
            .sum();
        black_box((view.active, view.changed, view.lowest, edges, pending));
    });
}

wyrd::view! { mod output { signal(_) -> open: Bool; } }

#[derive(Clone, Copy, Debug)]
enum Lookup {
    Scan,
    Handle,
    View,
}

/// One Boolean lookup at the middle of a single settle's outbox. Resolve the
/// path ID, direct handle and dynamic view name before timing any of them.
#[divan::bench(consts = [1, 2, 4, 8, 16, 32], args = [Lookup::Scan, Lookup::Handle, Lookup::View])]
fn output_read<const WIDTH: usize>(bencher: Bencher, lookup: Lookup) {
    let (rt, _) = lanes(WIDTH);
    let id = rt.outbox().signals()[WIDTH / 2].path;
    let path = rt.path_name(id).unwrap();
    let handle = rt.required_output(path).unwrap();
    let reader = output::bind(&rt.compiled(), output::Names { open: path }).unwrap();
    let scan = |rt: &Runtime| {
        let outbox = rt.outbox();
        let sample = outbox.signals().iter().find(|s| s.path == id).unwrap();
        is_truthy(sample.value)
    };
    let direct = |rt: &Runtime| is_truthy(rt.signal(handle).unwrap());
    let view = |rt: &Runtime| reader.read(rt).unwrap().open;
    assert_eq!(scan(&rt), direct(&rt));
    assert_eq!(scan(&rt), view(&rt));
    match lookup {
        Lookup::Scan => bencher.bench_local(|| black_box(scan(black_box(&rt)))),
        Lookup::Handle => bencher.bench_local(|| black_box(direct(black_box(&rt)))),
        Lookup::View => bencher.bench_local(|| black_box(view(black_box(&rt)))),
    }
}

fn main() {
    divan::main();
}
