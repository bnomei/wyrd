use wyrd::SignalDomain;
use wyrd::Weave;
use wyrd::{BindError, BindOpts, Budget, Runtime};
use wyrd::{KnotKind, ONE};

#[test]
fn aggregate_delay_buffer_overflow_is_rejected_before_offset_truncation() {
    let mut builder = Weave::builder("large-delays").unwrap();
    // Each path fits the budget, but the third ring would start at offset
    // 80,000, beyond the range of a u16.
    for i in 0..3 {
        let source = builder
            .knot(
                format!("source-{i}"),
                KnotKind::constant(ONE, SignalDomain::Bool),
            )
            .unwrap();
        let delay = builder
            .knot(format!("delay-{i}"), KnotKind::Delay { ticks: 40_000 })
            .unwrap();
        let from = builder.output(&source, "out").unwrap();
        let to = builder.input(&delay, "in").unwrap();
        builder.connect(from, to).unwrap();
    }
    let weave = builder.build().unwrap();
    let opts = BindOpts {
        budget: Budget {
            max_delay_path_sum: 40_000,
            ..Budget::default()
        },
        ..BindOpts::default()
    };

    assert!(matches!(
        Runtime::bind(weave, opts),
        Err(BindError::CapacityExceeded {
            resource: "delay buffer",
            count: 80_000,
            ..
        })
    ));
}
