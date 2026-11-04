use wyrd::SignalDomain;
use wyrd::Weave;
use wyrd::{BindOpts, CompileOpts, CompiledWeave, HandleError, Runtime};
use wyrd::{HostTime, KnotKind, PortSlot, ONE};

fn bound_runtime(id: &str) -> Runtime {
    Runtime::bind(authored_weave(id), BindOpts::default()).unwrap()
}

fn authored_weave(id: &str) -> Weave {
    let mut builder = Weave::builder(id).unwrap();
    let sense = builder
        .knot("sense", KnotKind::signal_in(SignalDomain::Bool))
        .unwrap();
    let out = builder
        .knot("out", KnotKind::signal_out("level", SignalDomain::Bool))
        .unwrap();
    let emit = builder
        .knot("emit", KnotKind::emit_command("fire"))
        .unwrap();
    let from = builder.output(&sense, "out").unwrap();
    let to = builder.input(&out, "in").unwrap();
    builder.connect(from, to).unwrap();
    let from = builder.output(&sense, "out").unwrap();
    let to = builder.input(&emit, "trigger").unwrap();
    builder.connect(from, to).unwrap();
    builder.build().unwrap()
}

#[test]
fn runtime_resolved_handles_reject_cross_runtime_use() {
    let a = bound_runtime("a");
    let b = bound_runtime("b");
    assert_foreign_handles(a, b);
}

#[test]
fn instances_of_one_plan_reject_foreign_handles_and_emit_local_handles() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<CompiledWeave>();
    send_sync::<Runtime>();
    let plan = CompiledWeave::compile(authored_weave("shared"), CompileOpts::default()).unwrap();
    let a = plan.instantiate(None).unwrap();
    let mut b = plan.clone().instantiate(None).unwrap();
    drop(plan);
    b.begin_frame(HostTime { tick: 0 });
    let sense = b.sense_id("sense").unwrap();
    b.port_writer().set_sense(sense, ONE).unwrap();
    b.loom();
    assert_eq!(b.path_name(b.outbox().signals()[0].path), Ok("level"));
    assert_eq!(b.cmd_name(b.outbox().emits()[0].cmd), Ok("fire"));
    assert!(a.path_name(b.outbox().signals()[0].path).is_err());
    assert!(a.cmd_name(b.outbox().emits()[0].cmd).is_err());
    assert_foreign_handles(a, b);
}

fn assert_foreign_handles(a: Runtime, mut b: Runtime) {
    let sense = a.sense_id("sense").unwrap();
    let path = a.path_id("level").unwrap();
    let cmd = a.cmd_id("fire").unwrap();
    let knot = a.knot_id("sense").unwrap();

    assert_eq!(
        b.port_writer().set_sense(sense, ONE),
        Err(HandleError::ForeignRuntime { handle: "sense" })
    );
    assert_eq!(
        b.path_name(path),
        Err(HandleError::ForeignRuntime {
            handle: "host path"
        })
    );
    assert_eq!(
        b.cmd_name(cmd),
        Err(HandleError::ForeignRuntime { handle: "command" })
    );
    assert_eq!(
        b.get_port_checked(knot, PortSlot::new(0)),
        Err(HandleError::ForeignRuntime { handle: "knot" })
    );
    assert_eq!(
        b.set_port_checked(knot, PortSlot::new(0), ONE),
        Err(HandleError::ForeignRuntime { handle: "knot" })
    );

    b.begin_frame(HostTime { tick: 0 });
    assert!(b.outbox().signals().is_empty());
}
