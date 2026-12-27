//! Count allocations on the calling thread after runtime buffers have warmed up.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use wyrd::SignalDomain;
use wyrd::Weave;
use wyrd::{BindOpts, Runtime};
use wyrd::{CalcOp, HostTime, KnotKind, PortSlot, Signal, ONE, ZERO};

thread_local!(static ALLOCATIONS: Cell<usize> = const { Cell::new(0) });

struct Counting;

// SAFETY: Counting only updates a thread-local Cell. Allocation and deallocation
// forward the original arguments to System.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get() + 1));
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[cfg(feature = "declarations")]
#[test]
fn live_and_checked_views_allocate_nothing_even_when_traversing_every_queue() {
    use std::hint::black_box;
    wyrd::view! {
        mod history {
            tick;
            signal(load): Count;
            any(held(*)) -> pending;
            previous(*) -> edges;
            queue(*) -> rings;
        }
    }
    let graph = wyrd::weave! {
        id: "history";
        knots {
            source = KnotKind::signal_in(SignalDomain::Count);
            echo = KnotKind::Delay { ticks: 17 };
            edge = KnotKind::change();
            output = KnotKind::signal_out("load", SignalDomain::Count);
        }
        threads { source.out -> echo.in; echo.out -> edge.in; echo.out -> output.in; }
    }
    .unwrap();
    let mut rt = Runtime::bind(graph, BindOpts::default()).unwrap();
    let input = rt.required_sense("source").unwrap();
    let output = rt.required_output("load").unwrap();
    let plan = rt.compiled();
    let reader = history::bind(&plan).unwrap();
    rt.begin_frame(HostTime { tick: 0 });
    rt.loom();
    let mut save = rt.snapshot();
    let before = ALLOCATIONS.with(Cell::get);
    for tick in 1..=100 {
        rt.begin_frame(HostTime { tick });
        rt.port_writer()
            .set_sense(input, wyrd::from_count(tick as i32))
            .unwrap();
        rt.loom();
        rt.snapshot_into(&mut save);
        let now = reader.read(&rt).unwrap();
        let saved = reader.read(plan.checked_state(&save).unwrap()).unwrap();
        assert_eq!(now, saved);
        assert_eq!(rt.signal(output).unwrap(), wyrd::from_count(now.load));
        for (name, queue) in saved.rings.iter() {
            black_box(name);
            for value in queue.iter() {
                black_box(value);
            }
        }
        for edge in now.edges.iter() {
            black_box(edge);
        }
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[test]
fn a_warm_choice_never_allocates() {
    let weave = Weave::compose("choice", |c| {
        let fallback = c.count_constant("default", 0)?;
        let mut inputs = Vec::new();
        for i in 0..9 {
            inputs.push((
                format!("r{i}"),
                c.bool_input(format!("b{i}"))?,
                c.count_constant(format!("v{i}"), i)?,
            ));
        }
        let rows: Vec<_> = inputs
            .iter()
            .map(|(label, bit, value)| (label.as_str(), bit, value))
            .collect();
        let choice = c.last("choose", &fallback, &rows)?;
        c.signal_out("out", "out", &choice.out)?;
        let size = c.level_input("size")?;
        c.calc("area", CalcOp::Mul, &size, &size)?;
        // Nothing consumes this knot; the host reads its port instead.
        c.not("unmatched", &choice.matched).map(|_| ())
    })
    .unwrap();
    let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
    let senses: Vec<_> = (0..9)
        .map(|i| rt.sense_id(&format!("b{i}")).unwrap())
        .collect();
    let (out, unmatched) = (rt.knot_id("out").unwrap(), rt.knot_id("unmatched").unwrap());
    let size = rt.sense_id("size").unwrap();
    let mut checkpoint = rt.snapshot();

    let mut before = 0;
    for tick in 0..64u64 {
        // Warm both checkpoint layouts: f32 overflow requires full port rows.
        if tick == 2 {
            before = ALLOCATIONS.with(Cell::get);
        }
        rt.begin_frame(HostTime { tick });
        for (i, &sense) in senses.iter().enumerate() {
            let value = if tick >> (i % 6) & 1 == 1 { ONE } else { ZERO };
            rt.port_writer().set_sense(sense, value).unwrap();
        }
        let overflow = tick % 2 == 1;
        let value = if overflow { Signal::MAX } else { ONE };
        rt.port_writer().set_sense(size, value).unwrap();
        rt.loom();
        rt.get_port_checked(out, PortSlot::new(0)).unwrap();
        rt.get_port_checked(unmatched, PortSlot::new(1)).unwrap();
        rt.snapshot_into(&mut checkpoint);
        let accepted = rt.restore(&checkpoint).is_ok();
        assert_eq!(accepted, cfg!(feature = "signal-i32") || !overflow);
        rt.set_port_checked(out, PortSlot::new(0), ZERO).unwrap();
        rt.snapshot_into(&mut checkpoint);
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[cfg(feature = "serde-json")]
#[test]
fn comparing_saves_never_allocates() {
    use wyrd::{runtime_state_from_json, runtime_state_to_json, CompileOpts, CompiledWeave};
    let plan = || {
        let weave = Weave::compose("compared", |c| {
            let input = c.bool_input("input")?;
            let late = c.delay("late", 2, &input)?;
            let idle = c.not("idle", &input)?;
            let both = c.and("both", &input, &late)?;
            let steps = c.counter("steps", Some(&late), None, None)?;
            let one = c.count_constant("one", 1)?;
            let rows = [
                ("late", &late, &steps),
                ("idle", &idle, &one),
                ("both", &both, &steps),
            ];
            let choice = c.last("choose", &one, &rows)?;
            c.signal_out("output", "value", &choice.out)
        });
        CompiledWeave::compile(weave.unwrap(), CompileOpts::default()).unwrap()
    };
    let decode = |text: &str| runtime_state_from_json(text).unwrap();
    let mut rt = plan().instantiate(None).unwrap();
    for tick in 0..5 {
        rt.begin_frame(HostTime { tick });
        let input = rt.required_sense("input").unwrap();
        let value = if tick % 2 == 0 { ONE } else { ZERO };
        rt.port_writer().set_sense(input, value).unwrap();
        rt.loom();
    }
    let settled = rt.snapshot();
    let text = runtime_state_to_json(&settled).unwrap();
    let mut twin = plan().instantiate(None).unwrap();
    twin.restore(&settled).unwrap();
    let foreign = twin.snapshot();
    // Writing back the same value forces full port rows without changing the checkpoint.
    let output = twin.knot_id("output").unwrap();
    let value = twin.get_port_checked(output, PortSlot::new(0)).unwrap();
    twin.set_port_checked(output, PortSlot::new(0), value)
        .unwrap();
    let equal = [settled, foreign, twin.snapshot(), decode(&text)];

    // The input keeps no state, but a decoded save can carry an entry for it.
    let mut wire: serde_json::Value = serde_json::from_str(&text).unwrap();
    wire["counter"][0] = 7.into();
    let decoded = decode(&wire.to_string());
    rt.restore(&decoded).unwrap();
    let extra = [rt.snapshot(), decoded];

    let before = ALLOCATIONS.with(Cell::get);
    for (a, b) in equal.iter().flat_map(|a| equal.iter().map(move |b| (a, b))) {
        assert!(a == b);
    }
    for (a, b) in extra.iter().flat_map(|a| extra.iter().map(move |b| (a, b))) {
        assert!(a == b);
    }
    for (a, b) in equal.iter().flat_map(|a| extra.iter().map(move |b| (a, b))) {
        assert!(a != b && b != a);
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[test]
fn loom_steady_state_outbox_capacity_stable() {
    let mut b = Weave::builder("z").unwrap();
    let k_c = b
        .knot("c", KnotKind::constant(ONE, SignalDomain::Bool))
        .unwrap();
    let k_n = b.knot("n", KnotKind::not()).unwrap();
    let k_o = b
        .knot("o", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_c, "out").unwrap();
    let to = b.input(&k_n, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_n, "out").unwrap();
    let to = b.input(&k_o, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let mut rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();

    rt.begin_frame(HostTime { tick: 0 });
    rt.loom();
    let cap = rt.outbox_signals_capacity();
    assert!(cap >= 1, "bind reserves at least one SignalOut slot");

    for t in 1..64u64 {
        rt.begin_frame(HostTime { tick: t });
        rt.loom();
        assert_eq!(rt.outbox().signals().len(), 1);
        assert_eq!(
            rt.outbox_signals_capacity(),
            cap,
            "outbox capacity must not grow after bind"
        );
    }
}

#[test]
fn delay_ring_sized_at_bind() {
    let mut b = Weave::builder("d").unwrap();
    let k_c = b
        .knot("c", KnotKind::constant(ONE, SignalDomain::Bool))
        .unwrap();
    let k_d = b.knot("d", KnotKind::Delay { ticks: 8 }).unwrap();
    let k_o = b
        .knot("o", KnotKind::signal_out("y", SignalDomain::Bool))
        .unwrap();
    let from = b.output(&k_c, "out").unwrap();
    let to = b.input(&k_d, "in").unwrap();
    b.connect(from, to).unwrap();
    let from = b.output(&k_d, "out").unwrap();
    let to = b.input(&k_o, "in").unwrap();
    b.connect(from, to).unwrap();
    let weave = b.build().unwrap();
    let mut rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
    assert_eq!(rt.delay_buf_len(), 8);
    let dlen = rt.delay_buf_len();
    for t in 0..16u64 {
        rt.begin_frame(HostTime { tick: t });
        rt.loom();
        assert_eq!(rt.delay_buf_len(), dlen);
    }
    assert_eq!(rt.outbox().signals().len(), 1);
}
