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

    assert!(matches!(
        b.signal(a.required_output("level").unwrap()),
        Err(HandleError::ForeignRuntime { .. })
    ));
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

#[test]
fn output_levels_survive_restore_and_distinguish_sinks_sharing_a_path() {
    use wyrd::{RecipeResolveError, ZERO};
    let graph = wyrd::weave! {
        id: "routing";
        knots {
            start = KnotKind::OnStart;
            low = KnotKind::constant_bool(false);
            left = KnotKind::signal_out("pair", SignalDomain::Bool);
            right = KnotKind::signal_out("pair", SignalDomain::Bool);
            pulse = KnotKind::signal_out("startup", SignalDomain::Bool);
        }
        threads { start.out -> left.in; low.out -> right.in; start.out -> pulse.in; }
    }
    .unwrap();
    let mut rt = Runtime::bind(graph, BindOpts::default()).unwrap();
    assert!(matches!(
        rt.required_output("missing"),
        Err(RecipeResolveError::Missing { .. })
    ));
    assert!(matches!(
        rt.required_output("pair"),
        Err(RecipeResolveError::Invalid { .. })
    ));
    assert!(matches!(
        rt.required_sink("startup"),
        Err(RecipeResolveError::Missing { .. })
    ));
    assert!(matches!(
        rt.required_sink("start"),
        Err(RecipeResolveError::Invalid { .. })
    ));
    let left = rt.required_sink("left").unwrap();
    let right = rt.required_sink("right").unwrap();
    let pulse = rt.required_output("startup").unwrap();
    assert_eq!(rt.signal(pulse), Ok(ZERO));
    rt.begin_frame(HostTime { tick: 8 });
    rt.loom();
    assert_eq!([rt.signal(left), rt.signal(right)], [Ok(ONE), Ok(ZERO)]);
    let save = rt.snapshot();
    let knot = rt.required_knot("pulse").unwrap();
    rt.set_port_checked(knot, PortSlot::new(0), ZERO).unwrap();
    assert_eq!(rt.signal(pulse), Ok(ZERO));
    assert_eq!(rt.signal(left), Ok(ONE));
    rt.restore(&save).unwrap();
    assert!(rt.outbox().signals().is_empty());
    assert_eq!(rt.signal(pulse), Ok(ONE));
    rt.loom();
    assert_eq!(rt.signal(pulse), Ok(ZERO));
}

#[test]
fn every_name_in_a_large_graph_resolves_to_its_own_knot() {
    let name = |i: i32| format!("room {i}{}", if i % 3 == 0 { " door" } else { "" });
    let graph = Weave::compose("names", |c| {
        for i in 0..200 {
            c.count_input(name(i))?;
        }
        Ok(())
    })
    .unwrap();
    let mut rt = Runtime::bind(graph, BindOpts::default()).unwrap();
    for i in 0..200 {
        let sense = rt.sense_id(&name(i)).unwrap();
        rt.port_writer()
            .set_sense(sense, wyrd::from_count(i))
            .unwrap();
    }
    rt.loom();
    for i in 0..200 {
        let knot = rt.knot_id(&name(i)).unwrap();
        let port = rt.get_port_checked(knot, PortSlot::new(0));
        assert_eq!(port, Ok(wyrd::from_count(i)), "{}", name(i));
    }
    for missing in ["", "room", "room 3", "room 200", "room 1 door"] {
        assert_eq!(rt.knot_id(missing), None, "{missing}");
    }
}
