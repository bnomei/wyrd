//! Compare graph shapes and input ranges over a full frame, from `begin_frame`
//! through the outbox read. No benchmark times a single loom phase in isolation.
//!
//! For a longer run:
//!   cargo bench -p wyrd-for-games --bench settle_iso -- --sample-count 300 --min-time 1

#[path = "common.rs"]
mod common;

#[cfg(feature = "signal-i32")]
use common::chain_map_ranges;
use common::{
    chain_calc_div, chain_clamp_neg, chain_compare, chain_delays, chain_digitize, chain_map,
    chain_not, chain_sqrt, fanout_nots,
};
use divan::counter::ItemsCount;
use divan::{black_box, Bencher};
use wyrd::{from_count, HostTime, ONE};
#[cfg(feature = "signal-i32")]
use wyrd::{SignalDomain, ZERO};

#[divan::bench(args = [64, 128])]
fn iso_struct_not_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_not(n);
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

/// Unlike the serial Not chain, this graph produces `n` output samples per frame.
#[divan::bench(args = [32, 64])]
fn iso_gather_fanout(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = fanout_nots(n);
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.loom();
        black_box(rt.outbox().signals());
    });
}

#[divan::bench(args = [64])]
fn iso_eval_digitize_high_endpoint_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_digitize(n, 8);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

#[divan::bench(args = [64])]
fn iso_eval_sqrt_one_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_sqrt(n);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

#[divan::bench(args = [64])]
fn iso_eval_map_identity_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_map(n);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

/// The Level ranges give a slope of 1/2 and keep `ONE` at the upper endpoint.
#[cfg(feature = "signal-i32")]
#[divan::bench(args = [64])]
fn iso_eval_map_shift_high_endpoint_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_map_ranges(n, SignalDomain::Level, -ONE, ONE, ZERO, ONE);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

/// The Count ranges give a slope of 517/5. Only the first Map sees the
/// midpoint; its result of 480 is outside the next Map's input range.
#[cfg(feature = "signal-i32")]
#[divan::bench(args = [64])]
fn iso_eval_map_general_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_map_ranges(
        n,
        SignalDomain::Count,
        from_count(0),
        from_count(10),
        from_count(-37),
        from_count(997),
    );
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, from_count(5)).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

#[divan::bench(args = [64])]
fn iso_eval_div_by_one_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_calc_div(n);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

#[divan::bench(args = [64])]
fn iso_eval_clamp_neg_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_clamp_neg(n);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, from_count(1)).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

#[divan::bench(args = [64])]
fn iso_eval_compare_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_compare(n);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, from_count(1)).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

#[divan::bench(args = [32])]
fn iso_eval_delay_chain(bencher: Bencher, n: usize) {
    let (_weave, mut rt) = chain_delays(n, 4);
    let id = rt.sense_id("in").unwrap();
    let mut tick = 0u64;
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        rt.begin_frame(HostTime { tick });
        tick = tick.wrapping_add(1);
        rt.port_writer().set_sense(id, ONE).unwrap();
        rt.loom();
        black_box(rt.outbox().signals()[0].value);
    });
}

fn main() {
    divan::main();
}
