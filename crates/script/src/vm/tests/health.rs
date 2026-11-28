use super::*;

/// A native health change must wake its switch even when it was already
/// polled at this clock; the next timer need not be related to health.
#[test]
fn native_total_health_changes_recheck_the_switch_at_the_same_clock() {
    struct Health(f64);
    impl World for Health {
        fn body_health(&self, _: Site, kind: Option<PoolKind>, maximum: bool) -> Option<f64> {
            (kind.is_none() && !maximum).then_some(self.0)
        }
    }
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(
                1,
                "STUStatescriptStateBooleanSwitch",
                Some(0),
                json!({
                    "m_condition":{"$":"STU_9B7648C3","m_entity":{"$":"STU_B5A0CAF0"}},
                    "m_onTruePlug":plug(&[(2, "m_inPlug")], &[]),
                    "m_onFalsePlug":plug(&[(3, "m_inPlug")], &[]),
                }),
            ),
            node(
                2,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(10, false),"m_value":true}),
            ),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(10, false),"m_value":false}),
            ),
        ],
        json!([1]),
        json!([0]),
    )]));
    let mut world = Health(200.0);
    let mut component = Component::start(
        graphs,
        SEARCHER,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(0, &mut world).unwrap();
    let now = component.now_ms();
    for health in [0.0, 200.0] {
        world.0 = health;
        component.health_changed(&mut world).unwrap();
        component.run_now(&mut world).unwrap();
        assert_eq!(component.now_ms(), now);
        let snapshot = component.snapshot().unwrap();
        assert!(snapshot.initialization_complete());
        assert_eq!(
            snapshot.instances[&1].variables[&10],
            Value::Bool(health > 0.0)
        );
        assert_eq!(
            snapshot.instances[&1].states[&0].kind,
            StateKind::BooleanSwitch(health > 0.0)
        );
    }
}

/// Poll every health read, but allocate change metadata only for a new
/// watcher of current total health, not for unobserved or repeated reads.
#[test]
fn current_health_watch_metadata_is_only_collected_for_a_new_watcher() {
    struct Health;
    impl World for Health {
        fn body_health(&self, _: Site, _: Option<PoolKind>, _: bool) -> Option<f64> {
            Some(200.0)
        }
    }
    fn context<'a>(
        machine: &'a Machine,
        graphs: &'a GraphStore,
        world: &'a mut Health,
        watcher: Option<StateKey>,
    ) -> InstanceContext<'a, Health> {
        InstanceContext {
            machine,
            graphs,
            world,
            site: Site {
                entity: SEARCHER,
                instance: 1,
                graph: 42,
                node: Some(1),
            },
            reads: Vec::new(),
            foreign_reads: Vec::new(),
            parameters: None,
            candidate: None,
            sender: None,
            watcher,
            read_native: false,
            read_volatile: false,
            natives: Vec::new(),
            assumed: Vec::new(),
        }
    }
    let mut machine = Machine::new(SEARCHER, Variables::new(), 0, MAX_INIT_WORK).unwrap();
    let graphs = store(vec![]);
    let mut world = Health;
    let watcher = StateKey {
        instance: 1,
        raw: 0,
    };
    for (watcher, kind, maximum) in [
        (None, None, false),
        (None, None, true),
        (None, Some(PoolKind::Shields), false),
        (Some(watcher), None, true),
        (Some(watcher), Some(PoolKind::Shields), false),
    ] {
        let mut context = context(&machine, &graphs, &mut world, watcher);
        assert_eq!(context.body_health(SEARCHER, kind, maximum), Some(200.0));
        assert!(context.read_native);
        assert_eq!(context.natives.capacity(), 0);
    }
    {
        let mut context = context(&machine, &graphs, &mut world, Some(watcher));
        for _ in 0..2 {
            assert_eq!(context.body_health(SEARCHER, None, false), Some(200.0));
        }
        assert!(context.read_native);
        assert_eq!(context.natives, ["STU_9B7648C3"]);
    }
    machine
        .native_watchers
        .insert("STU_9B7648C3".to_owned(), vec![watcher]);
    let mut context = context(&machine, &graphs, &mut world, Some(watcher));
    assert_eq!(context.body_health(SEARCHER, None, false), Some(200.0));
    assert!(context.read_native);
    assert_eq!(context.natives.capacity(), 0);
}
