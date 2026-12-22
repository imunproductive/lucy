//! The scene tag query state and the spawn picker (`vm/entities.rs`), in
//! the shape of the mode's respawn picker `0C8F`.

use super::*;

const SPAWN_TAG: u64 = 0x0d60_0000_0000_0123;
const OTHER_TAG: u64 = 0x0d60_0000_0000_0456;
const SPAWNS: [u32; 3] = [0x8000_0010, 0x8000_0011, 0x8000_0012];
const PICK: u64 = 0x0240_0000_0000_0685;

/// Three spawn points carry the spawn tag; the second also another one.
struct SpawnPoints;

impl World for SpawnPoints {
    fn entities_with_tag(&self, _site: Site, tag: u64) -> Option<Vec<u32>> {
        Some(match tag {
            SPAWN_TAG => SPAWNS.to_vec(),
            OTHER_TAG => vec![SPAWNS[1]],
            _ => Vec::new(),
        })
    }

    fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        Some(self.entities_with_tag(site, tag)?.contains(&entity))
    }
}

fn tag(tag: u64) -> Json {
    json!({"$":"STU_357DABBB","m_7D7C86A1":format!("0x{tag:016X}"),"m_resourceKey":null})
}

/// Entry: st0 lists the entities with the spawn tag but not `excluded`
/// into #10, st1 picks among #10 into #11 (3 s memory) on `0685`, and
/// counts its picks in #12.
fn picker(excluded: Option<u64>) -> GraphStore {
    store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug"), (2, "m_beginPlug")], &[])}),
            ),
            node(
                1,
                "STU_160F2578",
                Some(0),
                json!({
                    "m_4AEEE6A1":var(10, false),
                    "m_9C7BD8B8":tag(SPAWN_TAG),
                    "m_8B2A4DF3":excluded.map(tag),
                }),
            ),
            node(
                2,
                "STU_5E805B5A",
                Some(1),
                json!({
                    "m_814F8EC3":var(10, false),
                    "m_C51AF683":var(11, false),
                    "m_82317B5F":{"$":"STUConfigVarInt","m_value":3},
                    "m_1405CDCB":plug(&[(4, "m_inPlug")], &[]),
                }),
            ),
            node(
                3,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":format!("0x{PICK:016X}")},
                    "m_outPlug":plug(&[(2, "m_F4DD996D")], &[]),
                }),
            ),
            node(
                4,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(12, false), "m_value":true}),
            ),
        ],
        json!([1, 2]),
        json!([0, 3]),
    )])
}

fn start(graphs: GraphStore) -> Component {
    Component::start(
        Arc::new(graphs),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut SpawnPoints,
        MAX_INIT_WORK,
    )
    .unwrap()
}

fn variable(component: &Component, id: u32) -> Value {
    component.snapshot().unwrap().instances[&1]
        .variables
        .get(&id)
        .cloned()
        .unwrap_or(Value::Null)
}

fn pick(component: &mut Component) -> Value {
    component.queue_message(1, PICK, Variables::new()).unwrap();
    component.run_now(&mut SpawnPoints).unwrap();
    variable(component, 11)
}

#[test]
fn the_spawn_picker_takes_a_tagged_entity_none_of_its_recent_picks_took() {
    let mut component = start(picker(None));
    assert!(component.snapshot().unwrap().diagnostics.is_empty());
    let spawns: Vec<Value> = SPAWNS.iter().map(|&entity| Value::Entity(entity)).collect();
    assert_eq!(variable(&component, 10), Value::Array(spawns.clone()));
    // Within the 3 s memory each of the three points is picked once.
    let mut picked: Vec<Value> = (0..3).map(|_| pick(&mut component)).collect();
    picked.sort_by_key(|value| match value {
        Value::Entity(entity) => *entity,
        _ => 0,
    });
    assert_eq!(picked, spawns);
    // All remembered: the oldest pick is forgotten first, and the pick
    // still takes a spawn point; every pick follows the output.
    assert!(spawns.contains(&pick(&mut component)));
    assert_eq!(variable(&component, 12), Value::Bool(true));
}

#[test]
fn the_tag_query_state_leaves_out_the_excluded_tag_and_nothing_to_pick_gives_null() {
    let component = start(picker(Some(OTHER_TAG)));
    assert_eq!(
        variable(&component, 10),
        Value::Array(vec![Value::Entity(SPAWNS[0]), Value::Entity(SPAWNS[2])])
    );
    // A pick from an empty list writes null and still follows the output.
    let mut empty = start(picker(Some(SPAWN_TAG)));
    assert_eq!(variable(&empty, 10), Value::Array(Vec::new()));
    assert_eq!(pick(&mut empty), Value::Null);
    assert_eq!(variable(&empty, 12), Value::Bool(true));
}

/// Entry: st0 `STU_37072672` picks `count` entries of the entity list #10
/// into #11 from the running index 4, keeping the last picks apart.
fn shuffled(count: i64) -> GraphStore {
    store(vec![graph(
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
                "STU_37072672",
                Some(0),
                json!({
                    "m_814F8EC3":var(10, true),
                    "m_index":{"$":"STUConfigVarInt","m_value":4},
                    "m_3DC6FAAA":var(11, true),
                    "m_E6DD2A93":{"$":"STUConfigVarInt","m_value":count},
                    "m_A07336C2":1,
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    )])
}

fn picks(count: i64, list: Value) -> Vec<Value> {
    let component = Component::start(
        Arc::new(shuffled(count)),
        42,
        Variables::from([(10, list)]),
        vec![Root::new(1, 42)],
        0,
        &mut SpawnPoints,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(component.snapshot().unwrap().diagnostics.is_empty());
    match component.snapshot().unwrap().variables.get(&11) {
        Some(Value::Array(items)) => items.clone(),
        other => panic!("the picks are an array, not {other:?}"),
    }
}

#[test]
fn the_shuffled_picker_takes_each_entry_once_a_round_and_keeps_the_last_apart() {
    let list: Vec<Value> = (0..5).map(Value::Integer).collect();
    // Three of five: three different entries of the list.
    let mut three = picks(3, Value::Array(list.clone()));
    three.sort_by_key(|value| expr::to_int(value, 0));
    three.dedup();
    assert_eq!(three.len(), 3);
    assert!(three.iter().all(|value| list.contains(value)));
    // Seven of five: a whole round, then a reshuffle that keeps the
    // round's last two (the last third) out of the next first pick.
    let seven = picks(7, Value::Array(list.clone()));
    let mut round = seven[..5].to_vec();
    round.sort_by_key(|value| expr::to_int(value, 0));
    assert_eq!(round, list);
    assert!(!seven[3..5].contains(&seven[5]), "{seven:?}");
    // None wanted, or nothing to pick: an empty array.
    assert_eq!(picks(0, Value::Array(list)), Vec::new());
    assert_eq!(picks(2, Value::Array(Vec::new())), Vec::new());
}

/// The environment credits a world was given (`World::credit_environment`).
#[derive(Default)]
struct Credits(Vec<EnvironmentCredit>);

impl World for Credits {
    fn credit_environment(&mut self, _site: Site, credit: EnvironmentCredit) -> bool {
        self.0.push(credit);
        true
    }
}

/// `STU_545AB3B8` (`0D07` rid46's shape): each body of `m_target` (#20e)
/// is credited to `m_0B897113` (#21e, none when unset), then the out plug
/// runs (#12).
#[test]
fn set_environment_credit_player_names_the_credit_and_goes_on() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_inPlug")], &[])}),
            ),
            node(
                1,
                "STU_545AB3B8",
                None,
                json!({
                    "m_target":var(20, true),
                    "m_0B897113":var(21, true),
                    "m_loadout":null,
                    "m_outPlug":plug(&[(2, "m_inPlug")], &[]),
                }),
            ),
            node(
                2,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(12, false), "m_value":true}),
            ),
        ],
        json!([]),
        json!([0]),
    )]));
    let run = |variables: Variables| {
        let mut world = Credits::default();
        let component = Component::start(
            Arc::clone(&graphs),
            42,
            variables,
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert_eq!(variable(&component, 12), Value::Bool(true));
        world.0
    };
    let body = 0x0a00_0100;
    let puncher = 0x0a00_0200;
    assert_eq!(
        run(Variables::from([
            (20, Value::Entity(body)),
            (21, Value::Entity(puncher)),
        ])),
        [EnvironmentCredit {
            body,
            by: Some(puncher)
        }]
    );
    assert_eq!(
        run(Variables::from([(20, Value::Entity(body))])),
        [EnvironmentCredit { body, by: None }]
    );
}

/// The pet's creation result is available to its on-begin graph, and the
/// same state removes that exact entity when its owning scope ends. When
/// the entity goes first (Zarya's broken bubble removes itself), the state
/// ends with it, destroying nothing.
#[test]
fn a_pet_lives_for_its_graph_state_and_publishes_before_on_begin() {
    const PET: u32 = 0xe000_0042;
    #[derive(Default)]
    struct PetWorld {
        created: Vec<EntityCreation>,
        removed: Vec<u32>,
    }
    impl World for PetWorld {
        fn create_entity(&mut self, _: Site, creation: EntityCreation) -> Option<u32> {
            self.created.push(creation);
            Some(PET)
        }
        fn destroy_entity(&mut self, _: Site, entity: u32) -> bool {
            self.removed.push(entity);
            true
        }
    }
    let graphs = store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStatePet",
                Some(0),
                json!({
                    "m_entityDefinition":{"$":"STU_8556841E",
                        "m_entityDef":"0x040000000000011A"},
                    "m_B3019338":var(38,false),
                    "m_onBeginPlug":plug(&[(2,"m_inPlug")],&[]),
                }),
            ),
            node(
                2,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(100,false), "m_value":var(38,false)}),
            ),
            node(
                3,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000002"},
                    "m_outPlug":plug(&[(1,ABORT_PLUG)],&[]),
                }),
            ),
        ],
        json!([1]),
        json!([0, 3]),
    )]);
    let graphs = Arc::new(graphs);
    let start = |world: &mut PetWorld| {
        Component::start(
            Arc::clone(&graphs),
            42,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            world,
            MAX_INIT_WORK,
        )
        .unwrap()
    };
    let mut world = PetWorld::default();
    let mut retiring = start(&mut world);
    let with: Arc<[(u32, Variables)]> = Arc::from([(PET, Variables::new())]);
    let without: Arc<[(u32, Variables)]> = Arc::from([]);
    retiring
        .foreign_snapshot_changed(&[], &with, &mut world)
        .unwrap();
    assert!(retiring.snapshot().unwrap().instances[&1].states[&0].active);
    retiring
        .foreign_snapshot_changed(&with, &without, &mut world)
        .unwrap();
    assert!(!retiring.snapshot().unwrap().instances[&1].states[&0].active);
    assert!(world.removed.is_empty());

    let mut world = PetWorld::default();
    let mut component = start(&mut world);
    assert_eq!(world.created.len(), 1);
    assert_eq!(world.created[0].definition, 0x0400_0000_0000_011a);
    assert_eq!(variable(&component, 100), Value::Entity(PET));
    assert!(world.removed.is_empty());
    component
        .queue_message(1, 0x0240_0000_0000_0002, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    assert_eq!(world.removed, [PET]);
    assert!(!component.snapshot().unwrap().instances[&1].states[&0].active);
}

#[derive(Default)]
struct NativeCreates {
    requests: Vec<(Site, EntityCreation)>,
    refuse: bool,
}

impl World for NativeCreates {
    fn position(&mut self, entity: u32) -> [f64; 3] {
        assert_eq!(entity, 42);
        [4.0, 5.0, 6.0]
    }

    fn create_entity(&mut self, site: Site, creation: EntityCreation) -> Option<u32> {
        self.requests.push((site, creation));
        (!self.refuse).then_some(0x8000_1234)
    }
}

fn native_create(fields: Json, world: &mut NativeCreates) -> Component {
    let mut action = node(1, "STU_B6E3C77D", None, fields);
    action["fields"]["m_ADEB6E05"] = json!(1);
    action["fields"]["m_outPlug"] = plug(&[(2, "m_inPlug")], &[]);
    Component::start(
        Arc::new(store(vec![graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1, "m_inPlug")], &[])}),
                ),
                action,
                node(
                    2,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({"m_out_Var":var(12, false), "m_value":true}),
                ),
            ],
            json!([]),
            json!([0]),
        )])),
        42,
        Variables::from([(40, Value::Entity(84))]),
        vec![Root::new(1, 42)],
        0,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

#[test]
fn native_creation_preserves_controller_source_axes_and_output_scope() {
    for entity_output in [false, true] {
        let mut world = NativeCreates::default();
        let component = native_create(
            json!({
                "m_entityDefinition":{"$":"STU_8556841E","m_entityDef":"0x0400000000000932"},
                "m_D749D7D8":{"$":"STU_B5A0CAF0"},
                "m_AA26E7DD":var(40, true),
                "m_position":{"$":"STU_B5A0CAF0"},
                "m_552BADA4":{"$":"STUConfigVarVec3","m_value":{"X":0.0,"Y":1.0,"Z":0.0}},
                "m_AD8E614B":{"$":"STUConfigVarVec3","m_value":{"X":1.0,"Y":0.0,"Z":0.0}},
                "m_B3019338":var(38, entity_output),
            }),
            &mut world,
        );
        assert_eq!(world.requests.len(), 1);
        assert_eq!(world.requests[0].0.entity, 42);
        assert_eq!(
            world.requests[0].1,
            EntityCreation {
                definition: 0x0400_0000_0000_0932,
                position: Some([4.0, 5.0, 6.0]),
                possessor: Some(42),
                owner: Some(84),
                up: Some([0.0, 1.0, 0.0]),
                forward: Some([1.0, 0.0, 0.0]),
                native_fields: BTreeMap::new(),
            }
        );
        let snapshot = component.snapshot().unwrap();
        let output = if entity_output {
            &snapshot.variables[&38]
        } else {
            &snapshot.instances[&1].variables[&38]
        };
        assert_eq!(*output, Value::Entity(0x8000_1234));
        assert_eq!(variable(&component, 12), Value::Bool(true));
        assert!(snapshot.initialization_complete());
    }
}

#[test]
fn native_creation_keeps_unknown_options_visible_and_does_not_continue_on_refusal() {
    let fields = json!({
        "m_entityDefinition":{"$":"STU_8556841E","m_entityDef":"0x04000000000025C3"},
        "m_CA734729":true,
        "m_B36D0FDD":true,
        "m_B3019338":var(512, true),
    });
    for refuse in [false, true] {
        let mut world = NativeCreates {
            refuse,
            ..Default::default()
        };
        let component = native_create(fields.clone(), &mut world);
        assert_eq!(
            world.requests[0].1.native_fields,
            BTreeMap::from([
                (0xca73_4729, Value::Bool(true)),
                (0xb36d_0fdd, Value::Bool(true)),
            ])
        );
        let snapshot = component.snapshot().unwrap();
        for name in ["m_CA734729", "m_B36D0FDD"] {
            assert!(snapshot.diagnostics.iter().any(
                |diagnostic| matches!(diagnostic.issue, Issue::UnsupportedField(field) if field == name)
            ));
        }
        assert_eq!(
            variable(&component, 12),
            if refuse {
                Value::Null
            } else {
                Value::Bool(true)
            }
        );
        assert_eq!(
            snapshot.variables.get(&512),
            (!refuse).then_some(&Value::Entity(0x8000_1234))
        );
    }
}

#[test]
fn native_revival_evaluates_optional_position_and_heading_for_each_target() {
    #[derive(Default)]
    struct Revivals(Vec<(u32, RevivePlacement)>);
    impl World for Revivals {
        fn revive(&mut self, _site: Site, body: u32, placement: RevivePlacement) -> bool {
            self.0.push((body, placement));
            true
        }
    }
    for (position, heading, expected) in [
        (Json::Null, Json::Null, RevivePlacement::default()),
        (
            var(21, true),
            Json::Null,
            RevivePlacement {
                position: Some([12.0, 3.0, -7.0]),
                heading: None,
            },
        ),
        (
            Json::Null,
            var(22, true),
            RevivePlacement {
                position: None,
                heading: Some(90.0),
            },
        ),
        (
            var(21, true),
            var(22, true),
            RevivePlacement {
                position: Some([12.0, 3.0, -7.0]),
                heading: Some(90.0),
            },
        ),
    ] {
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1, "m_inPlug")], &[])}),
                ),
                node(
                    1,
                    "STU_621AF478",
                    None,
                    json!({
                        "m_targets":var(20, true),
                        "m_16432044":position,
                        "m_6447237A":heading,
                        "m_outPlug":plug(&[(2, "m_inPlug")], &[]),
                    }),
                ),
                node(
                    2,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({"m_out_Var":var(12, false), "m_value":true}),
                ),
            ],
            json!([]),
            json!([0]),
        )]));
        let mut world = Revivals::default();
        let variables = Variables::from([
            (20, Value::Array(vec![Value::Entity(42), Value::Entity(43)])),
            (21, Value::Vector([12.0, 3.0, -7.0])),
            (22, Value::Float(90.0)),
        ]);
        let component = Component::start(
            graphs,
            42,
            variables,
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert!(component.snapshot().unwrap().initialization_complete());
        assert_eq!(variable(&component, 12), Value::Bool(true));
        assert_eq!(world.0, [(42, expected), (43, expected)]);
    }
    assert!(!EmptyWorld.revive(
        Site {
            entity: 42,
            instance: 1,
            graph: 42,
            node: None,
        },
        42,
        RevivePlacement::default()
    ));
}
