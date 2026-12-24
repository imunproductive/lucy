use super::*;

/// Mode zero with a duration is one finite change, not an instant blow
/// (Roadhog 0240, Mei 05FE, Ana 0B95). Its final fractional frame must not
/// exceed the authored total, and completion must release the state.
#[test]
fn a_finite_health_change_spreads_one_total_then_finishes() {
    for heal in [false, true] {
        let modify = json!({
            "m_FA3ECC43":{"$":"STU_B5A0CAF0"},
            "m_7B2B3F5C":0,
            "m_95F1FB0B":{"$":"STUConfigVarFloat","m_value":0.05},
            "m_modifyHealth":{
                "m_amount":{"$":"STUConfigVarInt","m_value":300},
                "m_93CDFD2F":i32::from(!heal)
            }
        });
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
                ),
                node(1, "STUStatescriptStateModifyHealth", Some(0), modify),
            ],
            json!([1]),
            json!([0]),
        )]));
        let mut world = Healer::default();
        let mut component = Component::start(
            Arc::clone(&graphs),
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert!(world.changes.is_empty());
        component.advance_frame(1, &mut world).unwrap();
        assert_eq!(world.changes.len(), 1);
        assert_eq!(
            world.changes[0].amount,
            300.0 * (31.0 / 1000.0 / f64::from(0.05_f32))
        );
        assert_eq!(world.changes[0].heal, heal);
        for frame in 2..=10 {
            component.advance_frame(frame, &mut world).unwrap();
        }
        assert_eq!(world.changes.len(), 3);
        assert_eq!(
            world
                .changes
                .iter()
                .map(|change| change.amount)
                .sum::<f64>(),
            300.0
        );
        assert!(!component.snapshot().unwrap().instances[&1].states[&0].active);
        // Ending the graph cancels the unpaid part of the authored total.
        let mut cancelled_world = Healer::default();
        let mut cancelled = Component::start(
            graphs,
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut cancelled_world,
            MAX_INIT_WORK,
        )
        .unwrap();
        cancelled.advance_frame(1, &mut cancelled_world).unwrap();
        cancelled.destroy_instance(1, &mut cancelled_world).unwrap();
        for frame in 2..=10 {
            cancelled
                .advance_frame(frame, &mut cancelled_world)
                .unwrap();
        }
        assert_eq!(cancelled_world.changes.len(), 1);
        assert_eq!(
            cancelled_world.changes[0].amount,
            300.0 * (31.0 / 1000.0 / f64::from(0.05_f32))
        );
    }
}

/// A failed duration query is not an explicitly authored zero duration.
/// Neither operation may apply its whole amount or run its finish plug.
#[test]
fn an_unsupported_health_duration_cannot_become_an_instant_change() {
    for heal in [false, true] {
        for mode in [0, 1] {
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
                        "STUStatescriptStateModifyHealth",
                        Some(0),
                        json!({
                            "m_FA3ECC43":{"$":"STU_B5A0CAF0"},
                            "m_7B2B3F5C":mode,
                            "m_95F1FB0B":{"$":"UnsupportedDuration"},
                            "m_8B707686":1,
                            "m_modifyHealth":{
                                "m_amount":{"$":"STUConfigVarInt","m_value":300},
                                "m_93CDFD2F":i32::from(!heal)
                            },
                            "m_onFinishedPlug":plug(&[(2, "m_inPlug")], &[])
                        }),
                    ),
                    node(
                        2,
                        "STUStatescriptActionSetVar",
                        None,
                        json!({
                            "m_out_Var":var(711, false),
                            "m_value":{"$":"STUConfigVarInt","m_value":1}
                        }),
                    ),
                ],
                json!([1]),
                json!([0]),
            )]));
            let mut world = Healer::default();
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
            component.advance_frame(1, &mut world).unwrap();
            assert!(world.changes.is_empty());
            let snapshot = component.snapshot().unwrap();
            assert!(snapshot.instances[&1].states[&0].active);
            assert!(!snapshot.instances[&1].variables.contains_key(&711));
            assert!(matches!(
                snapshot.diagnostics.as_slice(),
                [Diagnostic {
                    issue: Issue::Expression(EvalError::UnsupportedConfig(class)),
                    ..
                }] if class == "UnsupportedDuration"
            ));
        }
    }
}

/// A native health change must wake its switch even when it was already
/// polled at this clock; the next timer need not be related to health.
#[test]
fn native_total_health_changes_recheck_the_switch_at_the_same_clock() {
    struct Health(f64);
    impl World for Health {
        fn body_health(
            &self,
            _: Site,
            _scope: HealthScope,
            kind: Option<PoolKind>,
            maximum: bool,
        ) -> Option<f64> {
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
        fn body_health(
            &self,
            _: Site,
            _: HealthScope,
            _: Option<PoolKind>,
            _: bool,
        ) -> Option<f64> {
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
            variable_override: None,
            candidate: None,
            weapon_source: None,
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
        assert_eq!(
            context.body_health(SEARCHER, HealthScope::All, kind, maximum),
            Some(200.0)
        );
        assert!(context.read_native);
        assert_eq!(context.natives.capacity(), 0);
    }
    {
        let mut context = context(&machine, &graphs, &mut world, Some(watcher));
        for _ in 0..2 {
            assert_eq!(
                context.body_health(SEARCHER, HealthScope::All, None, false),
                Some(200.0)
            );
        }
        assert!(context.read_native);
        assert_eq!(context.natives, ["STU_9B7648C3"]);
    }
    machine
        .native_watchers
        .insert("STU_9B7648C3".to_owned(), vec![watcher]);
    let mut context = context(&machine, &graphs, &mut world, Some(watcher));
    assert_eq!(
        context.body_health(SEARCHER, HealthScope::All, None, false),
        Some(200.0)
    );
    assert!(context.read_native);
    assert_eq!(context.natives.capacity(), 0);
}
