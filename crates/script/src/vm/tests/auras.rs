//! ApplyAura (`STU_431F3FCC`, `vm/auras.rs`): the applier's state puts its
//! aura on each body its targets list while listed, and the target's
//! component runs and removes the aura's instance by who put it there.

use super::*;

const AURA: u64 = 0x04a0_0000_0000_0001;
const PARAMETER: u64 = 0x0a40_0000_0000_002a;
const TARGET_PARAMETER: u64 = 0x0a40_0000_0000_005c;

/// A world that keeps the aura changes its states make.
#[derive(Default)]
struct Applier {
    changes: Vec<AuraChange>,
}

impl World for Applier {
    fn unknowns(&self) -> Unknowns {
        Unknowns::Refuse
    }

    fn change_aura(&mut self, _site: Site, change: AuraChange) -> bool {
        self.changes.push(change);
        true
    }
}

/// Entry → st0 Wait 1 s, whose subgraph holds st1 ApplyAura of [`AURA`]
/// on #375e with `0A4:002A` = 7 and `0A4:005C` = parameter 92; hosted by
/// the owner (`m_3273B2AB`) or by each body.
fn applier(targets: &[u32], hosted: bool, world: &mut Applier) -> Component {
    let graphs = store(vec![graph(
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
                "STUStatescriptStateWait",
                Some(0),
                json!({"m_timeout":{"$":"STUConfigVarInt","m_value":1},
                    "m_subgraphPlug":plug(&[(2, "m_beginPlug")], &[1])}),
            ),
            node(
                2,
                "STU_431F3FCC",
                Some(1),
                json!({
                    "m_A76A8CF6":{"$":"STU_0E766B33","m_A76A8CF6":"0x04A0000000000001",
                        "m_resourceKey":null,"m_EE729DCB":0},
                    "m_targets":var(375, true),
                    "m_params":[{"$":"STU_814D595E","m_B5051BCE":"0x0A4000000000002A",
                        "m_value":{"$":"STUConfigVarInt","m_value":7}},
                        {"$":"STU_814D595E","m_B5051BCE":"0x0A4000000000005C",
                        "m_value":{"$":"STU_919FD47C","m_expression":{
                            "$":"STUConfigVarExpressionData","m_opcodes":[13,0,0],
                            "m_dynamicVars":[var(92, false)]}}}],
                    "m_3273B2AB":if hosted { json!({"$":"STU_B5A0CAF0"}) } else { Json::Null },
                }),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    )]);
    let mut variables = Variables::new();
    variables.insert(
        375,
        Value::Array(
            targets
                .iter()
                .map(|&entity| Value::Entity(entity))
                .collect(),
        ),
    );
    Component::start(
        Arc::new(graphs),
        SEARCHER,
        variables,
        vec![Root::new(1, 42)],
        0,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

/// The aura's graph runs on each body, or with `m_3273B2AB` set once for
/// each body on the entity it names (Death Blossom, Deadeye).
#[test]
fn an_apply_aura_puts_its_aura_on_each_listed_body_while_listed() {
    for hosted in [false, true] {
        let mut world = Applier::default();
        let mut component = applier(&[ALLY, ENEMY], hosted, &mut world);
        let source = AuraSource {
            entity: SEARCHER,
            instance: 1,
            state: 1,
            activation: 1,
        };
        let apply = |target| AuraChange::Apply {
            source: Some(source),
            host: if hosted { SEARCHER } else { target },
            target,
            aura: AURA,
            instigator: SEARCHER,
            creator: SEARCHER,
            parameters: vec![
                (PARAMETER, Value::Integer(7)),
                (TARGET_PARAMETER, Value::Entity(target)),
            ],
        };
        let remove = |target| AuraChange::Remove {
            source,
            host: if hosted { SEARCHER } else { target },
            target,
        };
        assert_eq!(world.changes, [apply(ALLY), apply(ENEMY)]);
        world.changes.clear();
        // The ally leaves the list and a second enemy comes in; the enemy
        // still listed gets nothing new.
        component
            .set_entity_variable(
                375,
                Value::Array(vec![Value::Entity(ENEMY), Value::Entity(SECOND_ENEMY)]),
                &mut world,
            )
            .unwrap();
        component.advance_frame(1, &mut world).unwrap();
        assert_eq!(world.changes, [remove(ALLY), apply(SECOND_ENEMY)]);
        world.changes.clear();
        // The wait ends after 1 s (63 frames of 16 ms) and takes the state
        // with it: its auras come off.
        for frame in 2..=63 {
            component.advance_frame(frame, &mut world).unwrap();
        }
        assert_eq!(world.changes, [remove(ENEMY), remove(SECOND_ENEMY)]);
        // ApplyAura is server-only: its rule is the server's own, not an
        // assumption (`vm/auras.rs`).
        assert!(component.snapshot().unwrap().assumptions.is_empty());
    }
}

#[test]
fn a_body_runs_an_applied_aura_until_its_applier_takes_it_off() {
    // The aura names its graph in `m_14AA219A` only, as Nano Boost's
    // `0269` does: graph 50 takes `0A4:002A` into #499 and holds st0.
    let applied = json!({"$":"STUConfigVarGameMessage","m_gameMessage":"0x024000000000000F"});
    let aura_graph = graph(
        50,
        vec![
            node(
                0,
                "STUStatescriptEntryGameMessage",
                None,
                json!({"m_gameMessage":applied,
                    "m_params":[{"$":"STU_EF930FD7","m_B5051BCE":"0x0A4000000000002A",
                        "m_out_Var":var(499, false)}],
                    "m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(1, "STUStatescriptState", Some(0), json!({})),
        ],
        json!([1]),
        json!([0]),
    );
    let idle = graph(
        42,
        vec![node(
            0,
            "STUStatescriptEntry",
            None,
            json!({"m_outPlug":plug(&[], &[])}),
        )],
        json!([]),
        json!([0]),
    );
    let graphs = Arc::new(
        GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version":1, "graphs":[idle, aura_graph], "bodies":{}, "missing":[],
                "auras":{"0x04A0000000000001":{"m_14AA219A":"0x0580000000000032","m_7DAE8F10":99999.0}}
            }))
            .unwrap(),
        )
        .unwrap(),
    );
    let mut world = Applier::default();
    let mut component = Component::start(
        graphs,
        ENEMY,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    let source = |activation| AuraSource {
        entity: SEARCHER,
        instance: 1,
        state: 1,
        activation,
    };
    let apply = |activation| AuraChange::Apply {
        source: Some(source(activation)),
        host: ENEMY,
        target: ENEMY,
        aura: AURA,
        instigator: SEARCHER,
        creator: SEARCHER,
        parameters: vec![(PARAMETER, Value::Integer(7))],
    };
    assert!(component.change_aura(&apply(1), &mut world).unwrap());
    assert!(component.change_aura(&apply(2), &mut world).unwrap());
    let auras = |component: &Component| -> Vec<(u16, Option<Value>)> {
        component
            .snapshot()
            .unwrap()
            .instances
            .iter()
            .filter(|(_, instance)| instance.graph == 50)
            .map(|(&id, instance)| (id, instance.variables.get(&499).cloned()))
            .collect()
    };
    let first = auras(&component);
    assert_eq!(first.len(), 2);
    assert!(
        first
            .iter()
            .all(|(_, value)| *value == Some(Value::Integer(7)))
    );
    let remove = AuraChange::Remove {
        source: source(1),
        host: ENEMY,
        target: ENEMY,
    };
    assert!(component.change_aura(&remove, &mut world).unwrap());
    assert_eq!(auras(&component), first[1..]);
    // Taken off once: a second removal changes nothing.
    assert!(!component.change_aura(&remove, &mut world).unwrap());
    assert!(world.changes.is_empty());
}

/// An aura with a time limit (0.1 s here) stays on a body for as long as
/// its ApplyAura lists it, one instance whose entry runs once; when the
/// state goes without taking it off, the limit ends it.
#[test]
fn a_held_aura_outlives_its_time_limit() {
    let source = graph(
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
                "STU_431F3FCC",
                Some(0),
                json!({
                    "m_A76A8CF6":{"$":"STU_0E766B33","m_A76A8CF6":"0x04A0000000000001"},
                    "m_targets":var(375, true),
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    let aura = graph(
        50,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(1, "STUStatescriptState", Some(0), json!({})),
            node(
                2,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x024000000000000F"},
                    "m_outPlug":plug(&[(3, "m_inPlug")], &[]),
                }),
            ),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(200, true),
                    "m_value":{"$":"STU_919FD47C","m_expression":{
                        "m_opcodes":[8,0,6,0,23,0],
                        "m_dynamicVars":[var(200, true)],"m_D99EF254":[1.0],
                    }},
                }),
            ),
        ],
        json!([1]),
        json!([0, 2]),
    );
    let graphs = Arc::new(
        GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version":1,"graphs":[source, aura],"bodies":{},"missing":[],
                "auras":{"0x04A0000000000001":{
                    "m_5A4051BC":"0x0580000000000032","m_7DAE8F10":0.1,"m_CBBA4249":0,
                }},
            }))
            .unwrap(),
        )
        .unwrap(),
    );
    let mut world = Applier::default();
    let start = |entity, variables, roots, world: &mut Applier| {
        Component::start(
            graphs.clone(),
            entity,
            variables,
            roots,
            0,
            world,
            MAX_INIT_WORK,
        )
        .unwrap()
    };
    let mut target = start(ENEMY, Variables::new(), Vec::new(), &mut world);
    let mut holder = start(
        SEARCHER,
        Variables::from([(375, Value::Entity(ENEMY))]),
        vec![Root::new(1, 42)],
        &mut world,
    );
    let instances = |target: &Component| -> Vec<u16> {
        target
            .snapshot()
            .unwrap()
            .instances
            .keys()
            .copied()
            .collect()
    };
    for change in std::mem::take(&mut world.changes) {
        assert!(target.change_aura(&change, &mut EmptyWorld).unwrap());
    }
    let held = instances(&target);
    assert_eq!(held.len(), 1);
    // 20 frames of 16 ms are three limits.
    let mut renewed = 0;
    for frame in 1..=20 {
        holder.advance_frame(frame, &mut world).unwrap();
        for change in std::mem::take(&mut world.changes) {
            assert!(
                matches!(change, AuraChange::Renew { target: ENEMY, .. }),
                "{change:?}"
            );
            assert!(target.change_aura(&change, &mut EmptyWorld).unwrap());
            renewed = frame;
        }
        target.advance_frame(frame, &mut EmptyWorld).unwrap();
        assert_eq!(instances(&target), held, "frame {frame}");
    }
    assert_eq!(target.entity_value(200), Value::Float(1.0));
    for frame in 21..=renewed + 7 {
        target.advance_frame(frame, &mut EmptyWorld).unwrap();
    }
    assert!(instances(&target).is_empty());
}

#[test]
fn reapplying_an_aura_keeps_its_meter_and_refreshes_expiry_but_repeats_its_entry() {
    for mode in [1, 2] {
        let aura_graph = graph(
            50,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({
                        "m_outPlug":plug(&[(1,"m_beginPlug")],&[])
                    }),
                ),
                node(1, "STUStatescriptState", Some(0), json!({})),
                node(
                    2,
                    "STUStatescriptEntryGameMessage",
                    None,
                    json!({
                        "m_gameMessage":{"m_gameMessage":"0x024000000000000F"},
                        "m_outPlug":plug(&[(3,"m_inPlug")],&[])
                    }),
                ),
                node(
                    3,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({
                        "m_out_Var":var(100,false),
                        "m_value":{"$":"STU_919FD47C","m_expression":{
                            "m_opcodes":[8,0,6,0,23,0],
                            "m_dynamicVars":[var(100,false)],"m_D99EF254":[1.0]
                        }},
                        "m_outPlug":plug(&[(4,"m_inPlug")],&[])
                    }),
                ),
                node(
                    4,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({
                        "m_out_Var":var(200,true),"m_value":var(100,false)
                    }),
                ),
            ],
            json!([1]),
            json!([0, 2]),
        );
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&json!({
                    "version":1,"graphs":[aura_graph],"bodies":{},"missing":[],
                    "auras":{"0x04A0000000000001":{
                        "m_5A4051BC":"0x0580000000000032",
                        "m_7DAE8F10":0.1,"m_CBBA4249":mode
                    }}
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        let mut component = Component::start(
            graphs,
            ENEMY,
            Variables::new(),
            Vec::new(),
            0,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        let first = component
            .apply_aura(AURA, ENEMY, SEARCHER, SEARCHER, &[], &mut EmptyWorld)
            .unwrap()
            .unwrap();
        for frame in 0..=4 {
            component.advance_frame(frame, &mut EmptyWorld).unwrap();
        }
        let second = component
            .apply_aura(AURA, ENEMY, SEARCHER, SEARCHER, &[], &mut EmptyWorld)
            .unwrap()
            .unwrap();
        assert_eq!(first == second, mode == 2);
        assert_eq!(
            component.entity_value(200),
            Value::Float(if mode == 2 { 2.0 } else { 1.0 })
        );
        for frame in 5..=6 {
            component.advance_frame(frame, &mut EmptyWorld).unwrap();
        }
        // First expiry is100ms. Reapply at79ms must survive through111ms.
        let snapshot = component.snapshot().unwrap();
        assert_eq!(snapshot.instances.len(), 1);
        assert!(snapshot.instances.contains_key(&second));
        for frame in 7..=12 {
            component.advance_frame(frame, &mut EmptyWorld).unwrap();
        }
        assert!(component.snapshot().unwrap().instances.is_empty());
    }
}
