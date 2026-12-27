//! Weave setup costs before the first frame. The `precloned` cases exclude
//! input cloning; the `instantiate` cases reuse a compiled plan.

#[path = "common.rs"]
mod common;

use common::{
    bind_deep_owned, chain_not_weave, expand_monostable_once, small_authored_weave,
    weave_with_monostable_include,
};
use divan::counter::ItemsCount;
use divan::{black_box, Bencher};
use wyrd::{BindOpts, CompileOpts, CompiledWeave, Runtime};

/// Resolve the entire port-domain table from one Count input and `n` polymorphic delays.
#[divan::bench(args = [16, 64, 128])]
fn resolved_delay_domains(bencher: Bencher, n: usize) {
    let weave = wyrd::Weave::compose("trace", |c| {
        let mut value = c.count_input("count")?;
        for i in 0..n {
            value = c.delay(format!("delay{i}"), 1, &value)?;
        }
        Ok(())
    })
    .unwrap();
    bencher.bench_local(|| black_box(weave.resolved_port_domains()));
}

#[divan::bench]
fn instantiate_small(bencher: Bencher) {
    let plan = CompiledWeave::compile(small_authored_weave(), CompileOpts::default()).unwrap();
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        black_box(plan.instantiate(None).unwrap());
    });
}

/// Match the graph and budget of `bind_not_chain_precloned`.
#[divan::bench(args = [16, 64, 128])]
fn instantiate_not_chain(bencher: Bencher, n: usize) {
    let plan = CompiledWeave::compile(
        chain_not_weave(n),
        CompileOpts {
            budget: common::deep_budget(),
            ..CompileOpts::default()
        },
    )
    .unwrap();
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        black_box(plan.instantiate(None).unwrap());
    });
}

#[divan::bench]
fn instantiate_preincluded_monostable(bencher: Bencher) {
    let plan =
        CompiledWeave::compile(weave_with_monostable_include(), CompileOpts::default()).unwrap();
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        black_box(plan.instantiate(None).unwrap());
    });
}

#[divan::bench]
fn clone_small_weave(bencher: Bencher) {
    let weave = small_authored_weave();
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        black_box(weave.clone());
    });
}

#[divan::bench]
fn bind_small_precloned(bencher: Bencher) {
    let weave = small_authored_weave();
    bencher
        .counter(ItemsCount::new(1u64))
        .with_inputs(|| weave.clone())
        .bench_local_values(|weave| {
            let rt = Runtime::bind(black_box(weave), BindOpts::default()).unwrap();
            black_box(rt);
        });
}

#[divan::bench]
fn clone_and_bind_small_weave(bencher: Bencher) {
    let weave = small_authored_weave();
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        let rt = Runtime::bind(black_box(weave.clone()), BindOpts::default()).unwrap();
        black_box(rt);
    });
}

#[divan::bench(args = [16, 64, 128])]
fn bind_not_chain_precloned(bencher: Bencher, n: usize) {
    let weave = chain_not_weave(n);
    bencher
        .counter(ItemsCount::new(1u64))
        .with_inputs(|| weave.clone())
        .bench_local_values(|weave| {
            let rt = bind_deep_owned(black_box(weave));
            black_box(rt);
        });
}

/// Time pattern construction, inclusion, wiring and the parent build, but not binding.
#[divan::bench]
fn expand_pattern_monostable(bencher: Bencher) {
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        black_box(expand_monostable_once());
    });
}

#[divan::bench]
fn bind_preincluded_monostable_precloned(bencher: Bencher) {
    let weave = weave_with_monostable_include();
    bencher
        .counter(ItemsCount::new(1u64))
        .with_inputs(|| weave.clone())
        .bench_local_values(|weave| {
            let rt = Runtime::bind(black_box(weave), BindOpts::default()).unwrap();
            black_box(rt);
        });
}

#[divan::bench]
fn include_build_bind_monostable(bencher: Bencher) {
    bencher.counter(ItemsCount::new(1u64)).bench_local(|| {
        let weave = weave_with_monostable_include();
        let rt = Runtime::bind(black_box(weave), BindOpts::default()).unwrap();
        black_box(rt);
    });
}

fn main() {
    divan::main();
}
