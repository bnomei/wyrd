//! Measure 100 independent decisions on one warm, 32-row named weave.
//!
//! `eval_100` times typed sense writes, one settle and both output reads per
//! candidate. Time is per batch; throughput counts decisions. Separate benches
//! isolate graph construction, binding a prebuilt graph and full setup.

use divan::{black_box, counter::ItemsCount, Bencher};
use wyrd::{weave, BindOpts, HostTime, Runtime};

// A base rate and an override share each cargo/route pair. Multiple cargoes
// and routes can be eligible, and a waiver must beat an earlier nonzero bid.
enum Fact {
    Grain,
    Salt,
    Wool,
    Iron,
    Silk,
    Tea,
    Clay,
    Ink,
    Sea,
    Rail,
    Rush,
    Waiver,
}
use Fact::*;

const RATES: &[(&str, &[Fact], i32)] = &[
    ("grain_ship", &[Grain, Sea], 2),
    ("grain_rush", &[Grain, Sea, Rush], 5),
    ("grain_train", &[Grain, Rail], 4),
    ("grain_waiver", &[Grain, Rail, Waiver], 0),
    ("salt_ship", &[Salt, Sea], 6),
    ("salt_rush", &[Salt, Sea, Rush], 9),
    ("salt_train", &[Salt, Rail], 7),
    ("salt_waiver", &[Salt, Rail, Waiver], 0),
    ("wool_ship", &[Wool, Sea], 5),
    ("wool_rush", &[Wool, Sea, Rush], 8),
    ("wool_train", &[Wool, Rail], 3),
    ("wool_waiver", &[Wool, Rail, Waiver], 0),
    ("iron_ship", &[Iron, Sea], 9),
    ("iron_rush", &[Iron, Sea, Rush], 12),
    ("iron_train", &[Iron, Rail], 8),
    ("iron_waiver", &[Iron, Rail, Waiver], 0),
    ("silk_ship", &[Silk, Sea], 6),
    ("silk_rush", &[Silk, Sea, Rush], 9),
    ("silk_train", &[Silk, Rail], 4),
    ("silk_waiver", &[Silk, Rail, Waiver], 0),
    ("tea_ship", &[Tea, Sea], 4),
    ("tea_rush", &[Tea, Sea, Rush], 7),
    ("tea_train", &[Tea, Rail], 2),
    ("tea_waiver", &[Tea, Rail, Waiver], 0),
    ("clay_ship", &[Clay, Sea], 3),
    ("clay_rush", &[Clay, Sea, Rush], 6),
    ("clay_train", &[Clay, Rail], 2),
    ("clay_waiver", &[Clay, Rail, Waiver], 0),
    ("ink_ship", &[Ink, Sea], 7),
    ("ink_rush", &[Ink, Sea, Rush], 10),
    ("ink_train", &[Ink, Rail], 5),
    ("ink_waiver", &[Ink, Rail, Waiver], 0),
];

weave! {
    mod freight {
        id: "freight";
        senses {
            grain, salt, wool, iron, silk, tea, clay, ink: Bool;
            sea, rail, rush, waiver: Bool;
            units, limit: Count;
        }
        knots {
            rate = last from RATES {
                Fact::Grain => grain; Fact::Salt => salt;
                Fact::Wool => wool; Fact::Iron => iron;
                Fact::Silk => silk; Fact::Tea => tea;
                Fact::Clay => clay; Fact::Ink => ink;
                Fact::Sea => sea; Fact::Rail => rail;
                Fact::Rush => rush; Fact::Waiver => waiver;
            } else 0;
            price = rate.out * units;
            eligible = rate.matched && price <= limit;
        }
        threads {
            price -> total: Count;
            eligible -> accept: Bool;
        }
    }
}

#[divan::bench]
fn build_table() -> wyrd::Weave {
    freight::weave().unwrap()
}

#[divan::bench]
fn bind_precloned(bencher: Bencher) {
    let graph = freight::weave().unwrap();
    bencher
        .with_inputs(|| graph.clone())
        .bench_local_values(|graph| Runtime::bind(black_box(graph), BindOpts::default()).unwrap());
}

#[divan::bench]
fn build_and_bind_table() -> freight::Bound {
    freight::bind().unwrap()
}

#[divan::bench]
fn eval_100(bencher: Bencher) {
    const DECISIONS: u64 = 100;
    let mut desk = freight::bind().unwrap();
    let time = HostTime { tick: 1 };
    let samples: [_; 256] = core::array::from_fn(|i| {
        let bits = (i * 0x9e37) >> 4;
        let bit = |n: usize| bits & (1usize << n) != 0;
        freight::Senses {
            grain: bit(0),
            salt: bit(1),
            wool: bit(2),
            iron: bit(3),
            silk: bit(4),
            tea: bit(5),
            clay: bit(6),
            ink: bit(7),
            sea: bit(8),
            rail: bit(9),
            rush: bit(10),
            waiver: bit(11),
            units: 3,
            limit: 15,
        }
    });
    let mut sample = samples[0];
    let mut check = |input, total, accept| {
        assert_eq!(
            desk.eval(time, &input).unwrap(),
            freight::Signals { total, accept }
        );
    };
    check(sample, 0, false);
    sample.ink = true;
    sample.sea = true;
    sample.rush = true;
    check(sample, 30, false);
    sample.rail = true;
    check(sample, 15, true);
    sample.waiver = true;
    check(sample, 0, true);

    // Score a batch of candidates at one tick. Keep the binding warm across batches.
    let mut index = 0u8;
    bencher.counter(ItemsCount::new(DECISIONS)).bench_local(|| {
        for _ in 0..DECISIONS {
            let senses = black_box(&samples[usize::from(index)]);
            black_box(desk.eval(time, senses).unwrap());
            index = index.wrapping_add(1);
        }
    });
}

fn main() {
    divan::main();
}
