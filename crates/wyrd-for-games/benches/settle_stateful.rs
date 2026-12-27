//! Stateful benchmarks reuse one runtime across iterations. Throughput counts
//! looms, not complete input cycles, random draws or emitted commands.

#[path = "common.rs"]
mod common;

use common::{chain_delays, delay_chain, emit_storm, random_gated, stateful_kit};
use divan::counter::ItemsCount;
use divan::{black_box, Bencher};
use wyrd::{HostTime, ONE, ZERO};

#[divan::bench(args = [1, 8, 32])]
fn settle_delay(bencher: Bencher, ticks: u16) {
    let (_weave, mut rt) = delay_chain(ticks);
    let id = rt.sense_id("in").unwrap();
    let mut on = true;
    let mut tick = 0u64;
    // Fill and wrap the ring before timing so every sample measures steady traffic.
    for _ in 0..(usize::from(ticks) * 2 + 2) {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer()
            .set_sense(id, if on { ONE } else { ZERO })
            .unwrap();
        on = !on;
        rt.loom();
    }
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer()
            .set_sense(id, if on { ONE } else { ZERO })
            .unwrap();
        on = !on;
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

/// Vary the number of rings while keeping each delay at four ticks.
#[divan::bench(args = [8, 32])]
fn settle_delay_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_delays(n, 4);
    let id = rt.sense_id("in").unwrap();
    let mut on = true;
    let mut tick = 0u64;
    // Flush the complete delay path before timing so calibration starts steady.
    for _ in 0..(n * 4 + 2) {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer()
            .set_sense(id, if on { ONE } else { ZERO })
            .unwrap();
        on = !on;
        rt.loom();
    }
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer()
            .set_sense(id, if on { ONE } else { ZERO })
            .unwrap();
        on = !on;
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

/// Both looms are timed. The low gate holds the previous sample; only the
/// rising edge on the second loom draws a new value.
#[divan::bench]
fn settle_random_gated(bencher: Bencher) {
    let (_weave, mut rt) = random_gated();
    let g = rt.sense_id("g").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(2u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(g, ZERO).unwrap();
        rt.loom();

        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(g, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

/// The seven-loom cycle returns the flag, timers and counter to idle.
#[divan::bench]
fn settle_stateful_kit_cycle(bencher: Bencher) {
    let (_weave, mut rt) = stateful_kit();
    let start = rt.sense_id("start").unwrap();
    let feed = rt.sense_id("feed").unwrap();
    let reset = rt.sense_id("reset").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(7u64)).bench_local(|| {
        for (sv, fv, rv) in [
            (ZERO, ZERO, ONE),
            (ONE, ZERO, ZERO),
            (ONE, ONE, ZERO),
            (ZERO, ONE, ZERO),
            (ZERO, ZERO, ZERO),
            (ZERO, ZERO, ZERO),
            (ZERO, ZERO, ONE),
        ] {
            rt.begin_frame(HostTime { tick });
            tick = tick.wrapping_add(1);
            {
                let mut w = rt.port_writer();
                w.set_sense(start, sv).unwrap();
                w.set_sense(feed, fv).unwrap();
                w.set_sense(reset, rv).unwrap();
            }
            rt.loom();
            black_box(rt.outbox().signals());
        }
    });
}

/// Time both the low gate that rearms the triggers and the rising edge that
/// emits all `n` commands together.
#[divan::bench(args = [8, 32])]
fn settle_emit_storm(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = emit_storm(n);
    let g = rt.sense_id("g").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(2u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(g, ZERO).unwrap();
        rt.loom();

        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(g, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().emits());
    });
}

fn main() {
    divan::main();
}
