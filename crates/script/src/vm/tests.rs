use super::*;

use crate::{player::PlayerWorld, weapons::DamageTags};
use lucy_content::{heroes::SOLDIER, maps::PRACTICE_RANGE_MODE};
use serde_json::json;

/// Soldier: 76's body (`006E.075` `m_gameplayEntity`).
const SOLDIER_BODY: u64 = 0x0400_0000_0000_03cf;

mod auras;
mod blink;
mod death_cam;
mod entities;
mod flow;
mod health;
mod health_pools;
mod messages;
mod motions;
mod move_to;
mod placement;
mod placement_probes;
mod placement_prompt;
mod rays;
mod recall;
mod teleport;
mod track;
mod voice;

/// Quick Draw's actual emote pose channels drive `023A`'s Watch nodes,
/// which send `17E9`/`17EA` to the existing `01D2` weapon graph. No test
/// injects either ammo message or writes a weapon variable.
#[test]
#[ignore = "requires the derived 104319 statescript catalog and animation samples"]
fn quick_draw_runs_its_authored_unload_and_each_insert_message() {
    use crate::wheel::{ACTION_PARAMETER, FLAG_PARAMETER, SELECTION_MESSAGE};
    use lucy_wire::entity::WheelLoadout;

    const BODY: u64 = 0x0400_0000_0000_02a3;
    const QUICK_DRAW: u64 = 0x0250_0000_0000_4c8c;
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let body = &graphs.bodies()[&BODY];
    let hero = lucy_core::guid::parse_guid(body.hero.as_deref().unwrap()).unwrap();
    let cosmetics = graphs.wheel_cosmetics(&WheelLoadout {
        emotes: [QUICK_DRAW; 4],
        ..WheelLoadout::default()
    });
    let alias = cosmetics.emote_aliases[0];
    let tree = cosmetics.emote_blend_trees[0];
    assert_eq!(
        (alias, tree),
        (0x0c80_0000_0000_045c, 0x0040_0000_0000_0d30)
    );
    let length = graphs
        .anim_lengths()
        .length(BODY, &[tree], alias, 0)
        .unwrap();
    let emote_frames = (length * 1000.0 / 16.0).ceil() as u32 + 40;
    let ammo_var = Variable {
        scope: Scope::Instance,
        id: 53,
    };

    for spent in [0, 2] {
        let mut world = PlayerWorld::new(
            Arc::clone(&graphs),
            0xa000_0100,
            0xa000_0101,
            TEAM_ONE,
            PRACTICE_RANGE_MODE,
            hero,
        );
        world.pool_types_known = true;
        world.target_tags = body.target_tags.clone();
        world.cosmetics = cosmetics.clone();
        let mut component = Component::start(
            Arc::clone(&graphs),
            world.entity,
            player_entity_variables(body, 225.0, 225.0),
            player_roots(body, &graphs).unwrap(),
            999,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.advance_frame(999, &mut world).unwrap();
        let weapon = *component
            .snapshot()
            .unwrap()
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x01d2)
            .unwrap()
            .0;
        for frame in 1000..1100 {
            component
                .advance_command(
                    Command {
                        frame,
                        buttons: u32::from(spent != 0 && matches!(frame, 1000 | 1040)),
                        ..Command::default()
                    },
                    &mut world,
                )
                .unwrap();
        }
        assert_eq!(
            expr::to_float(&component.resolved_variable(weapon, ammo_var).unwrap()),
            6.0 - f64::from(spent)
        );
        let mut frame = 1100;
        // A second play checks named-channel and Watch lifecycle reset.
        for _ in 0..2 {
            component
                .receive_message(
                    0,
                    SELECTION_MESSAGE,
                    Variables::from([
                        (ACTION_PARAMETER, Value::Asset(0x0a90_0000_0000_01a1)),
                        (FLAG_PARAMETER, Value::Bool(false)),
                    ]),
                    &mut world,
                )
                .unwrap();
            let mut zero = false;
            let mut previous = None;
            let mut inserted = Vec::new();
            for _ in 0..emote_frames {
                component
                    .advance_command(
                        Command {
                            frame,
                            ..Command::default()
                        },
                        &mut world,
                    )
                    .unwrap();
                frame += 1;
                let ammo = expr::to_float(&component.resolved_variable(weapon, ammo_var).unwrap());
                if ammo == 0.0 {
                    zero = true;
                } else if zero && previous.is_some_and(|previous| ammo > previous) {
                    inserted.push(ammo);
                }
                previous = Some(ammo);
                assert!(
                    component.snapshot().unwrap().diagnostics.is_empty(),
                    "{:?}",
                    component.snapshot().unwrap().diagnostics
                );
            }
            assert!(zero, "the authored unload reaches zero");
            assert_eq!(inserted, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
            assert!(
                !component
                    .snapshot()
                    .unwrap()
                    .instances
                    .values()
                    .any(|instance| instance.graph == 0x023a)
            );
        }
        component
            .advance_command(
                Command {
                    frame,
                    buttons: 1,
                    ..Command::default()
                },
                &mut world,
            )
            .unwrap();
        assert_eq!(
            expr::to_float(&component.resolved_variable(weapon, ammo_var).unwrap()),
            5.0
        );
    }
}

#[test]
fn body_roles_contribute_only_the_authored_character_categories() {
    // Hook/Whip require4000 for characters; Duplicate additionally requires40000.
    assert_eq!(body_category_bits(BodyRole::Hero), 0x4_4000);
    assert_eq!(body_category_bits(BodyRole::TrainingBot), 0x4000);
    assert_eq!(body_category_bits(BodyRole::Actor), 0);
    for role in [BodyRole::Hero, BodyRole::TrainingBot, BodyRole::Actor] {
        assert_eq!(body_category_bits(role) & 0x1_0041, 0);
    }
}

#[test]
fn character_categories_keep_hook_and_whip_obstacles_separate() {
    let hero = 0x1_0041 | body_category_bits(BodyRole::Hero);
    let bot = 0x1_0041 | body_category_bits(BodyRole::TrainingBot);
    let obstacle = 0x1_0000 | body_category_bits(BodyRole::Actor);
    let logical_actor = body_category_bits(BodyRole::Actor);
    assert_eq!(
        [hero, bot, obstacle, logical_actor],
        [0x5_4041, 0x1_4041, 0x1_0000, 0]
    );
    for character in [hero, bot] {
        // 01C8/17 and1259/11: any64, all4000, exclude dead/shielded.
        assert_ne!(character & 0x40, 0);
        assert_eq!(character & 0x4000, 0x4000);
        assert_eq!(character & 0x94, 0);
        // Their independent obstacle rays exclude kind1 characters.
        assert_ne!(character & 1, 0);
    }
    assert_eq!(obstacle & 1, 0);
    assert_ne!(obstacle & 0x1_4080, 0);
    assert_eq!(logical_actor & 0x1_4080, 0);
}

pub(super) fn node(position: u16, class: &str, state: Option<u16>, mut fields: Json) -> Json {
    fields["m_2BBEEAB8"] = json!(state.is_some());
    fields["m_ADEB6E05"] = json!(
        class.contains("Action")
            || matches!(class, "STU_12F5D52D" | "STU_22926252" | "STU_57692020")
    );
    json!({
        "pos":position, "class":class, "uid":position, "rid":position, "remote":-1,
        "state":state, "client_only":false, "server_only":false, "fields":fields,
    })
}

pub(super) fn graph(index: u32, nodes: Vec<Json>, states: Json, entries: Json) -> Json {
    json!({
        "index":index, "items":nodes.len(), "nodes":nodes, "states":states,
        "entries":entries, "remote":[], "sync_vars":[], "containers":{},
        "unknown_nodes":[], "fields":{},
        "header":{
            "m_nodesBitCount":4, "m_statesBitCount":4, "m_remoteSyncNodesBitCount":4,
            "m_syncVarsBitCount":4
        }
    })
}

pub(super) fn store(graphs: Vec<Json>) -> GraphStore {
    GraphStore::from_json(
        &serde_json::to_vec(&json!({
            "version":1, "graphs":graphs, "bodies":{}, "missing":[]
        }))
        .unwrap(),
    )
    .unwrap()
}

pub(super) fn plug(links: &[(u16, &str)], states: &[u16]) -> Json {
    json!({"$":"Plug","links":links,"m_FF3DAF1E":states})
}

fn var(id: u32, entity: bool) -> Json {
    json!({"$":"STUConfigVarDynamic","m_identifier":id,"m_60DB8F99":entity})
}

fn parent_var(id: u32) -> Json {
    json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[10,1,0,0], "m_dynamicVars":[var(id, false)]
    }})
}

#[test]
fn bridge_forwards_input_only_between_begin_and_abort() {
    let message = |position, input| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":format!("0x024000000000{position:04X}")},
                "m_outPlug":plug(&[(0,input)], &[]),
            }),
        )
    };
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STU_7B9E8909",
                Some(0),
                json!({"m_outPlug":plug(&[(1,"m_inPlug")], &[])}),
            ),
            node(
                1,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(100,true), "m_value":true}),
            ),
            message(2, "m_inPlug"),
            message(3, "m_beginPlug"),
            message(4, ABORT_PLUG),
        ],
        json!([0]),
        json!([2, 3, 4]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    for (message, active, activation, forwarded) in [
        (2, false, 0, false),
        (3, true, 1, false),
        (2, true, 1, true),
        (2, true, 1, true),
        (4, false, 1, false),
        (2, false, 1, false),
    ] {
        component
            .set_entity_variable(100, Value::Bool(false), &mut EmptyWorld)
            .unwrap();
        component
            .queue_message(1, 0x0240_0000_0000_0000 | message, Variables::new())
            .unwrap();
        component.run_now(&mut EmptyWorld).unwrap();
        let snapshot = component.snapshot().unwrap();
        let state = &snapshot.instances[&1].states[&0];
        assert_eq!((state.active, state.activation), (active, activation));
        assert_eq!(snapshot.variables[&100], Value::Bool(forwarded));
        assert!(snapshot.initialization_complete());
    }
}

#[test]
fn movement_camera_registration_is_strict_and_projects_until_its_graph_ends_it() {
    use crate::{
        codecs::CodecTable,
        snapshot::{SnapshotEncoder, View},
    };
    struct Strict;
    impl World for Strict {
        fn unknowns(&self) -> Unknowns {
            Unknowns::Refuse
        }
    }
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(1, "STU_4773DA56", Some(0), json!({})),
            on_message(2, 1, 1, ABORT_PLUG),
        ],
        json!([1]),
        json!([0, 2]),
    )]));
    let codecs = CodecTable::client();
    let encoder = SnapshotEncoder::new(&graphs, &codecs);
    let mut world = Strict;
    let mut component = start(Arc::clone(&graphs), 100, &mut world);
    for frame in [100, 400] {
        component.advance_frame(frame, &mut world).unwrap();
        let snapshot = component.snapshot().unwrap();
        assert!(snapshot.initialization_complete());
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot.assumptions.is_empty(),
            "{:?}",
            snapshot.assumptions
        );
        let state = &snapshot.instances[&1].states[&0];
        assert!(state.active);
        assert_eq!(state.activation, 1);
        assert_eq!(state.kind, StateKind::Plain);
        for view in [View::Owner, View::Observer] {
            let projected = encoder.project(snapshot, view).unwrap();
            if view == View::Owner {
                assert!(projected.state(1, 0).unwrap().is_active());
                assert!(projected.state_payload(1, 0).unwrap().is_empty());
            } else {
                // The native marker has no remote-sync slot.
                assert!(projected.state(1, 0).is_none());
            }
            encoder.full(&projected).unwrap();
        }
    }
    message(&mut component, 1, &mut world);
    let snapshot = component.snapshot().unwrap();
    assert!(!snapshot.instances[&1].states[&0].active);
    assert!(snapshot.diagnostics.is_empty());
    assert!(snapshot.assumptions.is_empty());
    // An activated state keeps an explicit off row for its owner (main's
    // stopped-row projection, 1b40f8e5); observers never had a slot.
    let projected = encoder.project(snapshot, View::Owner).unwrap();
    assert!(!projected.state(1, 0).unwrap().is_active());
    assert!(projected.state_payload(1, 0).unwrap().is_empty());
    encoder.full(&projected).unwrap();
    let projected = encoder.project(snapshot, View::Observer).unwrap();
    assert!(projected.state(1, 0).is_none());
    encoder.full(&projected).unwrap();
}

#[test]
fn client_subgraph_controller_keeps_its_branch_off_the_server() {
    for client_only in [true, false] {
        let mut target = node(2, "STUStatescriptState", Some(1), json!({}));
        target["client_only"] = json!(client_only);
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
                    "STU_BD02E168",
                    Some(0),
                    json!({"m_5B10D01F":{
                        "$":"STU_904BFCEC","links":[[2, "m_beginPlug"]],"m_FF3DAF1E":[1]
                    }}),
                ),
                target,
            ],
            json!([1, 2]),
            json!([0]),
        )]);
        let snapshot = initialize(
            &graphs,
            0xa000_0100,
            Variables::new(),
            vec![Root::new(1, 42)],
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        let states = &snapshot.instances[&1].states;
        assert!(!states.contains_key(&1));
        if client_only {
            assert!(snapshot.initialization_complete());
            assert!(states[&0].active);
            assert_eq!(states[&0].kind, StateKind::Plain);
        } else {
            assert!(!states.contains_key(&0));
            assert!(matches!(
                snapshot.diagnostics.as_slice(),
                [Diagnostic { issue: Issue::UnsupportedState(class), .. }]
                    if class == "STU_BD02E168"
            ));
        }
    }
}

#[test]
fn networked_for_code_state_keeps_its_subgraph_lifetime() {
    for (server_only, flags) in [(false, 0), (true, 0), (false, 1)] {
        let mut for_code = node(
            1,
            "STU_CD46AF93",
            Some(0),
            json!({
                "m_DC897C87":1, "m_598E32D5":flags, "m_0582B0E4":0,
                "m_values":[{
                    "$":"STUStatescriptForCodeValue",
                    "m_identifier":"0x0D80000000000042",
                    "m_value":var(100,true),
                }],
                "m_subgraphPlug":plug(&[(2,"m_beginPlug")], &[1]),
            }),
        );
        for_code["remote"] = json!(0);
        for_code["server_only"] = json!(server_only);
        let mut fixture = graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1,"m_beginPlug")], &[])}),
                ),
                for_code,
                node(2, "STUStatescriptState", Some(1), json!({})),
                node(
                    3,
                    "STUStatescriptEntryGameMessage",
                    None,
                    json!({
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000003"},
                        "m_outPlug":plug(&[(1,ABORT_PLUG)], &[]),
                    }),
                ),
            ],
            json!([1, 2]),
            json!([0, 3]),
        );
        fixture["remote"] = json!([1]);
        let mut component = Component::start(
            Arc::new(store(vec![fixture])),
            42,
            Variables::from([(100, Value::Integer(5))]),
            vec![Root::new(1, 42)],
            0,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        let snapshot = component.snapshot().unwrap();
        let states = &snapshot.instances[&1].states;
        if server_only {
            assert!(states.is_empty());
            assert!(matches!(
                snapshot.diagnostics.as_slice(),
                [Diagnostic { issue: Issue::UnsupportedState(class), .. }]
                    if class == "STU_CD46AF93"
            ));
            continue;
        }
        assert!(snapshot.initialization_complete());
        assert!(states[&0].active && states[&1].active);
        assert_eq!(states[&0].kind, StateKind::Plain);
        assert!(!snapshot.variables.contains_key(&0x42));
        // The transport form (`0CBB`'s phase rows) runs as the plain one,
        // with its transport step recorded as not run.
        assert_eq!(
            snapshot
                .assumptions
                .iter()
                .map(|assumption| assumption.class.as_str())
                .collect::<Vec<_>>(),
            if flags == 1 {
                vec!["STU_CD46AF93"]
            } else {
                Vec::new()
            }
        );
        component
            .queue_message(1, 0x0240_0000_0000_0003, Variables::new())
            .unwrap();
        component.run_now(&mut EmptyWorld).unwrap();
        let snapshot = component.snapshot().unwrap();
        let states = &snapshot.instances[&1].states;
        assert!(!states[&0].active && !states[&1].active);
    }
}

/// `STU_295F1CDE` reads the entity's ForCode row `254B` (`0033` st13's
/// `valueOr(#9527e, 1.0)`, evaluated when read: 0x7FF789B2BBB0 →
/// 0x7FF789C6ACC0); without a registering state or owner row it returns 1.0
/// (`0x7FF789B2BE56`..`0x7FF789B2BE9D`).
#[test]
fn the_barrier_scale_reads_the_entitys_for_code_row() {
    let scale = |registered: bool, variables: Variables| {
        let read = node(
            2,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var":var(200, false), "m_value":{"$":"STU_295F1CDE","m_EE729DCB":0}}),
        );
        let mut for_code = node(
            1,
            FOR_CODE_SYNCED,
            Some(0),
            json!({
                "m_DC897C87":1, "m_598E32D5":0, "m_0582B0E4":0,
                "m_values":[{
                    "$":"STUStatescriptForCodeValue",
                    "m_identifier":"0x0D8000000000254B",
                    "m_value":{"$":"STU_91EFD5B1", "m_value":var(9527, true),
                        "m_default":{"$":"STUConfigVarFloat","m_value":1.0}},
                }],
                "m_onBeginPlug":plug(&[(2, "m_inPlug")], &[]),
            }),
        );
        for_code["remote"] = json!(0);
        let (begin, states) = if registered {
            (vec![(1, "m_beginPlug")], json!([1]))
        } else {
            (vec![(2, "m_inPlug")], json!([]))
        };
        let mut fixture = graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&begin, &[])}),
                ),
                for_code,
                read,
            ],
            states,
            json!([0]),
        );
        fixture["remote"] = json!([1]);
        Component::start(
            Arc::new(store(vec![fixture])),
            42,
            variables,
            vec![Root::new(1, 42)],
            0,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap()
    };
    let set = scale(true, Variables::from([(9527, Value::Float(1.5))]));
    let snapshot = set.snapshot().unwrap();
    assert_eq!(
        snapshot.instances[&1].variables.get(&200),
        Some(&Value::Float(1.5)),
        "{:?}",
        snapshot.diagnostics
    );
    let unset = scale(true, Variables::new());
    assert_eq!(
        unset.snapshot().unwrap().instances[&1].variables.get(&200),
        Some(&Value::Float(1.0))
    );
    let unregistered = scale(false, Variables::new());
    assert_eq!(
        unregistered.snapshot().unwrap().instances[&1]
            .variables
            .get(&200),
        Some(&Value::Float(1.0))
    );
}

#[test]
fn movement_sample_updates_only_changed_authored_outputs() {
    struct SampleWorld(Option<u16>);
    impl World for SampleWorld {
        fn movement_sample(&self, _: Site) -> Option<u16> {
            self.0
        }
    }

    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({
                    "m_outPlug":plug(&[(1,"m_beginPlug")], &[])
                }),
            ),
            node(
                1,
                "STU_96F1DBCF",
                Some(0),
                json!({
                    "m_49F4B33C":var(100,true),
                    "m_103A8581":var(101,false),
                    "m_subgraphPlug":plug(&[(2,"m_beginPlug")], &[1])
                }),
            ),
            node(
                2,
                "STUStatescriptStateBooleanSwitch",
                Some(1),
                json!({
                    "m_condition":var(100,true)
                }),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    );
    let graphs = Arc::new(store(vec![fixture]));
    let start = |world: &mut SampleWorld| {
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
    let mut world = SampleWorld(Some(2));
    let mut component = start(&mut world);
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.initialization_complete());
    let owner = &snapshot.instances[&1];
    assert_eq!(owner.states[&0].kind, StateKind::MovementSample(2));
    assert_eq!(owner.states[&1].kind, StateKind::BooleanSwitch(true));
    assert_eq!(snapshot.variables[&100], Value::Bool(true));
    assert!(!owner.variables.contains_key(&101));

    world.0 = Some(1 | (1 << 6));
    component.advance_frame(1, &mut world).unwrap();
    let snapshot = component.snapshot().unwrap();
    let owner = &snapshot.instances[&1];
    assert_eq!(owner.states[&0].kind, StateKind::MovementSample(65));
    assert_eq!(owner.states[&1].kind, StateKind::BooleanSwitch(false));
    assert_eq!(snapshot.variables[&100], Value::Bool(false));
    assert_eq!(owner.variables[&101], Value::Bool(true));

    world.0 = Some(0);
    component.advance_frame(2, &mut world).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert_eq!(
        snapshot.instances[&1].states[&0].kind,
        StateKind::MovementSample(0)
    );
    assert_eq!(snapshot.instances[&1].variables[&101], Value::Bool(false));

    let unsupported = start(&mut SampleWorld(None));
    assert!(matches!(
        unsupported.snapshot().unwrap().diagnostics.as_slice(),
        [Diagnostic {
            issue: Issue::UnsupportedField("owner movement sample"),
            ..
        }]
    ));
}

/// The client's sampler (`0x7FF789C4D420`) follows the landing plug and then
/// the takeoff plug when the body was airborne at both samples but landed
/// and left again in between (air ticks back at 0), and neither while it
/// just stays airborne or a gap repeats the record.
#[test]
fn movement_sample_follows_both_plugs_when_the_body_lands_and_leaves_between_samples() {
    struct SampleWorld {
        sample: u16,
        restarted: bool,
    }
    impl World for SampleWorld {
        fn movement_sample(&self, _: Site) -> Option<u16> {
            Some(self.sample)
        }
        fn movement_restarted(&self, _: Site) -> bool {
            self.restarted
        }
    }
    let set = |position, identifier, value: i64| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var":var(identifier,true), "m_value":value}),
        )
    };
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")], &[])}),
            ),
            node(
                1,
                "STU_96F1DBCF",
                Some(0),
                json!({
                    "m_49F4B33C":var(100,true),
                    "m_2102C541":plug(&[(2,"m_inPlug")], &[]),
                    "m_E37BC6C2":plug(&[(3,"m_inPlug")], &[])
                }),
            ),
            set(2, 200, 1),
            set(3, 200, 2),
        ],
        json!([1]),
        json!([0]),
    );
    let graphs = Arc::new(store(vec![fixture]));
    let mut world = SampleWorld {
        sample: 1,
        restarted: false,
    };
    let mut component = Component::start(
        Arc::clone(&graphs),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    let mark = |component: &Component| component.snapshot().unwrap().variables.get(&200).cloned();
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(mark(&component), None, "airborne, still in the air");

    world.restarted = true;
    component.advance_frame(2, &mut world).unwrap();
    assert_eq!(
        mark(&component),
        Some(Value::Integer(2)),
        "landing, then takeoff"
    );

    component.advance_frame(3, &mut world).unwrap();
    world.sample = 2;
    world.restarted = false;
    component.advance_frame(4, &mut world).unwrap();
    assert_eq!(mark(&component), Some(Value::Integer(1)), "landed");
}

#[test]
fn instance_exit_drains_in_order_and_finishes_the_linked_parent() {
    let entry = |links: &[(u16, &str)]| {
        node(
            0,
            "STUStatescriptEntry",
            None,
            json!({"m_outPlug":plug(links, &[])}),
        )
    };
    let mark = |position, identifier| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({
                "m_out_Var":var(identifier,true), "m_value":true
            }),
        )
    };
    let subscript = |position, raw, child: u16, keep_parent| {
        node(
            position,
            "STU_37D754C8",
            Some(raw),
            json!({
                "m_36F7B64C":{"m_36F7B64C":{"m_C974E369":{
                    "m_graph":format!("0x058000000000{child:04X}")
                }}},
                "m_24AB04BB":keep_parent
            }),
        )
    };
    let child = graph(
        43,
        vec![
            entry(&[
                (1, "m_beginPlug"),
                (2, "m_beginPlug"),
                (3, "m_inPlug"),
                (4, "m_beginPlug"),
            ]),
            node(
                1,
                "STUStatescriptStateWait",
                Some(0),
                json!({
                    "m_timeout":{"$":"STUConfigVarFloat","m_value":1.0},
                    "m_onBeginPlug":plug(&[(5,"m_inPlug")], &[]),
                    "m_onAbortPlug":plug(&[(6,"m_inPlug")], &[]),
                    "m_onEndPlug":plug(&[(6,"m_inPlug")], &[])
                }),
            ),
            subscript(2, 1, 44, false),
            node(
                3,
                "STU_22926252",
                None,
                json!({"m_outPlug":plug(&[(7,"m_inPlug")], &[])}),
            ),
            node(
                4,
                "STUStatescriptState",
                Some(2),
                json!({"m_onBeginPlug":plug(&[(8,"m_inPlug")], &[])}),
            ),
            mark(5, 100),
            mark(6, 101),
            mark(7, 102),
            mark(8, 103),
        ],
        json!([1, 2, 4]),
        json!([0]),
    );
    let grandchild = graph(
        44,
        vec![entry(&[(1, "m_inPlug")]), mark(1, 104)],
        json!([]),
        json!([0]),
    );
    for keep_parent in [false, true] {
        let mut owner = subscript(1, 0, 43, keep_parent);
        owner["fields"]["m_onFinishedPlug"] = plug(&[(2, "m_inPlug")], &[]);
        owner["fields"]["m_onAbortPlug"] = plug(&[(3, "m_inPlug")], &[]);
        let parent = graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                owner,
                mark(2, 105),
                mark(3, 106),
            ],
            json!([1]),
            json!([0]),
        );
        let snapshot = initialize(
            &store(vec![parent, child.clone(), grandchild.clone()]),
            42,
            Variables::new(),
            vec![Root::new(1, 42)],
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        assert_eq!(snapshot.instances.keys().copied().collect::<Vec<_>>(), [1]);
        assert!(snapshot.pending_timers.is_empty());
        let state = &snapshot.instances[&1].states[&0];
        assert_eq!(state.active, keep_parent);
        assert_eq!(state.kind, StateKind::SubScript { child: None });
        let mut expected = Variables::from([(100, Value::Bool(true)), (102, Value::Bool(true))]);
        if !keep_parent {
            expected.insert(105, Value::Bool(true));
        }
        assert_eq!(snapshot.variables, expected);
    }
}

#[test]
fn server_no_ops_run_what_follows_and_assumed_ones_are_recorded() {
    let action = |position, class: &str, next: u16| {
        node(
            position,
            class,
            None,
            json!({"m_outPlug":plug(&[(next, "m_inPlug")], &[])}),
        )
    };
    let mark = |position, identifier| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var":var(identifier,true), "m_value":true}),
        )
    };
    let graph = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_inPlug"), (3, "m_inPlug"), (5, "m_inPlug")], &[])}),
            ),
            action(1, "STUStatescriptActionEffect", 2),
            mark(2, 100),
            action(3, "STU_E9694EFD", 4),
            mark(4, 101),
            action(5, "STU_6E5C5F66", 6),
            mark(6, 102),
        ],
        json!([]),
        json!([0]),
    );
    let snapshot = initialize(
        &store(vec![graph]),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(
        snapshot.variables,
        Variables::from([
            (100, Value::Bool(true)),
            (101, Value::Bool(true)),
            (102, Value::Bool(true))
        ])
    );
    // Only the unnamed action is an assumption; the effect and STU_6E5C5F66
    // (trace data only, upstream's research) are known no-ops.
    let assumed: Vec<_> = snapshot
        .assumptions
        .iter()
        .map(|item| (item.site.node, item.class.as_str(), item.answer))
        .collect();
    assert_eq!(assumed, [(Some(3), "STU_E9694EFD", "no-op")]);
}

/// Debug builds refuse unknown graph content; release builds do what the
/// Python reference did and record it.
#[test]
fn unknown_content_is_refused_or_tolerated_like_the_python_reference() {
    struct Tolerant;
    impl World for Tolerant {
        fn unknowns(&self) -> Unknowns {
            Unknowns::Tolerate
        }
    }

    let mark = |position, identifier| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var":var(identifier,true), "m_value":true}),
        )
    };
    let graph = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(
                    &[(1, "m_inPlug"), (3, "m_beginPlug"), (4, "m_inPlug")],
                    &[],
                )}),
            ),
            node(
                1,
                "STU_00000001",
                None,
                json!({"m_outPlug":plug(&[(2, "m_inPlug")], &[])}),
            ),
            mark(2, 100),
            node(3, "STU_00000002", Some(0), json!({})),
            node(
                4,
                "STU_3387AB5D",
                None,
                json!({
                    "m_condition":{"$":"STU_00000003"},
                    "m_truePlug":plug(&[(5, "m_inPlug")], &[]),
                    "m_falsePlug":plug(&[(6, "m_inPlug")], &[]),
                }),
            ),
            mark(5, 101),
            mark(6, 102),
        ],
        json!([3]),
        json!([0]),
    );
    let graphs = store(vec![graph]);
    let refused = initialize(
        &graphs,
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let refused: Vec<_> = refused
        .diagnostics
        .iter()
        .map(|item| (item.site.node, format!("{:?}", item.issue)))
        .collect();
    assert_eq!(
        refused,
        [
            (Some(1), r#"UnsupportedAction("STU_00000001")"#.into()),
            (
                Some(4),
                r#"Expression(UnsupportedConfig("STU_00000003"))"#.into()
            ),
            (Some(3), r#"UnsupportedState("STU_00000002")"#.into()),
        ]
    );

    let tolerated = initialize(
        &graphs,
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        &mut Tolerant,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(tolerated.initialization_complete());
    // The action's out plug ran, the state is on, and the unknown condition
    // read as null, so the false branch ran.
    assert_eq!(
        tolerated.variables,
        Variables::from([(100, Value::Bool(true)), (102, Value::Bool(true))])
    );
    assert_eq!(tolerated.instances[&1].states[&0].kind, StateKind::Plain);
    let assumed: Vec<_> = tolerated
        .assumptions
        .iter()
        .map(|item| (item.site.node, item.class.as_str(), item.answer))
        .collect();
    assert_eq!(
        assumed,
        [
            (Some(1), "STU_00000001", "follows its out plug"),
            (Some(4), "STU_00000003", "null"),
            (Some(3), "STU_00000002", "plain state"),
        ]
    );
}

#[test]
fn target_tag_releases_on_abort_and_subscript_teardown() {
    #[derive(Default)]
    struct TagWorld(Vec<(TargetTagEffect, bool)>);

    impl World for TagWorld {
        fn set_target_tag_effect(
            &mut self,
            _: Site,
            effect: TargetTagEffect,
            active: bool,
        ) -> bool {
            self.0.push((effect, active));
            true
        }
    }

    const ABORT: u64 = 0x0240_0000_0000_0002;
    const RESTART: u64 = 0x0240_0000_0000_0003;
    let entry = |position, message: Option<u64>, input| {
        let (class, mut fields) = match message {
            Some(message) => (
                "STUStatescriptEntryGameMessage",
                json!({"m_gameMessage":{"m_gameMessage":format!("0x{message:016X}")}}),
            ),
            None => ("STUStatescriptEntry", json!({})),
        };
        fields["m_outPlug"] = plug(&[(1, input)], &[]);
        node(position, class, None, fields)
    };
    let parent = graph(
        42,
        vec![
            entry(0, None, "m_beginPlug"),
            node(
                1,
                "STU_37D754C8",
                Some(0),
                json!({
                    "m_36F7B64C":{"m_36F7B64C":{"m_C974E369":{"m_graph":"0x058000000000002B"}}}
                }),
            ),
            entry(2, Some(ABORT), ABORT_PLUG),
        ],
        json!([1]),
        json!([0, 2]),
    );
    let child = graph(
        43,
        vec![
            entry(0, None, "m_beginPlug"),
            node(
                1,
                "STU_E56BA8D8",
                Some(0),
                json!({
                    "m_31714AFC":{"$":"STU_B5A0CAF0"},
                    "m_44D1BE94":{"$":"STU_357DABBB","m_7D7C86A1":"0x0D60000000000042"}
                }),
            ),
            entry(2, Some(ABORT), ABORT_PLUG),
            entry(3, Some(RESTART), "m_beginPlug"),
        ],
        json!([1]),
        json!([0, 2, 3]),
    );
    let effect = TargetTagEffect {
        entity: 42,
        tag: 0x0d60_0000_0000_0042,
        present: false,
    };
    let mut world = TagWorld::default();
    let mut component = Component::start(
        Arc::new(store(vec![parent, child])),
        effect.entity,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(component.snapshot().unwrap().initialization_complete());
    assert_eq!(world.0, [(effect, true)]);

    for (id, message) in [(2, ABORT), (2, RESTART), (1, ABORT)] {
        assert_eq!(
            component
                .queue_message(id, message, Variables::new())
                .unwrap(),
            1
        );
        component.run_now(&mut world).unwrap();
    }
    assert!(!component.snapshot().unwrap().instances.contains_key(&2));
    assert_eq!(
        world.0,
        [
            (effect, true),
            (effect, false),
            (effect, true),
            (effect, false)
        ]
    );
}

#[test]
fn base_health_pool_keeps_remaining_amount_before_on_end_and_restarts_fresh() {
    use crate::vitals::{Death, Vitals};

    struct PoolWorld(Vitals);
    impl World for PoolWorld {
        fn body_health(
            &self,
            _: Site,
            scope: HealthScope,
            kind: Option<PoolKind>,
            maximum: bool,
        ) -> Option<f64> {
            Some(self.0.scoped_amount(scope, kind, maximum))
        }

        fn add_health_pool(
            &mut self,
            _: Site,
            kind: PoolKind,
            maximum: f64,
            current: f64,
        ) -> Option<u32> {
            self.0.add_pool(kind, maximum, current)
        }

        fn health_pool_current(&self, _: Site, pool: u32) -> Option<f64> {
            self.0.pool_current(pool)
        }

        fn remove_health_pool(&mut self, _: Site, pool: u32) -> Option<f64> {
            self.0.remove_pool(pool)
        }
    }

    let entry = |position, class, message, input| {
        node(
            position,
            class,
            None,
            json!({
                "m_gameMessage": {"m_gameMessage":message},
                "m_outPlug": plug(&[(1, input)], &[])
            }),
        )
    };
    let flag = |value| json!({"$":"STUConfigVarBool","m_value":value});
    let owner = json!({"$":"STU_B5A0CAF0"});
    let fixture = graph(
        42,
        vec![
            entry(0, "STUStatescriptEntry", "", "m_beginPlug"),
            node(
                1,
                "STUStatescriptStateHealthPool",
                Some(0),
                json!({
                    "m_FA3ECC43":owner, "m_7E8B666C":0,
                    "m_amount":var(100,true), "m_BCFDD2E9":var(101,true),
                    "m_69A20070":{"$":"STU_FEDD683C","m_entity":owner},
                    "m_4895B8B6":flag(true), "m_64839023":flag(false), "m_0E8A5C8E":flag(false),
                    "m_CEAB19E8":var(102,true),
                    "m_onEndPlug":plug(&[(4,"m_inPlug")], &[])
                }),
            ),
            entry(
                2,
                "STUStatescriptEntryGameMessage",
                "0x0240000000000002",
                ABORT_PLUG,
            ),
            entry(
                3,
                "STUStatescriptEntryGameMessage",
                "0x0240000000000003",
                "m_beginPlug",
            ),
            node(
                4,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(101,true), "m_value":var(102,true)
                }),
            ),
        ],
        json!([1]),
        json!([0, 2, 3]),
    );
    let mut world = PoolWorld(Vitals::empty());
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::from([(100, Value::Float(200.0)), (101, Value::Float(175.0))]),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(component.snapshot().unwrap().initialization_complete());
    assert_eq!((world.0.total(), world.0.maximum()), (175.0, 200.0));
    world.0.damage(
        25.0,
        Death {
            time: 0.0,
            frame: 0,
            killer: 43,
        },
    );
    component
        .queue_message(1, 0x0240_0000_0000_0002, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.variables[&101], Value::Float(150.0));
    assert_eq!(snapshot.variables[&OWNER_HEALTH], Value::Float(0.0));
    assert!(!snapshot.instances[&1].states[&0].active);
    assert_eq!(world.0.total(), 0.0);
    component
        .queue_message(1, 0x0240_0000_0000_0003, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert_eq!(
        snapshot.instances[&1].states[&0].kind,
        StateKind::HealthPool { pool: Some(2) }
    );
    assert_eq!(snapshot.variables[&OWNER_HEALTH], Value::Float(150.0));
    assert_eq!(world.0.pool_current(1), None);
    assert_eq!(world.0.pool_current(2), Some(150.0));
    component
        .set_entity_variable(100, Value::Float(225.0), &mut world)
        .unwrap();
    component.run_now(&mut world).unwrap();
    assert_eq!(world.0.maximum(), 200.0);
    assert!(
        component
            .snapshot()
            .unwrap()
            .diagnostics
            .iter()
            .any(|diagnostic| {
                diagnostic.issue == Issue::UnsupportedField("changing health pool capacity")
            })
    );
}

fn delayed_switch_fixture(mut fields: Json) -> Arc<GraphStore> {
    fields["m_onTruePlug"] = plug(&[(6, "m_inPlug")], &[]);
    fields["m_onFalsePlug"] = plug(&[(7, "m_inPlug")], &[]);
    fields["m_trueSubgraphPlug"] = plug(&[(2, "m_beginPlug")], &[1]);
    fields["m_falseSubgraphPlug"] = plug(&[(3, "m_beginPlug")], &[2]);
    let entry = |position, input| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":format!("0x024000000000{position:04X}")},
                "m_outPlug":plug(&[(1,input)], &[]),
            }),
        )
    };
    let record_branch = |position, branch| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var":var(103,true), "m_value":branch}),
        )
    };
    Arc::new(store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(1, "STU_B591EBFE", Some(0), fields),
            node(2, "STUStatescriptState", Some(1), json!({})),
            node(3, "STUStatescriptState", Some(2), json!({})),
            entry(4, ABORT_PLUG),
            entry(5, "m_beginPlug"),
            record_branch(6, true),
            record_branch(7, false),
        ],
        json!([1, 2, 3]),
        json!([0, 4, 5]),
    )]))
}

fn assert_delayed_switch(component: &Component, branch: Option<bool>, timer: Option<(u64, u16)>) {
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    let states = &snapshot.instances[&1].states;
    assert!(states[&0].active);
    assert_eq!(
        states[&0].kind,
        StateKind::DelayedSwitch {
            current: branch == Some(true),
            undecided: branch.is_none(),
        },
    );
    assert_eq!(
        states.get(&1).is_some_and(|state| state.active),
        branch == Some(true)
    );
    assert_eq!(
        states.get(&2).is_some_and(|state| state.active),
        branch == Some(false)
    );
    if let Some(branch) = branch {
        assert_eq!(snapshot.variables[&103], Value::Bool(branch));
    }
    let expected: Vec<_> = timer
        .map(|(due_ms, parameter)| PendingTimer {
            due_ms,
            raw_state: 0,
            finish: false,
            parameter,
        })
        .into_iter()
        .collect();
    assert_eq!(
        snapshot
            .pending_timers
            .get(&1)
            .map_or(&[][..], Vec::as_slice),
        expected,
    );
}

#[test]
fn delayed_switch_uses_initial_override_and_asymmetric_interruptible_timers() {
    let mut component = Component::start(
        delayed_switch_fixture(json!({
            "m_418D9D9D": true,
            "m_BD83C8E6": var(100,true),
            "m_E8FC060D": var(101,true),
            "m_7130456B": 0.0259,
            "m_ED60694A": 0.04075,
        })),
        42,
        Variables::from([(100, Value::Bool(false)), (101, Value::Bool(false))]),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let write = |component: &mut Component, id, value| {
        component
            .set_entity_variable(id, Value::Bool(value), &mut EmptyWorld)
            .unwrap();
        component.run_now(&mut EmptyWorld).unwrap();
    };

    assert_delayed_switch(&component, Some(true), None);
    write(&mut component, 101, true);
    assert_delayed_switch(&component, Some(true), Some((40, SWITCH_TO_FALSE)));
    component.advance_frame(1, &mut EmptyWorld).unwrap();
    assert_delayed_switch(&component, Some(true), Some((40, SWITCH_TO_FALSE)));
    write(&mut component, 101, false);
    component.advance_frame(2, &mut EmptyWorld).unwrap();
    assert_delayed_switch(&component, Some(true), None);
    write(&mut component, 101, true);
    assert_delayed_switch(&component, Some(true), Some((87, SWITCH_TO_FALSE)));
    for frame in 3..=5 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
    }
    assert_delayed_switch(&component, Some(false), None);
    write(&mut component, 101, false);
    write(&mut component, 100, true);
    assert_delayed_switch(&component, Some(false), Some((120, SWITCH_TO_TRUE)));
    for frame in 6..=7 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
    }
    assert_delayed_switch(&component, Some(true), None);
}

#[test]
fn delayed_switch_polls_undecided_inputs_and_clears_timers_on_abort() {
    #[derive(Default)]
    struct Conditions {
        positive: bool,
        negative: bool,
    }

    impl World for Conditions {
        fn native(&mut self, _site: Site, config: &Json) -> Option<Value> {
            match config["$"].as_str()? {
                "test-delayed-positive" => Some(Value::Bool(self.positive)),
                "test-delayed-negative" => Some(Value::Bool(self.negative)),
                _ => None,
            }
        }
    }

    let mut world = Conditions::default();
    let mut component = Component::start(
        delayed_switch_fixture(json!({
            "m_308B8A80": true,
            "m_418D9D9D": true,
            "m_BD83C8E6": {"$":"test-delayed-positive"},
            "m_E8FC060D": {"$":"test-delayed-negative"},
            "m_7130456B": 0.075,
            "m_ED60694A": 0.001,
        })),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_delayed_switch(&component, None, None);
    assert!(!component.snapshot().unwrap().variables.contains_key(&103));
    world.positive = true;
    component.advance_frame(0, &mut world).unwrap();
    assert_delayed_switch(&component, None, Some((90, SWITCH_TO_TRUE)));
    world.positive = false;
    component.advance_frame(1, &mut world).unwrap();
    assert_delayed_switch(&component, None, Some((90, SWITCH_TO_TRUE)));
    world.negative = true;
    component.advance_frame(2, &mut world).unwrap();
    assert_delayed_switch(&component, None, Some((48, SWITCH_TO_FALSE)));
    component.advance_frame(3, &mut world).unwrap();
    assert_delayed_switch(&component, Some(false), None);

    world.positive = true;
    component.advance_frame(4, &mut world).unwrap();
    assert_delayed_switch(&component, Some(false), Some((154, SWITCH_TO_TRUE)));
    component
        .queue_message(1, 0x0240_0000_0000_0004, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.pending_timers.is_empty());
    assert!(!snapshot.instances[&1].states[&0].active);
    assert!(!snapshot.instances[&1].states[&2].active);

    world = Conditions::default();
    component
        .queue_message(1, 0x0240_0000_0000_0005, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    component.advance_frame(10, &mut world).unwrap();
    assert_delayed_switch(&component, None, None);
    assert_eq!(
        component.snapshot().unwrap().instances[&1].states[&0].activation,
        2
    );
}

#[test]
fn startup_queues_states_rechecks_scoped_writes_and_starts_children_after_roots() {
    let mut client_only = node(6, "UnportedClientAction", None, json!({}));
    client_only["client_only"] = json!(true);
    let first = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({
                    "m_outPlug":plug(&[(1,"m_beginPlug"),(2,"m_beginPlug")], &[])
                }),
            ),
            node(
                1,
                "STUStatescriptStateBooleanSwitch",
                Some(0),
                json!({
                    "m_condition":var(100, true),
                    "m_falseSubgraphPlug":plug(&[(3,"m_beginPlug")], &[2]),
                    "m_trueSubgraphPlug":plug(&[(4,"m_beginPlug")], &[3]),
                }),
            ),
            node(
                2,
                "STUStatescriptState",
                Some(1),
                json!({
                    "m_onBeginPlug":plug(&[(5,"m_inPlug"),(6,"m_inPlug")], &[])
                }),
            ),
            node(3, "STUStatescriptState", Some(2), json!({})),
            node(
                4,
                "STU_37D754C8",
                Some(3),
                json!({
                    "m_36F7B64C":{"m_36F7B64C":{"m_C974E369":{"m_graph":"0x058000000000002B"}}},
                    "m_89402D74":[{"m_out_Var":var(4, false), "m_value":var(9, false)}]
                }),
            ),
            node(
                5,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(100, true), "m_value":{"$":"STUConfigVarBool","m_value":true}
                }),
            ),
            client_only,
        ],
        json!([1, 2, 3, 4]),
        json!([0]),
    );
    let child = graph(
        43,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_inPlug")], &[])}),
            ),
            node(
                1,
                "STU_12F5D52D",
                None,
                json!({
                    "m_143D4C5B":[
                        {"m_out_Var":var(12, true),"m_value":parent_var(9)},
                        {"m_out_Var":var(14, true),"m_value":var(4, false)},
                        {"m_out_Var":var(15, true),"m_value":var(13, true)}
                    ]
                }),
            ),
        ],
        json!([]),
        json!([0]),
    );
    let second = graph(
        44,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_inPlug")], &[])}),
            ),
            node(
                1,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(13, true), "m_value":{"$":"STUConfigVarInt","m_value":99}
                }),
            ),
        ],
        json!([]),
        json!([0]),
    );
    let graphs = store(vec![first, child, second]);
    let mut root = Root::new(7, 42);
    root.variables.insert(9, Value::Integer(3));
    let snapshot = initialize(
        &graphs,
        0xa000_0100,
        Variables::from([(100, Value::Bool(false))]),
        vec![root, Root::new(1, 44)],
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(
        snapshot.instances.keys().copied().collect::<Vec<_>>(),
        [7, 1, 8]
    );
    assert_eq!(snapshot.instances[&8].parent, Some((7, 3)));
    assert_eq!(snapshot.instances[&8].variables[&4], Value::Integer(3));
    let states = &snapshot.instances[&7].states;
    assert_eq!(states[&0].kind, StateKind::BooleanSwitch(true));
    assert!(!states[&2].active);
    assert_eq!(states[&2].activation, 1);
    assert_eq!(states[&3].kind, StateKind::SubScript { child: Some(8) });
    assert_eq!(snapshot.variables[&12], Value::Integer(3));
    assert_eq!(snapshot.variables[&14], Value::Integer(3));
    assert_eq!(snapshot.variables[&15], Value::Integer(99));
}

#[test]
fn unsupported_branches_are_reported_and_cyclic_actions_are_bounded() {
    let diagnostics = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({
                    "m_outPlug":plug(&[(1,"m_inPlug"),(2,"m_beginPlug")], &[])
                }),
            ),
            node(
                1,
                "UnknownAction",
                None,
                json!({"m_outPlug":plug(&[(3,"m_inPlug")], &[])}),
            ),
            node(2, "STUStatescriptState", Some(0), json!({})),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(42, true), "m_value":true
                }),
            ),
        ],
        json!([2]),
        json!([0]),
    );
    let cycle = graph(
        43,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_inPlug")], &[])}),
            ),
            node(
                1,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(1, false), "m_value":true, "m_outPlug":plug(&[(1,"m_inPlug")], &[])
                }),
            ),
        ],
        json!([]),
        json!([0]),
    );
    let graphs = store(vec![diagnostics, cycle]);
    let run = |graph, budget| {
        initialize(
            &graphs,
            42,
            Variables::new(),
            vec![Root::new(1, graph)],
            &mut EmptyWorld,
            budget,
        )
    };
    let snapshot = run(42, MAX_INIT_WORK).unwrap();
    assert!(!snapshot.initialization_complete());
    assert!(snapshot.instances[&1].states[&0].active);
    assert!(!snapshot.variables.contains_key(&42));
    assert_eq!(snapshot.diagnostics[0].site.node, Some(1));
    assert_eq!(
        snapshot.diagnostics[0].issue,
        Issue::UnsupportedAction("UnknownAction".into())
    );
    assert!(matches!(
        run(43, 9),
        Err(InitFault::WorkBudget { limit: 9, .. })
    ));
    assert!(matches!(run(43, MAX_INIT_WORK), Err(InitFault::PlugDepth)));
}

#[test]
fn queued_messages_abort_and_rearm_waits_without_crossing_instance_scope() {
    let message_node = |position, message, input| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage": {"m_gameMessage":message},
                "m_params": [{"m_B5051BCE":"0x0A40000000000004","m_out_Var":var(4,false)}],
                "m_outPlug": plug(&[(1,input)],&[])
            }),
        )
    };
    let timed = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({
                    "m_outPlug":plug(&[(1,"m_beginPlug"),(5,"m_beginPlug")],&[])
                }),
            ),
            node(
                1,
                "STUStatescriptStateWait",
                Some(0),
                json!({
                    "m_timeout":{"$":"STUConfigVarFloat","m_value":0.02},
                    "m_0DBAFD7F":1,
                    "m_onFinishedPlug":plug(&[(2,"m_inPlug")],&[]),
                    "m_onAbortPlug":plug(&[(3,"m_inPlug")],&[]),
                }),
            ),
            node(
                2,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(10,false), "m_value": true
                }),
            ),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(10,false), "m_value": false
                }),
            ),
            message_node(4, "0x0240000000000001", "m_beginPlug"),
            node(
                5,
                "STU_D74D4F47",
                Some(1),
                json!({
                    "m_3016B9A1":{"$":"STUConfigVarInt","m_value":1},
                    "m_onFinishedPlug":plug(&[(6,"m_inPlug")],&[]),
                }),
            ),
            node(
                6,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(11,false), "m_value": true
                }),
            ),
            message_node(7, "0x0240000000000002", ABORT_PLUG),
        ],
        json!([1, 5]),
        json!([0, 4, 7]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![timed])),
        42,
        Variables::new(),
        vec![Root::new(7, 42), Root::new(1, 42)],
        1,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let timer = |due_ms| PendingTimer {
        due_ms,
        raw_state: 0,
        finish: false,
        parameter: 1,
    };
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.initialization_complete());
    assert_eq!(snapshot.pending_timers[&7], [timer(36)]);
    assert_eq!(snapshot.pending_timers[&1], [timer(36)]);
    assert_eq!(
        snapshot.instances[&7].states[&1].kind,
        StateKind::WaitFrames { target: 2 }
    );

    component.advance_frame(1, &mut EmptyWorld).unwrap();
    assert_eq!(component.now_ms(), 31);
    assert_eq!(
        component
            .queue_message(
                7,
                0x0240_0000_0000_0001,
                Variables::from([(4, Value::Integer(15))])
            )
            .unwrap(),
        1
    );
    component.run_now(&mut EmptyWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.pending_timers[&7], [timer(51)]);
    assert_eq!(snapshot.pending_timers[&1], [timer(36)]);
    assert_eq!(snapshot.instances[&7].variables[&4], Value::Integer(15));
    assert!(!snapshot.instances[&1].variables.contains_key(&4));
    assert_eq!(snapshot.instances[&7].states[&0].activation, 1);
    assert_eq!(snapshot.instances[&7].states[&0].start_ms, 31);
    assert!(matches!(
        component.advance_frame(1, &mut EmptyWorld),
        Err(InitFault::FrameOrder { .. })
    ));
    component.advance_frame(2, &mut EmptyWorld).unwrap();
    assert_eq!(
        component
            .queue_message(7, 0x0240_0000_0000_0002, Variables::new())
            .unwrap(),
        1
    );
    component.run_now(&mut EmptyWorld).unwrap();
    component.advance_frame(3, &mut EmptyWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.pending_timers.is_empty());
    assert_eq!(snapshot.instances[&7].variables[&10], Value::Bool(false));
    assert_eq!(snapshot.instances[&1].variables[&10], Value::Bool(true));
    assert_eq!(snapshot.instances[&7].variables[&11], Value::Bool(true));
    assert_eq!(snapshot.instances[&1].variables[&11], Value::Bool(true));

    // More than RUNAWAY_EVENTS events at one due time stop that instance
    // only, as the client stops a runaway script; the other root runs on.
    for _ in 0..=RUNAWAY_EVENTS {
        component
            .queue_message(7, 0x0240_0000_0000_0001, Variables::new())
            .unwrap();
    }
    component.run_now(&mut EmptyWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(!snapshot.instances.contains_key(&7));
    assert!(snapshot.instances.contains_key(&1));
    assert_eq!(
        component
            .queue_message(1, 0x0240_0000_0000_0001, Variables::new())
            .unwrap(),
        1
    );
    component.run_now(&mut EmptyWorld).unwrap();
}

/// The answers the Python reference gave for the training bot (`0B92`,
/// `0C18`) and hero select (`288A`) graphs. The server doesn't run those graphs
/// yet, so there is no server world to test them against; when it does, these
/// tests move to that world and this one goes. `STU_4A101787` takes the
/// client's answer (always false, its evaluator at `0x7FF789BFF730`); the
/// Python fixtures had null, which branches the same way. The `STU_AC829876`
/// target-tag filter in `0C18` is true as in those fixtures, although the
/// Python server answered every such filter false; what a bot's filter answers
/// is still open.
struct ReferenceWorld;

impl World for ReferenceWorld {
    fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        match (site.graph, config.get("$")?.as_str()?) {
            (0x0c18, "STU_AC829876") => Some(Value::Bool(true)),
            (0x0c18, "STU_4A101787") => Some(Value::Bool(false)),
            (0x0c18, "STU_A77AC2AC") => Some(Value::Null),
            (0x288a, "STU_37F20D24") => Some(Value::Null),
            (0x0b92, "STU_71A87E92" | "STU_2200A66D") if matches!(site.node, Some(7 | 11)) => {
                Some(Value::Null)
            }
            _ => None,
        }
    }

    fn selects_ai_behavior(&mut self, site: Site) -> Option<bool> {
        (site.graph == 0x0b92 && site.node == Some(1)).then_some(false)
    }
}

#[test]
fn ordered_stack_entries_use_the_value_below_and_restore_the_hidden_base() {
    let message = |position, message, target| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":message},
                "m_outPlug":plug(&[(target,ABORT_PLUG)],&[])
            }),
        )
    };
    let expression = json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[8,0,6,0,23,0],
        "m_dynamicVars":[var(100,true)],"m_D99EF254":[1]
    }});
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug"),(2,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStateStack",
                Some(0),
                json!({
                    "m_out_Var":var(100,true), "m_value":10,
                    "m_priority":{"m_priority":"0x0C40000000000001"}
                }),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({
                    "m_out_Var":var(100,true), "m_value":expression
                }),
            ),
            message(3, "0x0240000000000001", 1),
            message(4, "0x0240000000000002", 2),
        ],
        json!([1, 2]),
        json!([0, 3, 4]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::from([(100, Value::Integer(5))]),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let variable = Variable {
        scope: Scope::Entity,
        id: 100,
    };
    assert_eq!(
        component.resolved_variable(1, variable),
        Some(Value::Float(11.0))
    );
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.variables[&100], Value::Integer(5));
    assert_eq!(
        snapshot.bindings[&(0, 100)],
        [
            StackBinding {
                instance: 1,
                raw_state: 0,
                slot: 0,
                priority: StackPriority {
                    level: 0,
                    above_equals: false
                }
            },
            StackBinding {
                instance: 1,
                raw_state: 1,
                slot: 0,
                priority: StackPriority {
                    level: 0,
                    above_equals: true
                }
            }
        ]
    );
    assert_eq!(snapshot.resolved_bindings[&(0, 100)], Value::Float(11.0));
    assert_eq!(snapshot.entity_variables()[&100], Value::Float(11.0));
    assert_eq!(
        snapshot.instances[&1].states[&0].kind,
        StateKind::Stack {
            top: false,
            under: true
        }
    );
    assert_eq!(
        snapshot.instances[&1].states[&1].kind,
        StateKind::Stack {
            top: true,
            under: false
        }
    );
    component
        .set_entity_variable(100, Value::Integer(7), &mut EmptyWorld)
        .unwrap();
    component.run_now(&mut EmptyWorld).unwrap();
    assert_eq!(
        component.resolved_variable(1, variable),
        Some(Value::Float(11.0))
    );
    for (message, expected) in [(1, Value::Float(8.0)), (2, Value::Integer(7))] {
        component
            .queue_message(1, 0x0240_0000_0000_0000 | message, Variables::new())
            .unwrap();
        component.run_now(&mut EmptyWorld).unwrap();
        assert_eq!(component.resolved_variable(1, variable), Some(expected));
    }
    assert!(component.snapshot().unwrap().bindings.is_empty());
}

/// Brigitte's sweep derives its yaw through Stacks from a timed chase.
/// Derived values and their dependents must advance before chase arrival.
#[test]
fn timed_chase_values_propagate_through_volatile_stacks() {
    let angle = json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[8,0,8,0,25,6,0,25,6,1,24,0],
        "m_dynamicVars":[var(154,false)],"m_D99EF254":[30.0,15.0]
    }});
    let doubled = json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[8,0,6,0,25,0],
        "m_dynamicVars":[var(7092,false)],"m_D99EF254":[2.0]
    }});
    let positive = json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[8,0,6,0,36,0],
        "m_dynamicVars":[var(101,false)],"m_D99EF254":[0.0]
    }});
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug"),(5,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStateChaseVar",
                Some(0),
                json!({
                    "m_out_Var":var(154,false),"m_EB0FC261":0,
                    "m_destination":1,"m_5BEFF040":0.2,"m_CB671004":1,
                    "m_subgraphPlug":plug(&[(2,"m_beginPlug")],&[1,2,3])
                }),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({
                    "m_out_Var":var(7092,false),"m_value":angle,
                    "m_subgraphPlug":plug(&[(3,"m_beginPlug")],&[2,3])
                }),
            ),
            node(
                3,
                "STUStatescriptStateStack",
                Some(2),
                json!({
                    "m_out_Var":var(101,false),"m_value":doubled,
                    "m_subgraphPlug":plug(&[(4,"m_beginPlug")],&[3])
                }),
            ),
            node(
                4,
                "STUStatescriptStateBooleanSwitch",
                Some(3),
                json!({"m_condition":positive}),
            ),
            node(
                5,
                "STUStatescriptStateStack",
                Some(4),
                json!({"m_out_Var":var(102,false),"m_value":5}),
            ),
        ],
        json!([1, 2, 3, 4, 5]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    for frame in 1..=13 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
        // Timed chase 0..1 over 200 ms, sampled at each frame's final ms.
        let progress = ((frame * FRAME_MS as u32 + FRAME_MS as u32 - 1) as f32 / 200.0).min(1.0);
        let expected = f64::from(progress * progress * 30.0 - 15.0);
        for (id, value) in [(7092, expected), (101, expected * 2.0)] {
            assert_eq!(
                component.resolved_variable(
                    1,
                    Variable {
                        scope: Scope::Instance,
                        id
                    }
                ),
                Some(Value::Float(value)),
                "frame {frame}, variable {id}"
            );
        }
        let states = &component.snapshot().unwrap().instances[&1].states;
        assert!(states[&1].value_volatile && states[&2].value_volatile);
        assert!(!states[&4].value_volatile);
        assert_eq!(states[&3].kind, StateKind::BooleanSwitch(expected > 0.0));
    }
}

/// A lock that holds null (the weapon draw's on `#33`) takes and gives back
/// the priority without changing the variable's value: a switch that asks
/// for the priority follows in the same millisecond.
#[test]
fn a_priority_switch_follows_a_lock_that_holds_null() {
    const LOCK: u64 = 0x0240_0000_0000_0001;
    const UNLOCK: u64 = 0x0240_0000_0000_0002;
    let message = |position, message: u64, input| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":format!("0x{message:016X}")},
                "m_outPlug":plug(&[(2, input)], &[]),
            }),
        )
    };
    let fixture = graph(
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
                json!({"m_condition":{
                    "$":"STU_3ACE35FB",
                    "m_E50CF556":var(33, true),
                    "m_012B7AF7":{"m_priority":"0x0C40000000000002"},
                }}),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({
                    "m_out_Var":var(33, true),
                    "m_priority":{"m_priority":"0x0C4000000000003E"},
                }),
            ),
            message(3, LOCK, "m_beginPlug"),
            message(4, UNLOCK, ABORT_PLUG),
        ],
        json!([1, 2]),
        json!([0, 3, 4]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::from([(33, Value::Null)]),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let switch =
        |component: &Component| component.snapshot().unwrap().instances[&1].states[&0].kind;
    assert_eq!(switch(&component), StateKind::BooleanSwitch(true));
    for (message, free) in [(LOCK, false), (UNLOCK, true), (LOCK, false)] {
        component
            .queue_message(1, message, Variables::new())
            .unwrap();
        component.run_now(&mut EmptyWorld).unwrap();
        assert_eq!(component.now_ms(), 0);
        assert_eq!(switch(&component), StateKind::BooleanSwitch(free));
    }
}

#[test]
fn ability_cooldown_restarts_and_stack_displacement_stops_the_running_ability() {
    let message = |position, message, target, input| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":message},
                "m_outPlug":plug(&[(target, input)], &[]),
            }),
        )
    };
    let mut fixture = graph(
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
                "STUStatescriptStateAbility",
                Some(0),
                json!({
                    "m_out_CooldownVar":var(60,true),
                    "m_out_StackVar":var(61,true),
                    "m_5E561E77":{"m_priority":"0x0C40000000000001"},
                    "m_A5F1A77B":35,
                    "m_EF3C5C73":[{"m_out_Var":var(60,true), "m_value":0.1},
                                  {"m_out_Var":var(62,true), "m_value":true}],
                    "m_19899EAC":[{"m_out_Var":var(62,true), "m_value":false}]
                }),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({
                    "m_out_Var":var(61,true),
                    "m_value":7,
                    "m_priority":{"m_priority":"0x0C40000000000003"}
                }),
            ),
            message(3, "0x0240000000000001", 2, "m_beginPlug"),
            message(4, "0x0240000000000002", 1, ABORT_PLUG),
        ],
        json!([1, 2]),
        json!([0, 3, 4]),
    );
    fixture["fields"]["m_680A2CB2"] = json!([0]);
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::from([(3652, Value::Float(1.0)), (60, Value::Float(0.032))]),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let timer = |component: &Component| {
        component
            .snapshot()
            .unwrap()
            .pending_timers
            .get(&1)
            .and_then(|timers| timers.first().copied())
    };
    assert_eq!(
        timer(&component),
        Some(PendingTimer {
            due_ms: 16,
            raw_state: 0,
            finish: false,
            parameter: 2
        })
    );
    for frame in 0..=1 {
        component
            .advance_command(
                Command {
                    frame,
                    buttons: 8,
                    ..Command::default()
                },
                &mut EmptyWorld,
            )
            .unwrap();
    }
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.variables[&62], Value::Bool(true));
    assert_eq!(
        snapshot.instances[&1].states[&0].kind,
        StateKind::Ability { flags: 7 }
    );
    assert_eq!(snapshot.resolved_bindings[&(0, 61)], Value::Bool(true));
    assert_eq!(snapshot.bindings[&(0, 61)][0].slot, 1);
    assert_eq!(timer(&component).map(|timer| timer.due_ms), Some(66));
    let remaining = snapshot.resolved_bindings[&(0, 60)].clone();
    for message in [1, 2] {
        component
            .queue_message(1, 0x0240_0000_0000_0000 | message, Variables::new())
            .unwrap();
        component.run_now(&mut EmptyWorld).unwrap();
    }
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.variables[&62], Value::Bool(false));
    assert_eq!(snapshot.variables[&60], remaining);
    assert_eq!(snapshot.resolved_bindings[&(0, 61)], Value::Integer(7));
    assert_eq!(snapshot.bindings[&(0, 61)][0].slot, 0);
    assert!(!snapshot.instances[&1].states[&0].active);
    assert!(timer(&component).is_none());
}

#[test]
fn switch_exits_old_branch_and_active_query_does_not_begin_its_target() {
    let set = |position, variable, value| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({
                "m_out_Var":var(variable,true), "m_value":value,
            }),
        )
    };
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({
                    "m_outPlug":plug(&[(1,"m_beginPlug"),(2,"m_inPlug"),(3,"m_beginPlug")],&[])
                }),
            ),
            node(
                1,
                "STU_DEBD057B",
                Some(0),
                json!({
                    "m_262AE982":var(100,true),
                    "m_05706D1C":[
                        {"$":"Plug", "links":[[4,"m_beginPlug"]], "m_FF3DAF1E":[3], "m_value":2},
                        {"$":"Plug", "links":[[5,"m_beginPlug"]], "m_FF3DAF1E":[4], "m_value":2}
                    ],
                    "m_A5EF385D":plug(&[(6,"m_beginPlug")], &[5]),
                }),
            ),
            node(
                2,
                "STU_01178155",
                Some(1),
                json!({
                    "m_7273C81B":plug(&[(7,"m_inPlug")],&[]),
                    "m_C6F3744E":plug(&[(8,"m_inPlug")],&[]),
                }),
            ),
            node(
                3,
                "STUStatescriptStateGamePadVibration",
                Some(2),
                json!({
                    "m_onBeginPlug":plug(&[(9,"m_inPlug")],&[]),
                    "m_onFinishedPlug":plug(&[(10,"m_inPlug")],&[]),
                }),
            ),
            node(4, "STUStatescriptState", Some(3), json!({})),
            node(5, "STUStatescriptState", Some(4), json!({})),
            node(6, "STUStatescriptState", Some(5), json!({})),
            set(7, 101, 1),
            set(8, 101, 0),
            set(9, 102, 1),
            set(10, 102, 2),
            node(
                11,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000001"},
                    "m_outPlug":plug(&[(2,"m_beginPlug")],&[]),
                }),
            ),
            node(
                12,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000002"},
                    "m_outPlug":plug(&[(2,"m_inPlug")],&[]),
                }),
            ),
        ],
        json!([1, 2, 3, 4, 5, 6]),
        json!([0, 11, 12]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let initial = component.snapshot().unwrap();
    let states = &initial.instances[&1].states;
    assert_eq!(states[&0].kind, StateKind::Switch { case: None });
    assert!(!states[&1].active);
    assert_eq!(states[&1].activation, 0);
    assert!(!states[&2].active);
    assert!(states[&5].active);
    assert_eq!(initial.variables[&101], Value::Integer(0));
    assert_eq!(initial.variables[&102], Value::Integer(2));
    component
        .set_entity_variable(100, Value::Integer(2), &mut EmptyWorld)
        .unwrap();
    for message in [1, 2] {
        component
            .queue_message(1, 0x0240_0000_0000_0000 | message, Variables::new())
            .unwrap();
        component.run_now(&mut EmptyWorld).unwrap();
    }
    let updated = component.snapshot().unwrap();
    let states = &updated.instances[&1].states;
    assert_eq!(states[&0].kind, StateKind::Switch { case: Some(0) });
    assert!(states[&1].active);
    assert_eq!(states[&1].activation, 1);
    assert!(states[&3].active);
    assert!(!states.contains_key(&4));
    assert!(!states[&5].active);
    assert_eq!(updated.variables[&101], Value::Integer(1));
    assert!(updated.initialization_complete());
}

/// The server's world for a human Soldier: 76 body in the Practice Range,
/// as `PlayerBodyFactory::start` builds it.
fn soldier_world(graphs: &Arc<GraphStore>) -> PlayerWorld {
    let mut world = PlayerWorld::new(
        Arc::clone(graphs),
        0xa000_0100,
        0xa000_0101,
        TEAM_ONE,
        PRACTICE_RANGE_MODE,
        SOLDIER,
    );
    world.pool_types_known = true;
    world.target_tags = graphs.bodies()[&SOLDIER_BODY].target_tags.clone();
    world
}

/// The body filter bit of the first team.
const TEAM_ONE: u64 = 0x0080_0000;

#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn authored_sprint_stack_gates_track_input_and_reveal_the_base_on_release() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let mut world = soldier_world(&graphs);
    let mut component = Component::start(
        Arc::clone(&graphs),
        0xa000_0101,
        Variables::new(),
        vec![Root::new(5, 0x0255)],
        1029,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    let var = |component: &Component, id| {
        component.resolved_variable(
            5,
            Variable {
                scope: Scope::Instance,
                id,
            },
        )
    };
    assert_eq!(var(&component, 9570), Some(Value::Bool(true)));
    // The primary, crouch and melee edges (states 4, 7 and 16) follow 0x881.
    let edges = |snapshot: &Snapshot| {
        [4, 7, 16].map(|raw| {
            (
                snapshot.instances[&5].states[&raw].kind,
                snapshot.instances[&5].states[&raw].activation,
            )
        })
    };
    let up = StateKind::LogicalButton { down: false };
    let down = StateKind::LogicalButton { down: true };
    assert_eq!(edges(component.snapshot().unwrap()), [(up, 1); 3]);
    for (frame, forward, buttons, throttle, held) in [
        (1030, 63, 0, Value::Null, Value::Null),
        (1031, 64, 0, Value::Bool(true), Value::Null),
        (1032, 127, 0x881, Value::Bool(true), Value::Bool(true)),
        (1033, 0, 0, Value::Null, Value::Null),
    ] {
        world.throttles = [0, forward];
        component
            .advance_command(
                Command {
                    frame,
                    forward,
                    buttons,
                    ..Command::default()
                },
                &mut world,
            )
            .unwrap();
        assert_eq!(var(&component, 2333), Some(throttle));
        assert_eq!(var(&component, 7681), Some(held));
        let snapshot = component.snapshot().unwrap();
        let edge = if buttons == 0 { up } else { down };
        assert_eq!(edges(snapshot), [(edge, 1); 3], "frame {frame}");
        if buttons != 0 {
            assert_eq!(snapshot.instances[&5].variables[&1919], Value::Bool(true));
            assert!(snapshot.initialization_complete());
        }
    }
    component
        .set_entity_variable(9535, Value::Bool(false), &mut world)
        .unwrap();
    component.run_now(&mut world).unwrap();
    assert_eq!(var(&component, 9570), Some(Value::Null));
    assert!(
        !component
            .snapshot()
            .unwrap()
            .bindings
            .contains_key(&(5, 9570))
    );
}

/// The float config reader `0x7FF789806350` preserves the caller's
/// default for an absent config; its converter `0x7FF789E74C80` gives 0
/// for an evaluated null (type 0xFF), not the default. `023A` st1 reads
/// unset #2101 this way during a one-shot emote.
#[test]
fn mover_numbers_distinguish_an_absent_config_from_an_unset_variable() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![node(0, "STUStatescriptActionSetVar", None, json!({}))],
        json!([]),
        json!([]),
    )]));
    let mut component = Component::start(
        Arc::clone(&graphs),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let node = graphs.graph(42).unwrap().node(0).unwrap();
    let mut world = EmptyWorld;
    let mut vm = Vm::new(&graphs, erase(&mut world), &mut component.machine);
    for default in [1.0, 0.0, f64::from(f32::MAX), f64::from(f32::MIN_POSITIVE)] {
        assert_eq!(
            vm.movement_number(1, node, &Json::Null, default),
            Some(default)
        );
        assert_eq!(
            vm.movement_number(1, node, &var(2101, false), default),
            Some(0.0)
        );
    }
}

#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn isolated_soldier_sprint_ability_matches_the_authored_toggle_and_modifier_states() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let mut world = soldier_world(&graphs);
    let mut component = Component::start(
        Arc::clone(&graphs),
        0xa000_0101,
        Variables::new(),
        vec![Root::new(5, 0x0255)],
        1029,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    let rows = [
        (1030, 0, 8, 0, None),
        (1031, 63, 8, 0, None),
        (1032, 64, 8, 0, None),
        (1033, 64, 8, 5, Some(1)),
        (1034, 127, 0, 1, Some(1)),
        (1035, 127, 8, 4, Some(0)),
        (1036, 127, 8, 4, Some(0)),
        (1037, 127, 0, 0, Some(0)),
        (1038, 127, 8, 5, Some(1)),
        (1039, 63, 0, 0, Some(0)),
        (1040, 127, 0, 0, Some(0)),
        (1041, 127, 9, 0, Some(0)),
    ];
    for (frame, forward, buttons, flags, hud) in rows {
        world.throttles = [0, forward];
        component
            .advance_command(
                Command {
                    frame,
                    forward,
                    buttons,
                    ..Command::default()
                },
                &mut world,
            )
            .unwrap();
        let snapshot = component.snapshot().unwrap();
        let instance = &snapshot.instances[&5];
        assert_eq!(
            instance.states[&1].kind,
            StateKind::Ability { flags },
            "frame {frame}"
        );
        assert_eq!(
            instance.variables.get(&699).cloned(),
            hud.map(Value::Integer),
            "frame {frame}"
        );
        for raw in [0, 20] {
            assert_eq!(
                instance.states.get(&raw).is_some_and(|state| state.active),
                flags & 1 != 0,
                "frame {frame}, state {raw}"
            );
        }
        let projected = Vm::new(&component.graphs, erase(&mut world), &mut component.machine)
            .collect_movement_modifiers()
            .unwrap();
        let modifiers: Vec<_> = projected
            .scalars
            .iter()
            .map(|(key, modifier)| {
                (
                    key.state,
                    modifier.index,
                    modifier.operation,
                    modifier.value,
                    modifier.priority,
                )
            })
            .collect();
        if flags & 1 == 0 {
            assert!(modifiers.is_empty());
        } else {
            assert_eq!(
                modifiers,
                [
                    (0, 0, Operation::Add, 0.5, 0.0),
                    (20, 21, Operation::Set, 0.0, 0.0)
                ]
            );
        }
    }
    assert!(component.snapshot().unwrap().initialization_complete());
    // Complete now, so the server-facing call answers too: no modifier at the end.
    assert!(
        component
            .movement_modifiers(&mut world)
            .unwrap()
            .unwrap()
            .is_empty()
    );
}

fn active(snapshot: &Snapshot, id: u16) -> Vec<u16> {
    snapshot.instances[&id]
        .states
        .iter()
        .filter_map(|(&raw, state)| state.active.then_some(raw))
        .collect()
}

#[test]
fn volley_reports_exact_times_and_bakes_linked_ammo_on_finish() {
    let weapon = graph(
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
                "STUStatescriptStateWeaponVolley",
                Some(0),
                json!({
                    "m_A17BE89B":3,
                    "m_numShotsPerSecond":9,
                    "m_24E351A4":var(53,false),
                    "m_3FFC9EB9":var(231,false),
                    "m_FEC435C6":180
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    let mut root = Root::new(1, 42);
    root.variables.insert(53, Value::Integer(30));
    root.variables.insert(231, Value::Float(0.25));
    let mut component = Component::start(
        Arc::new(store(vec![weapon])),
        42,
        Variables::new(),
        vec![root],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let mut shots = Vec::new();
    for frame in 0..=14 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
        shots.extend(component.take_shots().unwrap());
        if frame == 6 {
            let snapshot = component.snapshot().unwrap();
            assert!(snapshot.bindings.is_empty());
            assert_eq!(snapshot.instances[&1].variables[&53], Value::Integer(30));
            assert_eq!(snapshot.resolved_bindings[&(1, 53)], Value::Integer(29));
            assert_eq!(snapshot.resolved_bindings[&(1, 231)], Value::Float(0.25));
        }
    }
    assert_eq!(
        shots
            .iter()
            .map(|shot| (shot.frame, shot.time_ms, shot.ordinal))
            .collect::<Vec<_>>(),
        [(0, 0, 0), (6, 111, 1), (13, 222, 2)]
    );
    assert!(
        shots
            .iter()
            .all(|shot| shot.activation == 1 && shot.activation_ms == 0)
    );
    let node = component.shot_node(&shots[2]).unwrap();
    assert_eq!(
        component.evaluate_shot_config(
            &shots[2],
            node.field("m_FEC435C6").unwrap(),
            &mut EmptyWorld
        ),
        Ok(Value::Integer(180))
    );
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.pending_timers.is_empty());
    assert!(snapshot.resolved_bindings.is_empty());
    assert!(!snapshot.instances[&1].states[&0].active);
    assert_eq!(snapshot.instances[&1].variables[&53], Value::Integer(27));
}

/// A dead owner's volley fires nothing, and the shots it missed don't come
/// when he lives again (the client's gate 0x7FF7899F5D90, 0x7FF789C6E160).
/// `m_58631C73` lets it fire: Junkrat's Total Mayhem.
#[test]
fn a_dead_owners_volley_fires_only_when_it_allows_it() {
    for (allowed, expected) in [(false, vec![0, 3]), (true, vec![0, 1, 2, 3])] {
        let weapon = graph(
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
                    "STUStatescriptStateWeaponVolley",
                    Some(0),
                    json!({
                        "m_A17BE89B":4,
                        "m_numShotsPerSecond":10,
                        "m_58631C73":{"$":"STUConfigVarBool","m_value":i32::from(allowed)},
                    }),
                ),
            ],
            json!([1]),
            json!([0]),
        );
        let mut component = start(Arc::new(store(vec![weapon])), 0, &mut EmptyWorld);
        let mut shots = Vec::new();
        for frame in 0..=20 {
            // Shots at 0, 100, 200 and 300 ms; dead from 80 ms to 256 ms.
            component.set_owner_dead((5..16).contains(&frame));
            component.advance_frame(frame, &mut EmptyWorld).unwrap();
            shots.extend(component.take_shots().unwrap());
        }
        let ordinals: Vec<_> = shots.iter().map(|shot| shot.ordinal).collect();
        assert_eq!(ordinals, expected);
    }
}

/// leafall903/ORPHEUS (MIT) e5463e3 `WeaponVolley.tick`: a launch
/// `STU_239B571E` volley's spread grows by 1/ramp a shot from the value the
/// volley began with, each tick publishes it on the linked variable until
/// it is full, and the end bakes it 1 ms later. A shot leaves with the
/// spread of the shots before it, as the client's does (Tracer's cone:
/// 0, 1/3, 2/3, 1), and the frame the volley begins in still shows the
/// spread it began with (`tick_volley`).
#[test]
fn volley_spread_grows_each_shot_and_ticks_until_full() {
    let weapon = graph(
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
                "STUStatescriptStateWeaponVolley",
                Some(0),
                json!({
                    "m_A17BE89B":6,
                    "m_numShotsPerSecond":10,
                    "m_3FFC9EB9":var(231,false),
                    "m_5EC1EB38":{"$":"STU_239B571E","m_AC20B1C1":4,"m_23C72C36":null}
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    let mut root = Root::new(1, 42);
    root.variables.insert(231, Value::Float(0.125));
    let mut component = Component::start(
        Arc::new(store(vec![weapon])),
        42,
        Variables::new(),
        vec![root],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let mut shots = Vec::new();
    let mut published = Vec::new();
    for frame in 0..=40 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
        shots.extend(component.take_shots().unwrap());
        let snapshot = component.snapshot().unwrap();
        let value = snapshot
            .resolved_bindings
            .get(&(1, 231))
            .unwrap_or(&snapshot.instances[&1].variables[&231]);
        if published.last() != Some(value) {
            published.push(value.clone());
        }
    }
    // Shots at 0, 100, ..., 500 ms: 1/8 plus a quarter for each shot
    // before it, at most 1; the variable counts the shot just fired too.
    assert_eq!(
        shots.iter().map(|shot| shot.spread).collect::<Vec<_>>(),
        [0.125, 0.375, 0.625, 0.875, 1.0, 1.0].map(Some)
    );
    assert_eq!(
        published,
        [0.125, 0.375, 0.625, 0.875, 1.0].map(Value::Float),
        "the linked variable follows each shot until full"
    );
    let snapshot = component.snapshot().unwrap();
    assert!(!snapshot.instances[&1].states[&0].active);
    assert_eq!(snapshot.instances[&1].variables[&231], Value::Float(1.0));
}

/// A volley's ammunition output is a volatile binding on the client
/// (`0x7FF78AA83310` binds it with the flag `+0x29`), so a BooleanSwitch
/// that reads it goes on the update list and re-checks its condition each
/// update (`0x7FF78AA82AD0`, `0x7FF78AAA4C30`; update `0x7FF78AAA91D0`).
/// Three shots at 10 a second leave the gun at 0, 100 and 200 ms, and the
/// output reads `3 - (floor(t / 100) + 1)`. Frame 6's only update is at its
/// window's end, 111 ms: 1 round, so `#53 < 2` turns true there. The finish
/// timer at the last shot's time (200 ms, frame 12) ends the volley with
/// the output and the value 1 ms later both 0, so nothing changes on the
/// variable; the switch's own update right after sees the 0.
#[test]
fn switches_on_a_volleys_ammunition_follow_each_shot() {
    let condition = |opcode: u8, constant: f64| {
        json!({"$":"STU_919FD47C","m_expression":{
            "m_opcodes":[8,0,6,0,opcode,0], "m_dynamicVars":[var(53, false)],
            "m_D99EF254":[constant]
        }})
    };
    let weapon = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(
                    &[(2,"m_beginPlug"),(3,"m_beginPlug"),(1,"m_beginPlug")],
                    &[]
                )}),
            ),
            node(
                1,
                "STUStatescriptStateWeaponVolley",
                Some(0),
                json!({
                    "m_A17BE89B":3,
                    "m_numShotsPerSecond":10,
                    "m_24E351A4":var(53,false)
                }),
            ),
            node(
                2,
                "STUStatescriptStateBooleanSwitch",
                Some(1),
                json!({"m_condition":condition(34, 2.0)}),
            ),
            node(
                3,
                "STUStatescriptStateBooleanSwitch",
                Some(2),
                json!({"m_condition":condition(37, 0.0)}),
            ),
        ],
        json!([1, 2, 3]),
        json!([0]),
    );
    let mut root = Root::new(1, 42);
    root.variables.insert(53, Value::Integer(3));
    let mut component = Component::start(
        Arc::new(store(vec![weapon])),
        42,
        Variables::new(),
        vec![root],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let mut low = Vec::new();
    let mut empty = Vec::new();
    for frame in 0..=14 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
        let states = &component.snapshot().unwrap().instances[&1].states;
        if states[&1].kind == StateKind::BooleanSwitch(true) {
            low.push(frame);
        }
        if states[&2].kind == StateKind::BooleanSwitch(true) {
            empty.push(frame);
        }
    }
    assert!(!component.snapshot().unwrap().instances[&1].states[&0].active);
    assert_eq!(low, (6..=14).collect::<Vec<_>>(), "#53 < 2");
    assert_eq!(empty, (12..=14).collect::<Vec<_>>(), "#53 == 0");
}

#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn authored_helix_uses_its_six_second_cooldown_before_the_next_volley() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let body = &graphs.bodies()[&0x0400_0000_0000_03cf];
    let mut world = soldier_world(&graphs);
    let mut component = Component::start(
        Arc::clone(&graphs),
        0xa000_0101,
        player_entity_variables(body, 200.0, 200.0),
        player_roots(body, &graphs).unwrap(),
        1000,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(1000, &mut world).unwrap();
    let mut shots = Vec::new();
    let cooldown = Variable {
        scope: Scope::Instance,
        id: 61,
    };
    for frame in 1001..=1411 {
        let buttons = if matches!(frame, 1030 | 1031 | 1040 | 1041 | 1410 | 1411) {
            2
        } else {
            0
        };
        component
            .advance_command(
                Command {
                    frame,
                    buttons,
                    ..Command::default()
                },
                &mut world,
            )
            .unwrap();
        shots.extend(std::mem::take(&mut component.machine.shots));
        let (flags, last_ms, remaining, due) = match frame {
            1029 => (0, 16000, 0.0, None),
            1030 => (5, 16480, 5.985000133514404, Some(22480)),
            1040 => (1, 16480, 5.824999809265137, Some(22480)),
            1404 => (1, 16480, 0.0009999275207519531, Some(22480)),
            1405 => (1, 16480, 0.0, None),
            1410 => (1, 22560, 5.985000133514404, Some(28560)),
            _ => continue,
        };
        let snapshot = component.snapshot().unwrap();
        let ability = &snapshot.instances[&11].states[&31];
        assert_eq!(ability.kind, StateKind::Ability { flags }, "frame {frame}");
        assert_eq!(
            ability.ability_cooldown,
            Some(AbilityCooldown {
                current: if frame == 1029 { 0.0 } else { 6.0 },
                rate: 1.0,
                last_ms,
            }),
            "frame {frame}"
        );
        assert_eq!(
            component.resolved_variable(11, cooldown),
            Some(Value::Float(remaining)),
            "frame {frame}"
        );
        assert_eq!(
            snapshot
                .pending_timers
                .get(&11)
                .into_iter()
                .flatten()
                .find(|timer| timer.raw_state == 31 && timer.parameter == 2)
                .map(|timer| timer.due_ms),
            due,
            "frame {frame}"
        );
    }
    assert_eq!(
        shots
            .iter()
            .map(|shot| (
                shot.instance,
                shot.raw_state,
                shot.time_ms,
                shot.activation,
                shot.ordinal
            ))
            .collect::<Vec<_>>(),
        [(11, 16, 16480, 1, 0), (11, 16, 22560, 2, 0)]
    );
    let shot = &shots[0];
    let node = component.shot_node(shot).unwrap();
    let rocket = crate::weapons::ProjectileBallistics::from_authored(node, |config| {
        component.evaluate_shot_config(shot, config, &mut world)
    })
    .unwrap()
    .unwrap();
    assert_eq!(rocket.definition, Some(0x0400_0000_0000_072c));
    // Its lifetime (5 s) and its range (100 m) stay apart: the range ends
    // the flight along its path (the client's step `0x7FF789C82C80`), not
    // as the 2 s it takes in a straight line.
    assert_eq!(
        (rocket.speed, rocket.lifetime, rocket.range),
        (50.0, 5.0, Some(100.0))
    );
    assert_eq!(rocket.actor_radii.enemy, f64::from(0.2_f32));
    let direct = rocket.direct.unwrap();
    assert_eq!(
        (direct.amount, direct.loadout),
        (40.0, Some(0x0b90_0000_0000_008e))
    );
    let blast = rocket.blast.unwrap();
    assert_eq!(
        (blast.hit.amount, blast.hit.loadout),
        (80.0, Some(0x0b90_0000_0000_008e))
    );
    assert_eq!(blast.rings, [(1.0, 1.0), (3.0, 0.5)]);
    // The explosion's self-damage scale `m_8A3E3883` and its ModifyHealth's
    // push: 4 m/s away and 6 m/s up (each 4 and 6 × Soldier: 76's ruleset
    // value 0x2982, 1.0), at full within 0.5 m, then ×0.75 and ×0.25 at 3 m.
    assert_eq!(blast.self_damage, 0.5);
    // Its shooter's push: on (`m_49F60FB8` 1), whole (`m_2FE97560` 1); its
    // sight test with the default `019.097`.
    assert_eq!(
        (blast.self_knockback, blast.sight),
        (1.0, Some(crate::weapons::BLAST_SIGHT_PROFILE))
    );
    let knockback = blast.knockback.unwrap();
    assert_eq!((knockback.away, knockback.upward), (4.0, 6.0));
    assert_eq!(knockback.away_rings, [(0.5, 1.0), (3.0, 0.75)]);
    assert_eq!(knockback.upward_rings, [(0.5, 1.0), (3.0, 0.25)]);
    // Between the rings at 1.75 m: ×0.875 away, ×0.625 up; none past 3 m.
    assert_eq!(
        knockback.push([1.0, 0.0, 0.0], 1.75, 1.0),
        Some([3.5, 0.0, 0.0])
    );
    assert_eq!(
        knockback.push([0.0, 1.0, 0.0], 1.75, 1.0),
        Some([0.0, 3.75, 0.0])
    );
    assert_eq!(knockback.push([1.0, 0.0, 0.0], 3.5, 1.0), None);
    // No least upward speed (`m_583C208B` unset): a rocket at his feet
    // throws him up at 6 m/s, not 4 + 6 (the client's push).
    assert_eq!(knockback.lift, 0.0);
    assert_eq!(
        knockback.push([0.0, 1.0, 0.0], 0.0, 1.0),
        Some([0.0, 6.0, 0.0])
    );
}

/// Moira's Biotic Orb (`10E4`): E, then the primary fire throws the
/// healing orb (rid18 st10, `1E60.003`) and the secondary fire the
/// damaging one (rid19 st11, `1E61.003`), each with the team's ray profile
/// in `#8518`. On the way the ability's `STU_6E18DEA0` (rid74) reads the
/// handle its Anim rid22 (st13) stores in `#12781`.
#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn authored_biotic_orb_throws_the_healing_or_the_damaging_orb() {
    const MOIRA: u64 = 0x02e0_0000_0000_01a2;
    const MOIRA_BODY: u64 = 0x0400_0000_0000_1c46;
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let body = &graphs.bodies()[&MOIRA_BODY];
    for (fire, volley, orb) in [
        (0x001, 10, 0x0400_0000_0000_1e60),
        (0x002, 11, 0x0400_0000_0000_1e61),
    ] {
        let mut world = PlayerWorld::new(
            Arc::clone(&graphs),
            0xa000_0100,
            0xa000_0101,
            TEAM_ONE,
            PRACTICE_RANGE_MODE,
            MOIRA,
        );
        world.pool_types_known = true;
        world.target_tags = body.target_tags.clone();
        let mut component = Component::start(
            Arc::clone(&graphs),
            0xa000_0101,
            player_entity_variables(body, 200.0, 200.0),
            player_roots(body, &graphs).unwrap(),
            1000,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.advance_frame(1000, &mut world).unwrap();
        let mut shots = Vec::new();
        // E at 1010, the fire at 1020 (after the ability's 0.1 s wait).
        for frame in 1001..=1040 {
            let buttons = match frame {
                1010 => 0x010,
                1020 => fire,
                _ => 0,
            };
            component
                .advance_command(
                    Command {
                        frame,
                        buttons,
                        ..Command::default()
                    },
                    &mut world,
                )
                .unwrap();
            shots.extend(std::mem::take(&mut component.machine.shots));
        }
        let snapshot = component.snapshot().unwrap();
        let (&ability, _) = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x10e4)
            .unwrap();
        let gaps: Vec<_> = snapshot
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.site.graph == 0x10e4)
            .collect();
        assert!(gaps.is_empty(), "{gaps:?}");
        let instance = |id| Variable {
            scope: Scope::Instance,
            id,
        };
        assert_eq!(
            component.resolved_variable(ability, instance(12781)),
            Some(Value::Handle {
                kind: 3,
                instance: u32::from(ability),
                state: 13,
                extra: 0
            })
        );
        assert_eq!(
            component.resolved_variable(ability, instance(8518)),
            Some(Value::Asset(0x0690_0000_0000_0120))
        );
        let thrown: Vec<_> = shots
            .iter()
            .map(|shot| (shot.instance, shot.raw_state))
            .collect();
        assert_eq!(thrown, [(ability, volley)]);
        let shot = &shots[0];
        let node = component.shot_node(shot).unwrap();
        let ballistics = crate::weapons::ProjectileBallistics::from_authored(node, |config| {
            component.evaluate_shot_config(shot, config, &mut world)
        })
        .unwrap()
        .unwrap();
        assert_eq!(ballistics.definition, Some(orb));
        assert_eq!((ballistics.speed, ballistics.lifetime), (20.0, 7.0));
    }
}

#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn authored_soldier_rifle_holds_releases_and_reloads_on_the_reference_clock() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let body = &graphs.bodies()[&0x0400_0000_0000_03cf];
    let mut world = soldier_world(&graphs);
    let mut component = Component::start(
        Arc::clone(&graphs),
        0xa000_0101,
        player_entity_variables(body, 200.0, 200.0),
        player_roots(body, &graphs).unwrap(),
        999,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(999, &mut world).unwrap();
    let mut shots = Vec::new();
    let ammo = Variable {
        scope: Scope::Instance,
        id: 53,
    };
    let reload = Variable {
        scope: Scope::Instance,
        id: 51,
    };
    for frame in 1000..=1201 {
        let buttons = match frame {
            1030..=1073 | 1200 => 1,
            1095 => 0x400,
            _ => 0,
        };
        component
            .advance_command(
                Command {
                    frame,
                    buttons,
                    ..Command::default()
                },
                &mut world,
            )
            .unwrap();
        shots.extend(std::mem::take(&mut component.machine.shots));
        let expected = match frame {
            1029 => Some(30),
            1030 | 1036 => Some(29),
            1074 | 1095 | 1141 => Some(23),
            1142 | 1188 => Some(30),
            1201 => Some(29),
            _ => None,
        };
        if let Some(expected) = expected {
            assert_eq!(
                component.resolved_variable(11, ammo),
                Some(Value::Integer(expected)),
                "frame {frame}, rifle states {:?}, diagnostics {:?}",
                active(component.snapshot().unwrap(), 11),
                component
                    .snapshot()
                    .unwrap()
                    .diagnostics
                    .iter()
                    .filter(|d| d.site.graph == 0x0254)
                    .collect::<Vec<_>>()
            );
        }
        match frame {
            1095 | 1142 => assert_eq!(
                component.resolved_variable(11, reload),
                Some(Value::Bool(true))
            ),
            1188 => assert_eq!(
                component.resolved_variable(11, reload),
                Some(Value::Bool(false))
            ),
            _ => (),
        }
    }
    assert_eq!(
        shots
            .iter()
            .map(|shot| (shot.time_ms, shot.activation, shot.ordinal))
            .collect::<Vec<_>>(),
        [
            (16480, 1, 0),
            (16591, 1, 1),
            (16702, 1, 2),
            (16813, 1, 3),
            (16924, 1, 4),
            (17036, 1, 5),
            (17147, 1, 6),
            (19200, 2, 0),
        ]
    );
    assert!(
        shots
            .iter()
            .all(|shot| shot.instance == 11 && shot.raw_state == 10)
    );
    let shot = &shots[0];
    let node = component.shot_node(shot).unwrap();
    let mut evaluate = |config: &Json| component.evaluate_shot_config(shot, config, &mut world);
    let hit = crate::weapons::HitDefinition::from_authored(
        node.field("m_6396149F").unwrap(),
        &mut evaluate,
    )
    .unwrap()
    .unwrap();
    assert_eq!(hit.amount, 20.0);
    assert_eq!(hit.loadout, Some(0x0b90_0000_0000_008d));
    assert_eq!(hit.critical, 2.0);
    assert_eq!(
        hit.falloff,
        Some(crate::weapons::DamageFalloff {
            start: 30.0,
            end: 50.0,
            floor: f64::from(0.3_f32),
        })
    );
    assert_eq!(
        evaluate(node.field("m_FEC435C6").unwrap()),
        Ok(Value::Integer(180))
    );
    // The body is complete now, so the server-facing call answers; the loop
    // above already took every shot.
    assert_eq!(component.take_shots().map(|shots| shots.len()), Some(0));
}

/// Baptiste's Biotic Launcher `1932` with Automatic Reload on (`#20546e`,
/// default true): held fire from frame 1030 (16480 ms) shoots 3-round bursts
/// (st6: shots 100 ms apart, a burst every 580 ms), so the magazine's 45th
/// round leaves at 16480 + 14 × 580 + 200 = 24800 ms, frame 1550, where the
/// last burst ends. Its end sets the burst cooldown `#173` to 0.15 (rid59)
/// and st7 chases it to 0 at 1/s: 24950 ms, in frame 1559's window. The
/// reload switch st2 (`!#51 && #53 == 0 && #198 != 0 … && #20546e &&
/// #173 == 0 && #31196`) re-checks each update while it reads the volley's
/// ammunition, so it sees the empty magazine at the last shot, then watches
/// `#173`, and its reload stack st18 begins in frame 1559. Before, it was
/// checked last at the last burst's start (2 rounds, so `#173` was never
/// read) and the magazine stayed empty. The reload refills the magazine and
/// the held fire goes on.
#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn baptistes_automatic_reload_begins_after_the_magazines_last_burst() {
    const BAPTISTE: u64 = 0x02e0_0000_0000_0221;
    const BAPTISTE_BODY: u64 = 0x0400_0000_0000_29a6;
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let body = &graphs.bodies()[&BAPTISTE_BODY];
    let mut world = PlayerWorld::new(
        Arc::clone(&graphs),
        0xa000_0100,
        0xa000_0101,
        TEAM_ONE,
        PRACTICE_RANGE_MODE,
        BAPTISTE,
    );
    world.pool_types_known = true;
    world.target_tags = body.target_tags.clone();
    let mut variables = player_entity_variables(body, 200.0, 200.0);
    variables.insert(20546, Value::Bool(true));
    let mut component = Component::start(
        Arc::clone(&graphs),
        0xa000_0101,
        variables,
        player_roots(body, &graphs).unwrap(),
        999,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(999, &mut world).unwrap();
    let launcher = *component
        .snapshot()
        .unwrap()
        .instances
        .iter()
        .find(|(_, instance)| instance.graph == 0x1932)
        .unwrap()
        .0;
    let ammo = Variable {
        scope: Scope::Instance,
        id: 53,
    };
    let mut shots = Vec::new();
    let mut reload = None;
    for frame in 1000..=1700 {
        component
            .advance_command(
                Command {
                    frame,
                    buttons: u32::from(frame >= 1030),
                    ..Command::default()
                },
                &mut world,
            )
            .unwrap();
        shots.extend(std::mem::take(&mut component.machine.shots));
        let snapshot = component.snapshot().unwrap();
        let states = &snapshot.instances[&launcher].states;
        if reload.is_none() && states.get(&18).is_some_and(|state| state.active) {
            reload = Some(frame);
        }
        match frame {
            1558 => assert_eq!(
                component.resolved_variable(launcher, ammo),
                Some(Value::Integer(0))
            ),
            1660 => assert_eq!(
                component.resolved_variable(launcher, ammo),
                Some(Value::Integer(45))
            ),
            _ => (),
        }
    }
    assert_eq!(reload, Some(1559));
    let times: Vec<_> = shots
        .iter()
        .map(|shot| (shot.time_ms, shot.activation, shot.ordinal))
        .collect();
    assert_eq!(times.len(), 48);
    assert_eq!(times[44], (24800, 15, 2));
    assert_eq!(times[45], (26680, 16, 0));
}

#[test]
fn animation_callback_routes_a_typed_self_message_to_the_live_receiver() {
    let message = json!({"$":"STUConfigVarGameMessage","m_gameMessage":"0x0240000000000001"});
    let source = graph(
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
                "STUStatescriptStateAnim",
                Some(0),
                json!({
                    "m_86701C3E":{"$":"STUConfigVarFloat","m_value":0.025},
                    "m_A3B86BB0":plug(&[(2,"m_inPlug")],&[]),
                    "m_onFinishedPlug":plug(&[(3,"m_inPlug")],&[])
                }),
            ),
            node(
                2,
                "STUStatescriptActionSendGameMessage",
                None,
                json!({
                    "m_gameMessage":message,
                    "m_params":[{"m_B5051BCE":"0x0A40000000000123","m_value":true}]
                }),
            ),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(101,false),"m_value":true}),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    let receiver = graph(
        43,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStateGameMessageEntry",
                Some(0),
                json!({
                    "m_gameMessage":message,
                    "m_33DA5163":plug(&[(2,"m_beginPlug")],&[1]),
                    "m_452862E6":plug(&[(3,"m_beginPlug")],&[2]),
                    "m_params":[{"m_B5051BCE":"0x0A40000000000123","m_out_Var":var(7,false)}]
                }),
            ),
            node(2, "STUStatescriptState", Some(1), json!({})),
            node(3, "STU_691BFA55", Some(2), json!({})),
        ],
        json!([1, 2, 3]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![source, receiver])),
        42,
        Variables::new(),
        vec![Root::new(1, 42), Root::new(2, 43)],
        100,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let initial = component.snapshot().unwrap();
    assert_eq!(initial.instances[&1].states[&0].kind, StateKind::Anim);
    assert_eq!(active(initial, 2), [0, 1]);
    assert_eq!(
        initial.pending_timers[&1],
        [
            PendingTimer {
                due_ms: 1625,
                raw_state: 0,
                finish: false,
                parameter: 1
            },
            PendingTimer {
                due_ms: 1625,
                raw_state: 0,
                finish: true,
                parameter: 0
            },
        ]
    );
    component.advance_frame(100, &mut EmptyWorld).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 2), [0, 1]);
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(snapshot.instances[&1].variables[&101], Value::Bool(true));
    assert!(!snapshot.instances[&1].states[&0].active);
    assert_eq!(active(snapshot, 2), [0, 2]);
    assert_eq!(snapshot.instances[&2].variables[&7], Value::Bool(true));
    assert_eq!(snapshot.instances[&2].states[&2].kind, StateKind::Effect);
    assert_eq!(snapshot.instances[&2].states[&2].start_ms, 1625);
}

#[test]
fn buffered_action_press_uses_the_shared_clock_and_releases_after_one_millisecond() {
    let mut fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000001"},
                    "m_outPlug":plug(&[(1,"m_beginPlug")],&[]),
                }),
            ),
            node(
                1,
                "STUStatescriptStateLogicalButton",
                Some(0),
                json!({
                    "m_logicalButton":{"$":"STUConfigVarLogicalButton","m_logicalButton":15},
                    "m_246438AD":{"$":"STUConfigVarFloat","m_value":0.03},
                    "m_onGoingDownPlug":plug(&[(2,"m_inPlug")],&[]),
                    "m_onComingUpPlug":plug(&[(3,"m_inPlug")],&[]),
                }),
            ),
            node(
                2,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(10,false), "m_value": true,
                }),
            ),
            node(
                3,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(10,false), "m_value": false,
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    fixture["fields"]["m_680A2CB2"] = json!([0]);
    let graphs = Arc::new(store(vec![fixture.clone()]));
    for (dead, delay) in [(false, 0), (false, 2), (true, 0)] {
        let mut component = Component::start(
            Arc::clone(&graphs),
            42,
            Variables::new(),
            vec![Root::new(1, 42)],
            100,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.set_owner_dead(dead);
        component
            .advance_command(
                Command {
                    frame: 100,
                    action: 1,
                    ..Command::default()
                },
                &mut EmptyWorld,
            )
            .unwrap();
        if delay != 0 {
            component
                .advance_frame(100 + delay, &mut EmptyWorld)
                .unwrap();
        }
        let buffered = !dead && delay == 0;
        assert_eq!(
            component
                .queue_message(1, 0x0240_0000_0000_0001, Variables::new())
                .unwrap(),
            1
        );
        component.run_now(&mut EmptyWorld).unwrap();
        let snapshot = component.snapshot().unwrap();
        let instance = &snapshot.instances[&1];
        assert_eq!(instance.states[&0].activation, 1);
        assert_eq!(
            instance.states[&0].kind,
            StateKind::LogicalButton { down: buffered }
        );
        if buffered {
            assert_eq!(instance.variables[&10], Value::Bool(true));
            assert_eq!(
                snapshot.pending_timers[&1],
                [PendingTimer {
                    due_ms: 1616,
                    raw_state: 0,
                    finish: false,
                    parameter: 1
                }]
            );
            component.advance_frame(101, &mut EmptyWorld).unwrap();
            let snapshot = component.snapshot().unwrap();
            assert_eq!(
                snapshot.instances[&1].states[&0].kind,
                StateKind::LogicalButton { down: false }
            );
            assert_eq!(snapshot.instances[&1].variables[&10], Value::Bool(false));
            assert!(snapshot.pending_timers.is_empty());
        } else {
            assert!(instance.variables.get(&10).is_none());
            assert!(snapshot.pending_timers.is_empty());
        }
    }

    // LogicalButton OnEnter treats an absent m_246438AD as 0 seconds,
    // and converts the integer millisecond age with float32 * 0.001.
    // In particular Genji's 0157 rid4 has no authored early-press time.
    for (duration, age_ms, held, expected) in [
        (None, 0, false, true),
        (None, 0, true, true),
        (None, 1, true, false),
        (Some(0.1), 99, false, true),
        // AAACB74..AAACB87 rounds the product to binary32: both100ms
        // and authored0.1 have bits0x3DCCCCCD, so equality is accepted.
        (Some(0.1), 100, false, true),
        (Some(0.1), 101, false, false),
        // The strict float32 boundary is30ms: product0x3CF5C290 is
        // greater than authored0.03 (0x3CF5C28F).
        (Some(0.03), 29, false, true),
        (Some(0.03), 30, false, false),
    ] {
        let mut fixture = fixture.clone();
        fixture["nodes"][1]["fields"]["m_logicalButton"]["m_logicalButton"] = json!(11);
        fixture["nodes"][1]["fields"]["m_246438AD"] = duration.map_or(
            Json::Null,
            |value| json!({"$":"STUConfigVarFloat","m_value":value}),
        );
        let graphs = Arc::new(store(vec![fixture]));
        let mut component = start(graphs, 100, &mut EmptyWorld);
        component
            .run(&mut EmptyWorld, |vm| {
                vm.button_edge(
                    1,
                    ButtonEdge {
                        button: 11,
                        pressed: true,
                    },
                )?;
                if !held {
                    vm.button_edge(
                        1,
                        ButtonEdge {
                            button: 11,
                            pressed: false,
                        },
                    )?;
                }
                vm.machine.now_ms += age_ms;
                Ok(())
            })
            .unwrap();
        message(&mut component, 1, &mut EmptyWorld);
        let snapshot = component.snapshot().unwrap();
        assert_eq!(
            snapshot.instances[&1].variables.get(&10),
            expected.then_some(&Value::Bool(true)),
            "duration {duration:?}, age {age_ms} ms"
        );
        assert_eq!(
            snapshot.instances[&1].states[&0].kind,
            StateKind::LogicalButton {
                down: held || expected
            }
        );
    }
}

#[test]
#[ignore = "requires the derived game data's bot graph bundle (graph 0B92)"]
fn firing_placement_reset_and_timer_boundaries_match_python() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
    assert!(
        graphs.graph(0x0b92).is_some(),
        "the bot graph bundle lacks Practice Range graph 0B92"
    );
    let mut component = Component::start(
        graphs,
        0xa100_0000,
        Variables::new(),
        vec![Root::new(1, 0x0b92)],
        100,
        &mut ReferenceWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    // Python BotWorld with no selected AI target, frame 100, scoped RESET.
    assert_eq!(
        component
            .queue_message(1, 0x0240_0000_0000_0013, Variables::new())
            .unwrap(),
        1
    );
    component.run_now(&mut ReferenceWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(active(snapshot, 1), [5, 12]);
    assert_eq!(snapshot.instances[&1].variables[&889], Value::Bool(false));
    assert_eq!(
        snapshot.pending_timers[&1],
        [
            PendingTimer {
                due_ms: 2100,
                raw_state: 5,
                finish: false,
                parameter: 1
            },
            PendingTimer {
                due_ms: 4350,
                raw_state: 12,
                finish: false,
                parameter: 1
            },
        ]
    );
    for frame in 101..=130 {
        component.advance_frame(frame, &mut ReferenceWorld).unwrap();
    }
    assert_eq!(component.now_ms(), 2095);
    assert_eq!(active(component.snapshot().unwrap(), 1), [5, 12]);
    component.advance_frame(131, &mut ReferenceWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(active(snapshot, 1), [12, 0]);
    assert_eq!(
        snapshot.instances[&1].states[&0].kind,
        StateKind::AiCandidate { selected: false }
    );
    assert_eq!(snapshot.instances[&1].states[&0].start_ms, 2100);
    assert_eq!(snapshot.instances[&1].variables[&889], Value::Bool(false));
    for frame in 132..=270 {
        component.advance_frame(frame, &mut ReferenceWorld).unwrap();
    }
    assert_eq!(component.now_ms(), 4335);
    assert_eq!(active(component.snapshot().unwrap(), 1), [12, 0]);
    component.advance_frame(271, &mut ReferenceWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(active(snapshot, 1), [0]);
    assert_eq!(snapshot.instances[&1].variables[&889], Value::Bool(true));
    assert!(snapshot.pending_timers.is_empty());
}

#[test]
#[ignore = "requires the derived game data's bot graph bundle"]
fn controller_and_training_bot_supported_startup_edges_match_python() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap();
    let run = |entity, roots| {
        initialize(
            &graphs,
            entity,
            Variables::new(),
            roots,
            &mut ReferenceWorld,
            MAX_INIT_WORK,
        )
    };
    let hud = run(0xa000_0100, vec![Root::new(1, 0x20e4)]).unwrap();
    assert!(hud.initialization_complete(), "{:?}", hud.diagnostics);
    assert_eq!(active(&hud, 1), [25]);

    let mut controller = Root::new(1, 0x13c1);
    controller.variables.insert(8419, Value::Bool(true));
    let owner = run(0xa000_0100, vec![controller]).unwrap();
    let instances: Vec<_> = owner
        .instances
        .iter()
        .map(|(&id, instance)| (id, instance.graph, instance.parent))
        .collect();
    // Python Component with the practice controller and v8419 enabled.
    assert_eq!(
        instances,
        [
            (1, 0x13c1, None),
            (2, 0x20e4, Some((1, 42))),
            (3, 0x288a, Some((1, 43))),
            (4, 0x288b, Some((3, 0))),
            (5, 0x288d, Some((3, 1))),
        ]
    );
    assert_eq!(active(&owner, 2), [25]);
    assert!(!owner.initialization_complete());

    let body = graphs.entity_body(0x0400_0000_0000_1403).unwrap();
    {
        let roots = body_roots(body).unwrap();
        assert_eq!(
            roots
                .iter()
                .map(|root| (root.id, root.graph))
                .collect::<Vec<_>>(),
            [
                (1, 0x0033),
                (2, 0x0ba8),
                (3, 0x0be2),
                (4, 0x0ba3),
                (5, 0x174f),
                (6, 0x2206)
            ],
        );
        assert_eq!(roots[0].variables[&199], Value::Integer(200));
        let bot = run(0xa100_0000, vec![Root::new(1, 0x0c18)]).unwrap();
        assert_eq!(bot.instances[&2].graph, 0x0d24);
        assert_eq!(bot.instances[&2].parent, Some((1, 3)));
        assert_eq!(active(&bot, 2), [56, 76]);
        // The sourced empty-payload LookModifier now admits 0C18's last
        // startup state; the controller's separate unsupported edge above
        // remains unchanged.
        assert!(bot.initialization_complete(), "{:?}", bot.diagnostics);
    }
}

#[test]
fn collapsed_ai_states_keep_only_base_plugs_and_activation_lifetime() {
    const FRAME: u32 = 100;
    struct AiHost(bool);
    impl World for AiHost {
        fn unknowns(&self) -> Unknowns {
            Unknowns::Refuse
        }

        fn collapsed_ai_host(&self, _site: Site) -> bool {
            self.0
        }

        fn related_entity(
            &mut self,
            _site: Site,
            _relation: EntityRelation,
            _entity: u32,
        ) -> Option<u32> {
            assert!(
                !self.0,
                "collapsed AI-state admission must not query possession"
            );
            None
        }
    }

    for class in ["STU_E88BA88B", "STU_066B4605"] {
        let state = node(
            1,
            class,
            Some(0),
            json!({
                "m_00D49978":{"$":"STU_B5A0CAF0"},
                "m_priority":{"$":"STU_UnimplementedAiConfig"},
                "m_D66E7D68":{"$":"STU_UnimplementedAiConfig"},
                "m_F2810377":{"$":"STU_UnimplementedAiConfig"},
                "m_F8585ABF":{"$":"STU_UnimplementedAiConfig"},
                "m_EDA78B80":{"$":"STUConfigVarVec3", "m_value":{"X":1.0,"Y":0.0,"Z":0.0}},
                "m_onBeginPlug":plug(&[(3,"m_inPlug")], &[]),
                "m_subgraphPlug":plug(&[(2,"m_beginPlug")], &[1]),
                "m_onEndPlug":plug(&[(5,"m_inPlug")], &[]),
                "m_onFinishedPlug":plug(&[(6,"m_inPlug")], &[]),
                "m_onAbortPlug":plug(&[(7,"m_inPlug")], &[]),
            }),
        );
        // Keep the authored transport shape: client_only/server_only false,
        // m_2BBEEAB8 true and remote -1, not an invented server_only flag.
        let mut nodes = vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")], &[])}),
            ),
            state,
            node(
                2,
                "STUStatescriptState",
                Some(1),
                json!({
                    "m_onBeginPlug":plug(&[(4,"m_inPlug")], &[]),
                    "m_onEndPlug":plug(&[(8,"m_inPlug")], &[]),
                }),
            ),
        ];
        nodes.extend((3..=8).map(|position| {
            node(
                position,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(100 + u32::from(position - 3), false), "m_value":true}),
            )
        }));
        let graphs = Arc::new(store(vec![graph(42, nodes, json!([1, 2]), json!([0]))]));
        for admitted in [false, true] {
            for finished in [false, true] {
                let mut world = AiHost(admitted);
                let mut component = Component::start(
                    Arc::clone(&graphs),
                    0xa000_0101,
                    Variables::new(),
                    vec![Root::new(1, 42)],
                    FRAME,
                    &mut world,
                    MAX_INIT_WORK,
                )
                .unwrap();
                let snapshot = component.snapshot().unwrap();
                if !admitted {
                    assert!(snapshot.instances[&1].states.is_empty());
                    assert!(matches!(
                        snapshot.diagnostics.as_slice(),
                        [Diagnostic { issue: Issue::UnsupportedState(unsupported), .. }]
                            if unsupported == class
                    ));
                    continue;
                }
                assert!(snapshot.initialization_complete());
                assert!(snapshot.diagnostics.is_empty());
                assert!(snapshot.pending_timers.is_empty());
                assert_eq!(
                    snapshot.instances[&1].states[&0].kind,
                    StateKind::CollapsedAi
                );
                assert_eq!(
                    snapshot
                        .assumptions
                        .iter()
                        .map(|a| (a.class.as_str(), a.answer))
                        .collect::<Vec<_>>(),
                    [(class, "[INFERENCE] collapsed AI-host lifetime")]
                );
                let variables = &snapshot.instances[&1].variables;
                assert_eq!(variables[&100], Value::Bool(true));
                assert_eq!(variables[&101], Value::Bool(true));
                assert!((102..=105).all(|id| !variables.contains_key(&id)));

                // In particular 066B4605 must not inherit the known-absent
                // AI-control state's queued finish at the begin clock.
                component.run_now(&mut world).unwrap();
                component.advance_frame(FRAME + 1, &mut world).unwrap();
                assert!(!component.begin_state(1, 0, &mut world).unwrap());
                let snapshot = component.snapshot().unwrap();
                assert!(snapshot.diagnostics.is_empty());
                assert!(snapshot.pending_timers.is_empty());
                for raw in [0, 1] {
                    let state = &snapshot.instances[&1].states[&raw];
                    assert!(state.active);
                    assert_eq!(state.activation, 1);
                    assert_eq!(state.start_ms, frame_start(FRAME));
                }
                // The aim state holds its direction while it runs.
                let facing = (class == "STU_E88BA88B").then_some([1.0, 0.0, 0.0]);
                assert_eq!(component.ai_facing(), facing);
                assert!(component.end_state(1, 0, finished, &mut world).unwrap());
                component.run_now(&mut world).unwrap();
                assert_eq!(component.ai_facing(), None);
                let snapshot = component.snapshot().unwrap();
                let instance = &snapshot.instances[&1];
                assert!(!instance.states[&0].active && !instance.states[&1].active);
                assert_eq!(instance.variables[&102], Value::Bool(true));
                assert_eq!(instance.variables[&105], Value::Bool(true));
                assert_eq!(instance.variables.contains_key(&103), finished);
                assert_eq!(instance.variables.contains_key(&104), !finished);
                assert!(component.begin_state(1, 0, &mut world).unwrap());
                component.run_now(&mut world).unwrap();
                let snapshot = component.snapshot().unwrap();
                assert!(snapshot.diagnostics.is_empty());
                for raw in [0, 1] {
                    let state = &snapshot.instances[&1].states[&raw];
                    assert!(state.active);
                    assert_eq!(state.activation, 2);
                    // advance_frame(101) drains [1616, 1631] inclusively;
                    // the explicit restart therefore occurs at 1631, not 1616.
                    assert_eq!(state.start_ms, frame_start(FRAME + 1) + FRAME_MS - 1);
                }
            }
        }
    }
}

#[test]
fn ai_control_state_finishes_at_begin_time_only_for_an_absent_owner_relation() {
    const OWNER: u32 = 0xa000_0101;
    const FRAME: u32 = 100;
    struct AiWorld(Option<u32>);
    impl World for AiWorld {
        fn related_entity(
            &mut self,
            site: Site,
            relation: EntityRelation,
            entity: u32,
        ) -> Option<u32> {
            assert_eq!(site.node, Some(1));
            assert_eq!(relation, EntityRelation::AiControlEntity);
            assert_eq!(entity, OWNER);
            self.0
        }
    }

    let owner = json!({"$":"STU_B5A0CAF0","m_EE729DCB":0});
    for (target, relation, finishes) in [
        (owner.clone(), Some(0), true),
        (owner.clone(), None, false),
        (owner, Some(OWNER + 1), false),
        (var(100, true), Some(0), false),
    ] {
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1,"m_beginPlug")], &[])}),
                ),
                node(
                    1,
                    "STU_066B4605",
                    Some(0),
                    json!({
                        "m_00D49978":target,
                        "m_D66E7D68":{"$":"STUConfigVarInt","m_value":0},
                        "m_F2810377":{"$":"STUConfigVarIdentifier","m_identifier":"0x0D8000000000023A"},
                        "m_F8585ABF":{"$":"STUConfigVarBool","m_value":0},
                        "m_priority":{"$":"STU_8A491388","m_priority":"0x0C40000000000002"},
                        "m_onBeginPlug":plug(&[(2,"m_inPlug")], &[]),
                        "m_onFinishedPlug":plug(&[(3,"m_inPlug")], &[]),
                        "m_onAbortPlug":plug(&[(4,"m_inPlug")], &[]),
                    }),
                ),
                node(
                    2,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({"m_out_Var":var(100,false), "m_value":true}),
                ),
                node(
                    3,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({"m_out_Var":var(101,false), "m_value":var(100,false)}),
                ),
                node(
                    4,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({"m_out_Var":var(101,false), "m_value":false}),
                ),
            ],
            json!([1]),
            json!([0]),
        )]));
        let component = Component::start(
            graphs,
            OWNER,
            Variables::new(),
            vec![Root::new(1, 42)],
            FRAME,
            &mut AiWorld(relation),
            MAX_INIT_WORK,
        )
        .unwrap();
        let snapshot = component.snapshot().unwrap();
        let instance = &snapshot.instances[&1];
        assert_eq!(component.now_ms(), frame_start(FRAME));
        assert!(snapshot.pending_timers.is_empty());
        if finishes {
            assert!(snapshot.initialization_complete());
            let state = &instance.states[&0];
            assert!(!state.active);
            assert_eq!(state.activation, 1);
            assert_eq!(state.start_ms, frame_start(FRAME));
            assert_eq!(instance.variables[&101], Value::Bool(true));
        } else {
            assert!(matches!(
                snapshot.diagnostics.as_slice(),
                [Diagnostic { issue: Issue::UnsupportedState(class), .. }]
                    if class == "STU_066B4605"
            ));
            assert!(instance.states.is_empty() && instance.variables.is_empty());
        }
    }
}

/// An entry for `message` (`0x0240…` low bits) that links to `target`.
fn on_message(position: u16, message: u64, target: u16, input: &str) -> Json {
    node(
        position,
        "STUStatescriptEntryGameMessage",
        None,
        json!({
            "m_gameMessage":{"m_gameMessage":format!("0x{:016X}", 0x0240_0000_0000_0000 | message)},
            "m_outPlug":plug(&[(target, input)], &[]),
        }),
    )
}

fn set_entity(position: u16, id: u32, value: Json) -> Json {
    node(
        position,
        "STUStatescriptActionSetVar",
        None,
        json!({"m_out_Var":var(id,true), "m_value":value}),
    )
}

fn entry(links: &[(u16, &str)]) -> Json {
    node(
        0,
        "STUStatescriptEntry",
        None,
        json!({"m_outPlug":plug(links, &[])}),
    )
}

fn start(graphs: Store, frame: u32, world: &mut impl World) -> Component {
    start_with(graphs, Variables::new(), frame, world)
}

type Store = Arc<GraphStore>;

fn start_with(
    graphs: Store,
    variables: Variables,
    frame: u32,
    world: &mut impl World,
) -> Component {
    Component::start(
        graphs,
        0xa000_0101,
        variables,
        vec![Root::new(1, 42)],
        frame,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

fn message(component: &mut Component, message: u64, world: &mut impl World) {
    component
        .queue_message(1, 0x0240_0000_0000_0000 | message, Variables::new())
        .unwrap();
    component.run_now(world).unwrap();
}

/// The eye offset reads the graph's value at begin and slot15, and native
/// inputs again each frame. End ignores the authored third field and
/// writes zero, rather than restoring it or continuing to poll.
#[test]
fn eye_offset_tracks_evaluated_values_and_clears_on_end() {
    for (config, native) in [
        (var(1165, true), false),
        (
            json!({"$":"STU_ED807E07", "m_entity":{"$":"STU_B5A0CAF0"}}),
            true,
        ),
    ] {
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                node(
                    1,
                    "STU_64CFBC4E",
                    Some(0),
                    json!({
                        "m_target":{"$":"STU_B5A0CAF0"},
                        "m_F35B6FEA":config,
                        "m_D94084AF":{"$":"STUConfigVarFloat","m_value":7.0},
                    }),
                ),
                on_message(2, 1, 1, ABORT_PLUG),
            ],
            json!([1]),
            json!([0, 2]),
        )]));
        let mut world = PlayerWorld::new(Arc::clone(&graphs), 0xa000_0100, 0xa000_0101, 0, 0, 0);
        world.speed_scale = Some(-0.25);
        let mut component = start_with(
            graphs,
            Variables::from([(1165, Value::Float(-0.25))]),
            100,
            &mut world,
        );
        assert_eq!(world.eye_offset, -0.25);
        for (frame, offset) in [(101, -0.5), (102, -0.8), (103, 0.0)] {
            if native {
                // A world-native input changes without a VM variable
                // notification: the per-frame update must read it again.
                world.speed_scale = Some(offset);
            } else {
                component
                    .set_entity_variable(1165, Value::Float(offset), &mut world)
                    .unwrap();
                component.run_now(&mut world).unwrap();
                assert_eq!(world.eye_offset, f64::from(offset as f32));
            }
            component.advance_frame(frame, &mut world).unwrap();
            assert_eq!(world.eye_offset, f64::from(offset as f32));
        }
        // End while nonzero, so the reset cannot be mistaken for a
        // retained zero value or the authored end field (7).
        world.speed_scale = Some(-0.5);
        component
            .set_entity_variable(1165, Value::Float(-0.5), &mut world)
            .unwrap();
        component.advance_frame(104, &mut world).unwrap();
        assert_eq!(world.eye_offset, -0.5);
        message(&mut component, 1, &mut world);
        assert_eq!(world.eye_offset, 0.0);
        world.speed_scale = Some(-0.8);
        component
            .set_entity_variable(1165, Value::Float(-0.8), &mut world)
            .unwrap();
        component.advance_frame(105, &mut world).unwrap();
        assert_eq!(world.eye_offset, 0.0);
        let snapshot = component.snapshot().unwrap();
        assert!(!snapshot.instances[&1].states[&0].active);
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot.assumptions.is_empty(),
            "{:?}",
            snapshot.assumptions
        );
    }
}

#[test]
fn defer_runs_its_plugs_highest_priority_first_and_once() {
    let defer = |position, state, priority: f64, out: u16, sub: u16| {
        node(
            position,
            "STU_9C9A422A",
            Some(state),
            json!({
                "m_priority":{"$":"STUConfigVarFloat","m_value":priority},
                "m_FD0C0646":plug(&[(out,"m_inPlug")], &[]),
                "m_8E484B2E":plug(&[(sub,"m_beginPlug")], &[sub - 3]),
            }),
        )
    };
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug"), (2, "m_beginPlug")]),
            defer(1, 0, 1.0, 3, 5),
            defer(2, 1, 2.0, 4, 6),
            set_entity(3, 100, json!(1)),
            set_entity(4, 100, json!(2)),
            node(5, "STUStatescriptState", Some(2), json!({})),
            node(6, "STUStatescriptState", Some(3), json!({})),
            on_message(7, 1, 1, ABORT_PLUG),
        ],
        json!([1, 2, 5, 6]),
        json!([0, 7]),
    )]));
    let mut component = start(graphs, 100, &mut EmptyWorld);
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    // The higher priority ran first, so the lower one's write is last.
    assert_eq!(snapshot.variables[&100], Value::Integer(1));
    // The higher priority's subgraph began first, too.
    assert_eq!(active(snapshot, 1), [0, 1, 3, 2]);
    component
        .set_entity_variable(100, Value::Null, &mut EmptyWorld)
        .unwrap();
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    assert_eq!(component.snapshot().unwrap().variables[&100], Value::Null);
    // Ending a Defer exits its subgraph.
    message(&mut component, 1, &mut EmptyWorld);
    assert_eq!(active(component.snapshot().unwrap(), 1), [1, 3]);
}

/// A shockwave (`vm/shockwave.rs`) finishes on the first update at or past
/// the time its wave takes to reach its radius, `m_6A79BD98 / m_speed`
/// (0x7FF789BA5270), the begin's frame included; with `m_3418CEA4`
/// (Doomfist's slam, `0B27` st44) that time is 0, so it finishes in the
/// frame it begins in, as his client never shows it at a frame's end.
#[test]
fn a_shockwave_finishes_once_its_wave_reaches_its_radius() {
    let shockwave = |fields: Json| {
        Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                node(1, "STUStatescriptStateShockwave", Some(0), fields),
            ],
            json!([1]),
            json!([0]),
        )]))
    };
    let state = |component: &Component| {
        let state = &component.snapshot().unwrap().instances[&1].states[&0];
        (state.active, state.activation)
    };
    let instant = start(
        shockwave(json!({
            "m_speed":{"$":"STUConfigVarFloat","m_value":30.0},
            "m_6A79BD98":{"$":"STUConfigVarFloat","m_value":7.5},
            "m_3418CEA4":{"$":"STUConfigVarBool","m_value":true},
        })),
        100,
        &mut EmptyWorld,
    );
    assert_eq!(state(&instant), (false, 1));
    // 7.5 m at 30 m/s: 0.25 s, so frame 115's update, at its last
    // millisecond (255 ms after the begin at frame 100's first), finishes it.
    let mut timed = start(
        shockwave(json!({
            "m_speed":{"$":"STUConfigVarFloat","m_value":30.0},
            "m_6A79BD98":{"$":"STUConfigVarFloat","m_value":7.5},
        })),
        100,
        &mut EmptyWorld,
    );
    for frame in 101..=114 {
        timed.advance_frame(frame, &mut EmptyWorld).unwrap();
        assert_eq!(state(&timed), (true, 1), "frame {frame}");
    }
    timed.advance_frame(115, &mut EmptyWorld).unwrap();
    assert_eq!(state(&timed), (false, 1));
}

#[test]
fn pulser_counts_every_begin_and_stamps_each_pulse() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(1, "STU_B9898052", Some(0), json!({})),
            on_message(2, 1, 1, "m_beginPlug"),
            on_message(3, 2, 1, ABORT_PLUG),
        ],
        json!([1]),
        json!([0, 2, 3]),
    )]));
    let mut component = start(graphs, 100, &mut EmptyWorld);
    let kind = |component: &Component| component.snapshot().unwrap().instances[&1].states[&0].kind;
    assert_eq!(
        kind(&component),
        StateKind::Pulser {
            pulses: 1,
            pulsed_ms: frame_start(100)
        }
    );
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    message(&mut component, 1, &mut EmptyWorld);
    let pulsed = frame_start(101) + FRAME_MS - 1;
    assert_eq!(
        kind(&component),
        StateKind::Pulser {
            pulses: 2,
            pulsed_ms: pulsed
        }
    );
    // The count carries over to the next activation.
    message(&mut component, 2, &mut EmptyWorld);
    message(&mut component, 1, &mut EmptyWorld);
    let state = &component.snapshot().unwrap().instances[&1].states[&0];
    assert!(state.active);
    assert_eq!(
        state.kind,
        StateKind::Pulser {
            pulses: 3,
            pulsed_ms: pulsed
        }
    );
}

/// A logical button (20, the primary fire) whose down subgraph is state 1,
/// and a `DisableLogicalButton` for it begun by message 1 and aborted by
/// message 2.
fn disabled_button_fixture(ignore: Option<bool>) -> Store {
    let mut button = json!({
        "m_logicalButton":{"$":"STUConfigVarLogicalButton","m_logicalButton":20},
        "m_80AF45FB":plug(&[(2,"m_beginPlug")], &[1]),
    });
    if let Some(ignore) = ignore {
        button["m_53C4B6A6"] = json!({"$":"STUConfigVarBool","m_value":ignore});
    }
    let mut fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(1, "STUStatescriptStateLogicalButton", Some(0), button),
            node(2, "STUStatescriptState", Some(1), json!({})),
            node(
                3,
                "STU_E4A30BCF",
                Some(2),
                json!({"m_logicalButton":{"$":"STUConfigVarLogicalButton","m_logicalButton":20}}),
            ),
            on_message(4, 1, 3, "m_beginPlug"),
            on_message(5, 2, 3, ABORT_PLUG),
        ],
        json!([1, 2, 3]),
        json!([0, 4, 5]),
    );
    fixture["fields"]["m_680A2CB2"] = json!([0]);
    Arc::new(store(vec![fixture]))
}

#[test]
fn disabled_button_brings_held_buttons_up_and_drops_presses_until_it_ends() {
    let press = |component: &mut Component, frame, buttons| {
        component
            .advance_command(
                Command {
                    frame,
                    buttons,
                    ..Command::default()
                },
                &mut EmptyWorld,
            )
            .unwrap();
    };
    let down = |component: &Component| {
        let state = &component.snapshot().unwrap().instances[&1].states[&0];
        (
            state.kind,
            component.snapshot().unwrap().instances[&1]
                .states
                .get(&1)
                .is_some_and(|state| state.active),
        )
    };
    let mut component = start(disabled_button_fixture(None), 100, &mut EmptyWorld);
    press(&mut component, 101, 1);
    assert_eq!(
        down(&component),
        (StateKind::LogicalButton { down: true }, true)
    );
    message(&mut component, 1, &mut EmptyWorld);
    assert_eq!(
        down(&component),
        (StateKind::LogicalButton { down: false }, false)
    );
    // A press while blocked does nothing.
    press(&mut component, 102, 0);
    press(&mut component, 103, 1);
    assert_eq!(
        down(&component),
        (StateKind::LogicalButton { down: false }, false)
    );
    message(&mut component, 2, &mut EmptyWorld);
    assert_eq!(
        down(&component),
        (StateKind::LogicalButton { down: true }, true)
    );
    assert!(component.snapshot().unwrap().initialization_complete());

    // A button that ignores the block stays down.
    let mut component = start(disabled_button_fixture(Some(true)), 100, &mut EmptyWorld);
    press(&mut component, 101, 1);
    message(&mut component, 1, &mut EmptyWorld);
    assert_eq!(
        down(&component),
        (StateKind::LogicalButton { down: true }, true)
    );
}

/// The held-button states take their entity's logical button down while
/// they run and up at their end: `AIFireWeapon` its slot's button, the
/// Workshop's Start Holding / Press Button (`STU_D3CDCF04`, `1D4F` rid15,
/// `1381` rid2) the button it names on its owner. The entity's
/// LogicalButton for that button goes down with it (its down subgraph
/// st1 begins) and comes up at the end.
#[test]
fn held_button_states_hold_their_button_until_they_end() {
    struct Buttons(Option<u8>);
    impl World for Buttons {
        fn ai_weapon_button(&mut self, slot: i64) -> Option<u8> {
            assert_eq!(slot, 3);
            self.0
        }
    }
    let fixture = |holder: Json| {
        let mut fixture = graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                node(
                    1,
                    "STUStatescriptStateLogicalButton",
                    Some(0),
                    json!({
                        "m_logicalButton":{"$":"STUConfigVarInt","m_value":42},
                        "m_80AF45FB":plug(&[(2,"m_beginPlug")], &[1]),
                    }),
                ),
                node(2, "STUStatescriptState", Some(1), json!({})),
                holder,
                on_message(4, 1, 3, "m_beginPlug"),
                on_message(5, 2, 3, ABORT_PLUG),
            ],
            json!([1, 2, 3]),
            json!([0, 4, 5]),
        );
        fixture["fields"]["m_680A2CB2"] = json!([0]);
        Arc::new(store(vec![fixture]))
    };
    let ai_fire = fixture(node(
        3,
        "STU_D7F9E1C3",
        Some(2),
        json!({
            "m_14EDDDA7":{"$":"STU_B5A0CAF0"},
            "m_20BCEE62":{"$":"STUConfigVarBool","m_value":1},
            "m_A60150E2":{"$":"STUConfigVarInt","m_value":3},
        }),
    ));
    // As `1D4F` rid15 has it (its button the `#465` of the Workshop
    // button, here 42 itself).
    let workshop = |button: i64| {
        fixture(node(
            3,
            "STU_D3CDCF04",
            Some(2),
            json!({
                "m_7E2A700B":{"$":"STUConfigVarInt","m_value":button},
                "m_14EDDDA7":{"$":"STU_B5A0CAF0"},
                "m_5E1D2E9C":{"$":"STUConfigVarBool","m_value":0},
            }),
        ))
    };
    for (graphs, button, held) in [
        (Arc::clone(&ai_fire), Some(42), Some(42)),
        (ai_fire, None, None),
        (workshop(42), None, Some(42)),
        // Another button: held, but not the LogicalButton's.
        (workshop(20), None, Some(20)),
    ] {
        let mut world = Buttons(button);
        let mut component = start(Arc::clone(&graphs), 100, &mut world);
        message(&mut component, 1, &mut world);
        let snapshot = component.snapshot().unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        assert_eq!(
            snapshot.instances[&1].states[&2].kind,
            StateKind::HeldButton { button: held }
        );
        assert_eq!(
            active(snapshot, 1),
            if held == Some(42) {
                vec![0, 2, 1]
            } else {
                vec![0, 2]
            }
        );
        message(&mut component, 2, &mut world);
        let snapshot = component.snapshot().unwrap();
        assert_eq!(active(snapshot, 1), [0]);
        assert_eq!(
            snapshot.instances[&1].states[&2].kind,
            StateKind::HeldButton { button: None }
        );
    }
}

/// WaitForServerFrames finishes after its count of server frames, the
/// server's own ticks: no assumption (the client never counts them).
#[test]
fn server_frame_wait_finishes_after_its_frames() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STU_E3CEF6B9",
                Some(0),
                json!({"m_6B2EB0B2":{"$":"STUConfigVarInt","m_value":3}}),
            ),
        ],
        json!([1]),
        json!([0]),
    )]));
    let mut component = start(graphs, 100, &mut EmptyWorld);
    let snapshot = component.snapshot().unwrap();
    assert_eq!(
        snapshot.pending_timers[&1],
        [PendingTimer {
            due_ms: frame_start(103),
            raw_state: 0,
            finish: true,
            parameter: 0
        }]
    );
    assert!(
        snapshot.assumptions.is_empty(),
        "{:?}",
        snapshot.assumptions
    );
    component.advance_frame(102, &mut EmptyWorld).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    component.advance_frame(103, &mut EmptyWorld).unwrap();
    assert!(active(component.snapshot().unwrap(), 1).is_empty());
}

#[test]
fn wait_with_a_live_timeout_rechecks_it_every_tick() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateWait",
                Some(0),
                json!({"m_timeout":var(100,true), "m_BF1A93B0":true}),
            ),
        ],
        json!([1]),
        json!([0]),
    )]));
    let mut component = start_with(
        graphs,
        Variables::from([(100, Value::Float(1.0))]),
        0,
        &mut EmptyWorld,
    );
    for frame in 1..=30 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
    }
    let snapshot = component.snapshot().unwrap();
    assert_eq!(active(snapshot, 1), [0]);
    assert!(snapshot.pending_timers.is_empty());
    // 495 ms have passed: a shorter timeout ends it at the next tick.
    component
        .set_entity_variable(100, Value::Float(0.25), &mut EmptyWorld)
        .unwrap();
    component.advance_frame(31, &mut EmptyWorld).unwrap();
    assert!(active(component.snapshot().unwrap(), 1).is_empty());
}

#[test]
fn move_to_preserves_fixed_point_blocks_for_both_authority_modes() {
    let fixture = |mode: Json| {
        Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_beginPlug")]),
                node(
                    1,
                    "STUStatescriptStateMoveTo",
                    Some(0),
                    json!({
                        "m_B060F688":mode,
                        "m_speed":{"$":"STUConfigVarFloat","m_value":5.5},
                        "m_865F3D01":{"$":"STUConfigVarVec3","m_value":{"X":1,"Y":2,"Z":-3}},
                    }),
                ),
                on_message(2, 1, 1, ABORT_PLUG),
            ],
            json!([1]),
            json!([0, 2]),
        )]))
    };
    let mut component = start(fixture(json!(0)), 100, &mut EmptyWorld);
    assert!(component.has_move_requests());
    // The block: the destination and the speed; every unset number is 0 but
    // the exit limits, 10000 (the client's block filler `0x7FF789C43A60`).
    // Native C407D0 samples the owner's frame100 and schedules101,
    // not frame1 from an unrelated default clock.
    assert_eq!(
        component.take_move_requests(100),
        [MoveRequest {
            instance: 1,
            raw_state: 0,
            node_rid: 1,
            activation: 1,
            priority: 0.0,
            start_frame: 101,
            end_frame: None,
            params: lucy_physics::mover::Behaviour::MoveTo(lucy_physics::mover::MoveTo {
                destination: [1.0, 2.0, -3.0],
                surface: [0.0; 3],
                free_spot: false,
                speed: lucy_physics::mover::Speed::MetresPerSecond(5.5),
                acceleration: 0.0,
                slow_radius: 0.0,
                lateral_seconds: 0.0,
                stuck_distance: 0.0,
                stuck_seconds: 0.0,
                exit_horizontal: 10_000.0,
                exit_vertical: 10_000.0,
                exit_total: 10_000.0,
                exit_on_end: false,
                abort_past: false,
                refresh: false,
            }),
        }]
    );
    message(&mut component, 1, &mut EmptyWorld);
    assert!(!component.has_move_requests());
    let retired = component.take_move_requests(100);
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].end_frame, Some(101));
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    assert_eq!(component.take_move_requests(101), retired);
    assert!(component.take_move_requests(101).is_empty());
    component.advance_frame(102, &mut EmptyWorld).unwrap();
    assert!(component.take_move_requests(102).is_empty());
    // C41BC0 gates client authority, not point/entity addressing. An unset
    // byte defaults to 0. The old active-no-op expectation was not native.
    for mode in [json!(1), Json::Null] {
        let mut component = start(fixture(mode), 100, &mut EmptyWorld);
        let requests = component.take_move_requests(100);
        assert_eq!(requests.len(), 1);
        let Behaviour::MoveTo(block) = requests[0].params else {
            panic!("kind1")
        };
        assert_eq!(block.destination, [1.0, 2.0, -3.0]);
        assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    }
}

#[test]
fn flight_bakes_native_control_once_and_preserves_its_scheduled_end() {
    for (config, expected) in [
        (Json::Null, 1.0),
        (
            json!({"$":"STUConfigVarDynamic","m_identifier":111,"m_60DB8F99":1}),
            0.0,
        ),
        (json!({"$":"STUConfigVarFloat","m_value":0.5}), 0.5),
    ] {
        let mut component = start(
            external_state_fixture(
                "STU_C1BA7545",
                json!({
                    "m_2166C07A":config,
                    "m_priority":{"$":"STUConfigVarInt","m_value":-1},
                }),
            ),
            100,
            &mut EmptyWorld,
        );
        assert!(component.begin_state(1, 0, &mut EmptyWorld).unwrap());
        let requests = component.take_move_requests(100);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].priority, -1.0);
        assert_eq!(requests[0].start_frame, 101);
        assert_eq!(
            requests[0].params,
            lucy_physics::mover::Behaviour::Flight(lucy_physics::mover::flight::Flight {
                control: expected
            })
        );
        component
            .set_entity_variable(111, Value::Float(3.0), &mut EmptyWorld)
            .unwrap();
        component.advance_frame(101, &mut EmptyWorld).unwrap();
        // C1BA7545 uses C407D0, not C4CA20's updating block lifecycle.
        assert_eq!(component.take_move_requests(101), requests);
        assert!(component.end_state(1, 0, true, &mut EmptyWorld).unwrap());
        let retired = component.take_move_requests(101);
        assert_eq!(
            retired,
            [MoveRequest {
                end_frame: Some(102),
                ..requests[0]
            }]
        );
        assert!(component.begin_state(1, 0, &mut EmptyWorld).unwrap());
        let restarted = component.take_move_requests(101);
        assert_eq!(restarted.len(), 2);
        assert_eq!(restarted[0].activation, 2);
        assert_eq!(restarted[0].start_frame, 102);
        assert_eq!(restarted[1], retired[0]);
        if config.get("$").and_then(Json::as_str) == Some("STUConfigVarDynamic") {
            assert_eq!(
                restarted[0].params,
                lucy_physics::mover::Behaviour::Flight(lucy_physics::mover::flight::Flight {
                    control: 3.0
                })
            );
        }
    }
}

/// State 0 of `class` with its begin, finish, abort and end plugs setting
/// entity variables 100 to 1, 101 to 2, 101 to 3 and 102 to 4; nothing begins it.
fn external_state_fixture(class: &str, mut fields: Json) -> Store {
    fields["m_onBeginPlug"] = plug(&[(2, "m_inPlug")], &[]);
    fields["m_onFinishedPlug"] = plug(&[(3, "m_inPlug")], &[]);
    fields["m_onAbortPlug"] = plug(&[(4, "m_inPlug")], &[]);
    fields["m_onEndPlug"] = plug(&[(5, "m_inPlug")], &[]);
    Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[]),
            node(1, class, Some(0), fields),
            set_entity(2, 100, json!(1)),
            set_entity(3, 101, json!(2)),
            set_entity(4, 101, json!(3)),
            set_entity(5, 102, json!(4)),
        ],
        json!([1]),
        json!([0]),
    )]))
}

#[test]
fn external_begin_and_end_run_the_state_and_its_plugs_now() {
    let mut component = start(
        external_state_fixture("STU_40E05F6B", json!({})),
        100,
        &mut EmptyWorld,
    );
    let value =
        |component: &Component, id| component.snapshot().unwrap().variables.get(&id).cloned();
    assert!(active(component.snapshot().unwrap(), 1).is_empty());
    for (instance, state) in [(1, 1), (2, 0)] {
        assert!(
            !component
                .begin_state(instance, state, &mut EmptyWorld)
                .unwrap()
        );
    }
    assert!(!component.end_state(1, 0, true, &mut EmptyWorld).unwrap());
    assert!(component.begin_state(1, 0, &mut EmptyWorld).unwrap());
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(active(snapshot, 1), [0]);
    assert_eq!(snapshot.instances[&1].states[&0].activation, 1);
    assert_eq!(value(&component, 100), Some(Value::Integer(1)));
    // Already on: nothing happens.
    assert!(!component.begin_state(1, 0, &mut EmptyWorld).unwrap());
    assert!(component.end_state(1, 0, true, &mut EmptyWorld).unwrap());
    assert!(active(component.snapshot().unwrap(), 1).is_empty());
    assert_eq!(value(&component, 101), Some(Value::Integer(2)));
    assert_eq!(value(&component, 102), Some(Value::Integer(4)));
    assert!(!component.end_state(1, 0, true, &mut EmptyWorld).unwrap());
    // An abort follows the abort plug.
    assert!(component.begin_state(1, 0, &mut EmptyWorld).unwrap());
    assert!(component.end_state(1, 0, false, &mut EmptyWorld).unwrap());
    assert_eq!(value(&component, 101), Some(Value::Integer(3)));
    assert_eq!(
        component.snapshot().unwrap().instances[&1].states[&0].activation,
        2
    );
}

#[test]
fn external_begin_leaves_events_it_queues_for_the_next_advance() {
    // A vibration queues its own finish at the current clock when it begins.
    let mut component = start(
        external_state_fixture("STUStatescriptStateGamePadVibration", json!({})),
        100,
        &mut EmptyWorld,
    );
    assert!(component.begin_state(1, 0, &mut EmptyWorld).unwrap());
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(active(snapshot, 1).is_empty());
    assert_eq!(snapshot.variables[&101], Value::Integer(2));
}

#[test]
fn finished_movement_ends_the_move_to_state_at_the_next_advance() {
    let move_to = || {
        external_state_fixture(
            "STUStatescriptStateMoveTo",
            json!({
                "m_B060F688":0,
                "m_speed":{"$":"STUConfigVarFloat","m_value":5.5},
                "m_865F3D01":{"$":"STUConfigVarVec3","m_value":{"X":1,"Y":2,"Z":-3}},
            }),
        )
    };
    for (arrived, plug_value) in [(true, 2), (false, 3)] {
        let mut component = start(move_to(), 100, &mut EmptyWorld);
        assert!(component.begin_state(1, 0, &mut EmptyWorld).unwrap());
        assert_eq!(component.take_move_requests(100).len(), 1);
        let delay = frame_start(101) - component.now_ms();
        component
            .finish_move(1, 0, arrived, delay, &mut EmptyWorld)
            .unwrap();
        let snapshot = component.snapshot().unwrap();
        assert_eq!(active(snapshot, 1), [0]);
        // A finish request is a pending timer of the owner frame; an abort is not.
        let expected = if arrived {
            vec![PendingTimer {
                due_ms: frame_start(101),
                raw_state: 0,
                finish: true,
                parameter: 0,
            }]
        } else {
            Vec::new()
        };
        assert_eq!(
            snapshot.pending_timers.get(&1).cloned().unwrap_or_default(),
            expected
        );
        component.advance_frame(101, &mut EmptyWorld).unwrap();
        let snapshot = component.snapshot().unwrap();
        assert!(active(snapshot, 1).is_empty());
        assert_eq!(snapshot.variables[&101], Value::Integer(plug_value));
        let retired = component.take_move_requests(101);
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].end_frame, Some(102));
        component.advance_frame(102, &mut EmptyWorld).unwrap();
        assert_eq!(component.take_move_requests(102), retired);
        assert!(component.take_move_requests(102).is_empty());
        component.advance_frame(103, &mut EmptyWorld).unwrap();
        assert!(component.take_move_requests(103).is_empty());
    }
    // A missing instance takes no request.
    let mut component = start(move_to(), 100, &mut EmptyWorld);
    component
        .finish_move(7, 0, true, 0, &mut EmptyWorld)
        .unwrap();
    assert_eq!(component.next_due_ms(), None);
}

#[test]
fn cycle_index_keeps_the_first_candidate_its_condition_accepts() {
    // The candidate is every parameter the condition reads: candidate < 2.
    let below_two = json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[13,0,6,0,34,0],
        "m_dynamicVars":[{"$":"STUConfigVarDynamic","m_identifier":1}],
        "m_D99EF254":[2.0],
    }});
    let never = json!({"$":"STUConfigVarBool","m_value":false});
    for (backwards, condition, expected) in [
        (false, &below_two, 0),
        (true, &below_two, 1),
        (false, &never, -1),
    ] {
        let mut root = Root::new(1, 42);
        root.variables.insert(100, Value::Integer(2));
        let graphs = store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_inPlug")]),
                node(
                    1,
                    "STU_BC5E4622",
                    None,
                    json!({
                        "m_D10618D1":{"$":"STUConfigVarInt","m_value":4},
                        "m_339A63DB":var(100,false),
                        "m_C78954CB":{"$":"STUConfigVarBool","m_value":backwards},
                        "m_condition":condition,
                        "m_outPlug":plug(&[(2,"m_inPlug")], &[]),
                    }),
                ),
                set_entity(2, 101, json!(true)),
            ],
            json!([]),
            json!([0]),
        )]);
        let snapshot = initialize(
            &graphs,
            42,
            Variables::new(),
            vec![root],
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        assert_eq!(
            snapshot.instances[&1].variables[&100],
            Value::Integer(expected)
        );
        assert_eq!(snapshot.variables[&101], Value::Bool(true));
    }
}

#[test]
fn conditions_branch_on_containers_held_buttons_and_a_state_age_without_a_state() {
    let condition = |position, class: &str, mut fields: Json, yes: u16, no: u16| {
        fields["m_truePlug"] = plug(&[(yes, "m_inPlug")], &[]);
        fields["m_falsePlug"] = plug(&[(no, "m_inPlug")], &[]);
        node(position, class, None, fields)
    };
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_inPlug"), (2, "m_inPlug"), (3, "m_inPlug")]),
            condition(
                1,
                "STU_821116A6",
                json!({"m_814F8EC3":var(90,true), "m_value":{"$":"STUConfigVarInt","m_value":2}}),
                4,
                5,
            ),
            condition(
                2,
                "STU_7DEB522D",
                json!({"m_logicalButton":{"$":"STUConfigVarLogicalButton","m_logicalButton":20}, "m_00994FF0":1}),
                6,
                7,
            ),
            condition(3, "STU_4E2BCAAB", json!({}), 8, 9),
            set_entity(4, 100, json!(true)),
            set_entity(5, 100, json!(false)),
            set_entity(6, 101, json!(true)),
            set_entity(7, 101, json!(false)),
            set_entity(8, 102, json!(true)),
            set_entity(9, 102, json!(false)),
            on_message(10, 1, 2, "m_inPlug"),
        ],
        json!([]),
        json!([0, 10]),
    )]));
    let variables =
        Variables::from([(90, Value::Array(vec![Value::Integer(1), Value::Float(2.0)]))]);
    let mut component = start_with(graphs, variables, 100, &mut EmptyWorld);
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(snapshot.variables[&100], Value::Bool(true));
    assert_eq!(snapshot.variables[&101], Value::Bool(false));
    assert_eq!(snapshot.variables[&102], Value::Bool(false));
    // StateElapsed with no age and no state is false (upstream
    // leafall903/ORPHEUS `state_elapsed`); it is no longer an assumption.
    assert!(
        snapshot.assumptions.is_empty(),
        "{:?}",
        snapshot.assumptions
    );
    component
        .advance_command(
            Command {
                frame: 101,
                buttons: 1,
                ..Command::default()
            },
            &mut EmptyWorld,
        )
        .unwrap();
    message(&mut component, 1, &mut EmptyWorld);
    assert_eq!(
        component.snapshot().unwrap().variables[&101],
        Value::Bool(true)
    );
}

/// A timed chase's duration in milliseconds is worked out in `f32` as his
/// client's begin (`0x7FF78AAAF430`: `mulss` by 1000, `cvttss2si`) does:
/// Rocket Punch's charge `0D06` st36 over `#9271` = 1.4 s (the `f32`
/// 1.39999997615814 in the bundle) is 1400 ms (1399 in `f64`, which put
/// its payload a millisecond off his client's).
#[test]
fn a_timed_chases_duration_is_its_clients_f32_milliseconds() {
    let graphs = store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateChaseVar",
                Some(0),
                json!({"m_out_Var":var(100,false),"m_EB0FC261":0.0,"m_destination":1.0,
                    "m_5BEFF040":{"$":"STUConfigVarFloat","m_value":1.399_999_976_158_142}}),
            ),
        ],
        json!([1]),
        json!([0]),
    )]);
    let snapshot = initialize(
        &graphs,
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    let chase = snapshot.instances[&1].states[&0].chase.as_ref().unwrap();
    assert_eq!(chase.remaining_ms, Some(1400));
}

/// The native rate step (`0x7FF78AAAFD57` / `0x7FF78AAAFD5C`) converts
/// milliseconds with cvtsi2ss and mulss by f32 0.001, then mulss by rate.
/// A double intermediate differs for Storm Bow's 608 ms draw.
#[test]
fn a_timed_chases_rate_step_uses_the_clients_f32_seconds() {
    let chase = ChasePayload {
        current: Value::Float(0.0),
        reached: false,
        remaining_ms: None,
        last_ms: 0,
        timed: Some(TimedChase {
            destination: Value::Float(1.0),
            rate: 1.375,
        }),
    };
    assert_eq!(
        chase.value_at(608),
        Value::Float(f64::from(608.0_f32 * 0.001_f32 * 1.375_f32))
    );
}

/// A stepping chase that keeps running (`m_CB671004`) follows its
/// destination after it arrives, as the client's update `0x7FF78AAB1050`
/// does: Reinhardt's barrier pitch limit (`0095` st21 into #502, 150 a
/// second toward the ground ahead of him) stood at the spawn's value while
/// he walked on, and his client held his pitch where the server didn't.
#[test]
fn a_running_chase_follows_its_destination_after_it_arrives() {
    let fixture = graph(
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
                "STUStatescriptStateChaseVar",
                Some(0),
                json!({
                    "m_out_Var":var(502,false),"m_EB0FC261":0,
                    "m_destination":var(503,false),"m_9B0385B4":10,"m_CB671004":1,
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    component
        .set_instance_variable(1, 503, Value::Float(0.25), &mut EmptyWorld)
        .unwrap();
    let limit = |component: &Component| {
        component.resolved_variable(
            1,
            Variable {
                scope: Scope::Instance,
                id: 502,
            },
        )
    };
    // 10 a second: 0.16 a frame, so 0.25 is reached by frame 2.
    for frame in 1..=4 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
    }
    assert_eq!(limit(&component), Some(Value::Float(0.25)));
    component
        .set_instance_variable(1, 503, Value::Float(0.75), &mut EmptyWorld)
        .unwrap();
    component.advance_frame(5, &mut EmptyWorld).unwrap();
    let Some(Value::Float(moving)) = limit(&component) else {
        panic!("{:?}", limit(&component));
    };
    assert!(0.25 < moving && moving < 0.75, "{moving}");
    for frame in 6..=9 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
    }
    assert_eq!(limit(&component), Some(Value::Float(0.75)));
    assert!(component.snapshot().unwrap().instances[&1].states[&0].active);
}

#[test]
fn keyed_set_var_replaces_equal_keys_and_an_uncastable_ray_only_follows_its_plug() {
    let keyed = |position, key: i64, value: i64, next: u16| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({
                "m_out_Var":var(100,true),
                "m_key":{"$":"STUConfigVarInt","m_value":key},
                "m_value":{"$":"STUConfigVarInt","m_value":value},
                "m_outPlug":plug(&[(next,"m_inPlug")], &[]),
            }),
        )
    };
    let graphs = store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_inPlug")]),
            keyed(1, 7, 1, 2),
            keyed(2, 8, 2, 3),
            keyed(3, 7, 3, 4),
            node(
                4,
                "STU_08D6BA6E",
                None,
                json!({
                    "m_out_HitSomething":var(101,true),
                    "m_outPlug":plug(&[(5,"m_inPlug")], &[]),
                }),
            ),
            set_entity(5, 102, json!(true)),
        ],
        json!([]),
        json!([0]),
    )]);
    let snapshot = initialize(
        &graphs,
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    assert_eq!(
        snapshot.variables[&100],
        Value::Map(vec![
            (Value::Integer(8), Value::Integer(2)),
            (Value::Integer(7), Value::Integer(3)),
        ])
    );
    assert!(!snapshot.variables.contains_key(&101));
    assert_eq!(snapshot.variables[&102], Value::Bool(true));
    assert_eq!(
        snapshot
            .assumptions
            .iter()
            .map(|item| (item.class.as_str(), item.answer))
            .collect::<Vec<_>>(),
        [("STU_08D6BA6E m_startPosWS", "casts nothing")]
    );
}

#[test]
fn stop_ability_stops_every_running_ability_of_the_instance() {
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateAbility",
                Some(0),
                json!({"m_6EEEC0AA":plug(&[(2,"m_inPlug")], &[])}),
            ),
            set_entity(2, 100, json!(true)),
            node(
                3,
                "STU_187D5125",
                None,
                json!({"m_outPlug":plug(&[(4,"m_inPlug")], &[])}),
            ),
            set_entity(4, 101, json!(true)),
            on_message(5, 1, 3, "m_inPlug"),
        ],
        json!([1]),
        json!([0, 5]),
    )]));
    let mut component = start(graphs, 100, &mut EmptyWorld);
    component.advance_frame(101, &mut EmptyWorld).unwrap();
    let flags = |component: &Component| component.snapshot().unwrap().instances[&1].states[&0].kind;
    assert_eq!(
        flags(&component),
        StateKind::Ability {
            flags: ABILITY_RUNNING
        }
    );
    message(&mut component, 1, &mut EmptyWorld);
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.variables[&100], Value::Bool(true));
    assert_eq!(snapshot.variables[&101], Value::Bool(true));
    assert_eq!(flags(&component), StateKind::Ability { flags: 0 });
}

#[test]
fn messages_to_other_entities_go_through_the_world_and_reach_every_instance() {
    const OTHER: u32 = 0xa000_0201;
    #[derive(Default)]
    struct Router(Vec<(u32, u32, u64, Variables)>);
    impl World for Router {
        fn send_message(
            &mut self,
            source: Site,
            target: u32,
            message: u64,
            parameters: &Variables,
        ) -> bool {
            self.0
                .push((source.entity, target, message, parameters.clone()));
            true
        }
    }
    // An action, and a SendGameMessage state whose target kind
    // `STU_9B213168` names the entities of its `m_targets` (`0C8E` st41).
    let sender = graph(
        42,
        vec![
            entry(&[(1, "m_inPlug"), (2, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptActionSendGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000005"},
                    "m_target":var(90,true),
                    "m_params":[{"m_B5051BCE":"0x0D80000000000007","m_value":{"$":"STUConfigVarInt","m_value":9}}],
                }),
            ),
            node(
                2,
                "STU_38EE1100",
                Some(0),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000006"},
                    "m_target":{"$":"STU_9B213168","m_targets":var(90,true)},
                }),
            ),
        ],
        json!([2]),
        json!([0]),
    );
    let receiver = graph(
        43,
        vec![node(
            0,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":"0x0240000000000005"},
                "m_params":[{"m_B5051BCE":"0x0D80000000000007","m_out_Var":var(100,false)}],
                "m_B60ABDA4":var(40,false),
            }),
        )],
        json!([]),
        json!([0]),
    );
    let graphs = Arc::new(store(vec![sender, receiver]));
    let mut router = Router::default();
    start_with(
        Arc::clone(&graphs),
        Variables::from([(90, Value::Entity(OTHER))]),
        100,
        &mut router,
    );
    let parameters = Variables::from([(7, Value::Integer(9))]);
    assert_eq!(
        router.0,
        [
            (
                0xa000_0101,
                OTHER,
                0x0240_0000_0000_0005,
                parameters.clone()
            ),
            (0xa000_0101, OTHER, 0x0240_0000_0000_0006, Variables::new())
        ]
    );
    let mut other = Component::start(
        graphs,
        OTHER,
        Variables::new(),
        vec![Root::new(1, 43), Root::new(2, 43)],
        100,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_eq!(
        other
            .receive_message(
                0xa000_0101,
                0x0240_0000_0000_0005,
                parameters,
                &mut EmptyWorld
            )
            .unwrap(),
        2
    );
    let snapshot = other.snapshot().unwrap();
    // Each entry takes the parameters and the sender (`m_B60ABDA4`).
    for id in [1, 2] {
        assert_eq!(snapshot.instances[&id].variables[&100], Value::Integer(9));
        assert_eq!(
            snapshot.instances[&id].variables[&40],
            Value::Entity(0xa000_0101)
        );
    }

    // The player's own world queues them for the match.
    let mut world = PlayerWorld::new(
        Arc::new(store(Vec::new())),
        0xa000_0100,
        0xa000_0101,
        1,
        PRACTICE_RANGE_MODE,
        SOLDIER,
    );
    let site = Site {
        entity: 0xa000_0101,
        instance: 1,
        graph: 42,
        node: None,
    };
    assert!(world.send_message(site, OTHER, 5, &Variables::new()));
    assert!(!world.send_message(
        Site {
            entity: OTHER,
            ..site
        },
        1,
        5,
        &Variables::new()
    ));
    assert_eq!(
        world.take_messages(),
        [GameMessage {
            sender: 0xa000_0101,
            target: OTHER,
            message: 5,
            parameters: Variables::new()
        }]
    );
    assert!(world.take_messages().is_empty());
}

#[test]
fn a_message_to_every_entity_reaches_the_sender_and_goes_through_the_world() {
    #[derive(Default)]
    struct Broadcaster(Vec<(u32, u64, Variables)>);
    impl World for Broadcaster {
        fn broadcast_message(
            &mut self,
            source: Site,
            message: u64,
            parameters: &Variables,
        ) -> bool {
            self.0.push((source.entity, message, parameters.clone()));
            true
        }
    }
    let channels = |primary, mode| json!({"$":"STU_1D719351","m_6A8DB059":primary,"m_1199BFE0":mode,"m_111E4A0E":0});
    // `0F4A` st5 sends `0700` so; st2's channels are the clients' only.
    // `STU_57692020` names no receivers: every entity (`0686` rid19's
    // `0307`), the sender among them, which takes itself as the sender.
    let fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug"), (2, "m_beginPlug"), (4, "m_inPlug")]),
            node(
                1,
                "STU_38EE1100",
                Some(0),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000006"},
                    "m_target":channels(1, 1),
                    "m_params":[{"m_B5051BCE":"0x0D80000000000007","m_value":{"$":"STUConfigVarInt","m_value":9}}],
                }),
            ),
            node(
                2,
                "STU_38EE1100",
                Some(1),
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000008"},
                    "m_target":channels(0, 1),
                }),
            ),
            node(
                3,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000006"},
                    "m_params":[{"m_B5051BCE":"0x0D80000000000007","m_out_Var":var(100,false)}],
                }),
            ),
            node(
                4,
                "STU_57692020",
                None,
                json!({"m_gameMessage":{"m_gameMessage":"0x024000000000000A"}}),
            ),
            node(
                5,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x024000000000000A"},
                    "m_B60ABDA4":var(41,false),
                }),
            ),
        ],
        json!([1, 2]),
        json!([0, 3, 5]),
    );
    let graphs = Arc::new(store(vec![fixture]));
    let mut world = Broadcaster::default();
    let mut component = start(Arc::clone(&graphs), 100, &mut world);
    component.advance_frame(101, &mut world).unwrap();
    let parameters = Variables::from([(7, Value::Integer(9))]);
    // In the VM's order: the in-plug action's message, then the begun state's.
    assert_eq!(
        world.0,
        [
            (0xa000_0101, 0x0240_0000_0000_000a, Variables::new()),
            (0xa000_0101, 0x0240_0000_0000_0006, parameters.clone())
        ]
    );
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.instances[&1].variables[&100], Value::Integer(9));
    assert_eq!(
        snapshot.instances[&1].variables[&41],
        Value::Entity(0xa000_0101)
    );
    assert!(snapshot.initialization_complete());
    // A world that can't reach every entity refuses it.
    let component = start(graphs, 100, &mut EmptyWorld);
    assert_eq!(
        component.snapshot().unwrap().diagnostics[0].issue,
        Issue::UnsupportedField("broadcast game message delivery")
    );
}

#[test]
fn filter_array_keeps_its_output_the_candidates_that_pass() {
    const TAG: u64 = 0x0d60_0000_0000_0310;
    const ROOM: u64 = 0x0d60_0000_0000_04b3;
    const ENTITIES: [u32; 3] = [0xa000_0201, 0xa000_0202, 0xa000_0203];
    struct Rooms;
    impl World for Rooms {
        fn entities_with_tag(&self, _site: Site, tag: u64) -> Option<Vec<u32>> {
            (tag == ROOM).then(|| ENTITIES.to_vec())
        }
        fn has_target_tag(&self, _site: Site, entity: u32, tag: u64) -> Option<bool> {
            Some(tag == TAG && entity == ENTITIES[1])
        }
        /// A body of team 0, one of team 1 and a placeable.
        fn entity_filter_flags(&self, _site: Site, entity: u32) -> Option<u64> {
            let word = [0x0080_0001, 0x0100_0001, 0];
            Some(word[ENTITIES.iter().position(|&known| known == entity)?])
        }
    }
    let tag = |tag: u64| json!({"$":"STU_357DABBB","m_7D7C86A1":format!("0x{tag:016X}"),"m_resourceKey":null});
    let filter = |flags: u64, extra: Json| {
        let mut filter = json!({
            "$":"STUConfigVarFilter","m_84065FD1":flags,"m_1E14CCA8":0,"m_4EA686DB":0,
            "m_27CF71D5":0,"m_66747E7D":0,"m_89831602":0,
        });
        for (key, value) in extra.as_object().unwrap() {
            filter[key] = value.clone();
        }
        filter
    };
    // The candidate is every parameter: keep those above 1.
    let above_one = json!({"m_condition":{"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[13,0,6,0,36,0], "m_dynamicVars":[var(8, false)], "m_D99EF254":[1.0]
    }}});
    let filter_array = |position, state, source: Json, filter: Json, output| {
        node(
            position,
            "STU_0A6BE10E",
            Some(state),
            json!({
                "m_814F8EC3":source, "m_filter":filter, "m_F2805C84":var(output, true),
                "m_C485751C":0, "m_A70DB860":{"$":"STUStatescriptOutputPlug","links":[]},
            }),
        )
    };
    // A tag the client's refilter (0x7FF78AAAE450) tests a candidate other
    // than an entity without: only the condition.
    let mut tag_and_above_one = above_one.clone();
    tag_and_above_one["m_9C7BD8B8"] = tag(TAG);
    let fixture = graph(
        42,
        vec![
            entry(&[
                (1, "m_beginPlug"),
                (2, "m_beginPlug"),
                (3, "m_beginPlug"),
                (4, "m_beginPlug"),
                (5, "m_beginPlug"),
            ]),
            filter_array(1, 0, var(90, true), filter(0, above_one), 91),
            // `0F4A` st88: the rooms of a tag (`STU_EB216A0B`) that carry
            // another.
            filter_array(
                2,
                1,
                json!({"$":"STU_EB216A0B","m_9C7BD8B8":tag(ROOM)}),
                filter(0, json!({"m_9C7BD8B8":tag(TAG)})),
                92,
            ),
            // `0E8E` st2: the team 0 bodies of a list (the masks of
            // `ScriptHost_EntityPassesFilter` against the filter words).
            filter_array(
                3,
                2,
                json!({"$":"STU_EB216A0B","m_9C7BD8B8":tag(ROOM)}),
                filter(0x0080_0000, json!({})),
                93,
            ),
            // `0F4A` rid280: a tag still unset lists no tag (the list
            // builder 0x7FF789CC2C10 leaves a null one out), and an empty
            // any-of list passes every entity.
            filter_array(
                4,
                3,
                json!({"$":"STU_EB216A0B","m_9C7BD8B8":tag(ROOM)}),
                filter(0, json!({"m_9C7BD8B8":var(94, false)})),
                95,
            ),
            filter_array(5, 4, var(90, true), filter(0, tag_and_above_one), 96),
        ],
        json!([1, 2, 3, 4, 5]),
        json!([0]),
    );
    let graphs = Arc::new(store(vec![fixture]));
    let numbers =
        |values: &[i64]| Value::Array(values.iter().copied().map(Value::Integer).collect());
    let mut component = start_with(
        graphs,
        Variables::from([(90, numbers(&[1, 2, 3]))]),
        100,
        &mut Rooms,
    );
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.variables[&91], numbers(&[2, 3]));
    assert_eq!(
        snapshot.variables[&92],
        Value::Array(vec![Value::Entity(ENTITIES[1])])
    );
    assert_eq!(
        snapshot.variables[&93],
        Value::Array(vec![Value::Entity(ENTITIES[0])])
    );
    assert_eq!(
        snapshot.variables[&95],
        Value::Array(ENTITIES.into_iter().map(Value::Entity).collect())
    );
    assert_eq!(snapshot.variables[&96], numbers(&[2, 3]));
    assert!(snapshot.assumptions.is_empty());
    // A change of the source filters again.
    component
        .set_entity_variable(90, numbers(&[5, 0]), &mut Rooms)
        .unwrap();
    component.advance_frame(101, &mut Rooms).unwrap();
    assert_eq!(component.snapshot().unwrap().variables[&91], numbers(&[5]));
}

#[test]
fn player_world_answers_the_ruleset_defaults_of_its_hero_and_mode() {
    let rulesets = crate::rulesets::Rulesets::from_json(
        br#"{"schemas": {
            "0x0A3000000000001B": {"10265": 1.0},
            "0x0A30000000000060": {"29450": true}
        },
        "heroes": {"0x02E0000000000003": ["0x0A3000000000001B"]},
        "modes": {"0x023000000000005A": ["0x0A30000000000060"]}}"#,
    )
    .unwrap();
    let mut world = PlayerWorld::new(
        Arc::new(store(Vec::new()).with_rulesets(Arc::new(rulesets))),
        0xa000_0100,
        0xa000_0101,
        1,
        PRACTICE_RANGE_MODE,
        0x02e0_0000_0000_0003,
    );
    // Tracer's clip size scalar and the Practice Range's own schema.
    assert_eq!(world.ruleset(0x2819), Some(Value::Float(1.0)));
    assert_eq!(world.ruleset(0x730a), Some(Value::Bool(true)));
    assert_eq!(world.ruleset(0x2982), None);
    world.hero = SOLDIER;
    assert_eq!(world.ruleset(0x2819), None);
}

/// The clip size scalar `0x2819` comes from the heroes' ruleset schema, so
/// Tracer's pistols load a 40-round magazine (`ow174/game/script/rulesets.py`).
#[test]
#[ignore = "requires a local 1.74 graph pack"]
fn tracer_pistols_load_forty_rounds_from_the_ruleset_defaults() {
    const TRACER: u64 = 0x02e0_0000_0000_0003;
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let body = &graphs.bodies()[&0x0400_0000_0000_0001];
    assert_eq!(body.hero.as_deref(), Some("0x02E0000000000003"));
    let mut world = PlayerWorld::new(
        Arc::clone(&graphs),
        0xa000_0100,
        0xa000_0101,
        1,
        PRACTICE_RANGE_MODE,
        TRACER,
    );
    let mut component = Component::start(
        Arc::clone(&graphs),
        0xa000_0101,
        player_entity_variables(body, 150.0, 150.0),
        player_roots(body, &graphs).unwrap(),
        999,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(999, &mut world).unwrap();
    let pistols = component
        .snapshot()
        .unwrap()
        .instances
        .iter()
        .find(|(_, instance)| instance.graph == 0x0016)
        .map(|(&id, _)| id)
        .unwrap();
    let variable = |component: &Component, id| {
        component
            .resolved_variable(
                pistols,
                Variable {
                    scope: Scope::Instance,
                    id,
                },
            )
            .unwrap()
    };
    assert_eq!(variable(&component, 198), Value::Integer(40));
    assert_eq!(variable(&component, 53), Value::Integer(40));
    for frame in 1000..1030 {
        component
            .advance_command(
                Command {
                    frame,
                    buttons: 1,
                    ..Command::default()
                },
                &mut world,
            )
            .unwrap();
    }
    assert!(!component.machine.shots.is_empty());
    assert!(expr::to_int(&variable(&component, 53), 40) < 40);
}

/// leafall903/ORPHEUS (MIT) e5463e3
/// `test_held_primary_updates_owner_spread_and_recovers_on_release`:
/// Wrecking Ball's Quad Cannons (graph `1514` state 9, ramp 20) grow the
/// linked spread variable 231 each shot while the trigger is held, and the
/// owner's reticle (entity variable 243, a graph's expression over it)
/// follows: 0.2 and 0.4° after 4 shots, 1 and 2° after 20.
#[test]
#[ignore = "requires a local 1.74 graph pack"]
fn wrecking_balls_reticle_follows_the_growing_spread() {
    const WRECKING_BALL: u64 = 0x02e0_0000_0000_01ca;
    const QUAD_CANNONS: u32 = 0x1514;
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    let body = &graphs.bodies()[&0x0400_0000_0000_200b];
    let mut world = PlayerWorld::new(
        Arc::clone(&graphs),
        0xa000_0100,
        0xa000_0101,
        TEAM_ONE,
        PRACTICE_RANGE_MODE,
        WRECKING_BALL,
    );
    world.pool_types_known = true;
    world.unknowns = Unknowns::Tolerate;
    let mut component = Component::start(
        Arc::clone(&graphs),
        0xa000_0101,
        player_entity_variables(body, 600.0, 600.0),
        player_roots(body, &graphs).unwrap(),
        999,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    let cannons = component
        .snapshot()
        .unwrap()
        .instances
        .iter()
        .find(|(_, instance)| instance.graph == QUAD_CANNONS)
        .map(|(&id, _)| id)
        .unwrap();
    let read = |component: &Component, scope, id| {
        expr::to_float(
            &component
                .resolved_variable(cannons, Variable { scope, id })
                .unwrap(),
        )
    };
    let mut frame = 999;
    let mut advance = |component: &mut Component, frames: u32, buttons: u32| {
        for _ in 0..frames {
            frame += 1;
            component
                .advance_command(
                    Command {
                        frame,
                        buttons,
                        ..Command::default()
                    },
                    &mut world,
                )
                .unwrap();
        }
    };
    advance(&mut component, 24, 0);
    assert_eq!(read(&component, Scope::Entity, 243), 0.0);
    advance(&mut component, 9, 1);
    assert_eq!(read(&component, Scope::Instance, 53), 76.0);
    assert!((read(&component, Scope::Instance, 231) - 0.2).abs() < 1e-6);
    assert!((read(&component, Scope::Entity, 243) - 0.4).abs() < 1e-6);
    advance(&mut component, 41, 1);
    assert_eq!(read(&component, Scope::Instance, 53), 60.0);
    assert_eq!(
        (
            read(&component, Scope::Instance, 231),
            read(&component, Scope::Entity, 243)
        ),
        (1.0, 2.0)
    );
}

/// The bodies a target search can find, as a match lists them, with the
/// target tags each lists.
struct Bodies(Vec<TargetCandidate>);

impl World for Bodies {
    fn target_candidates(&self, _site: Site) -> Option<&[TargetCandidate]> {
        Some(&self.0)
    }

    fn has_target_tag(&self, _site: Site, entity: u32, tag: u64) -> Option<bool> {
        let body = self.0.iter().find(|body| body.entity == entity)?;
        Some(body.tags.as_ref()?.contains(&tag))
    }
}

const SEARCHER: u32 = 0xa000_0101;
const ALLY: u32 = 0xa000_0201;
const FAR_ALLY: u32 = 0xa000_0202;
const DEAD_ALLY: u32 = 0xa000_0203;
const ENEMY: u32 = 0xa000_0301;
const SECOND_ENEMY: u32 = 0xa000_0302;

fn body(entity: u32, team: u8, feet: [f64; 3]) -> TargetCandidate {
    TargetCandidate {
        possession: expr::BodyPossession::same(Some(entity)),
        published_hero: None,
        entity,
        velocity: None,
        team: Some(team),
        dead: false,
        filter: (0x80_0000 << team) | 0x1_0041,
        controller: None,
        player: None,
        ai: false,
        ai_control: None,
        feet,
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
        spawned: Vec::new(),
        movement_parent: None,
    }
}

/// `STU_FDBB0B67` of another entity, read on a body that lists it (Zarya's
/// bubble `0256`, run on the bubble, reads the protected body's #2390:
/// rid8/rid39 place the bubble 1.0 or 1.5 × it above its root, rid40 sizes
/// it): 1 for a listed body without the Workshop's scale override
/// (`#31210e`, read from its published variables); its override, which the
/// server doesn't model, and an entity it doesn't list refuse.
#[test]
fn the_scale_of_a_listed_body_is_its_own_read_through_the_world() {
    let read = graph(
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
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(200, false),
                    "m_value":{"$":"STU_FDBB0B67","m_entity":var(400, true)}}),
            ),
        ],
        json!([]),
        json!([0]),
    );
    let scale = |target: u32, scale_override: Value| {
        let graphs = Arc::new(store(vec![read.clone()]));
        let mut world = PlayerWorld::new(Arc::clone(&graphs), 0xa000_0100, SEARCHER, 0x41, 0, 0);
        world.targets = Some(vec![
            body(SEARCHER, 0, [0.0; 3]),
            body(ALLY, 0, [2.0, 0.0, 0.0]),
        ]);
        let published: Arc<[(u32, Variables)]> =
            Arc::from([(ALLY, Variables::from([(31_210, scale_override)]))]);
        world.install_foreign_snapshot(&published);
        let component = Component::start(
            graphs,
            SEARCHER,
            Variables::from([(400, Value::Entity(target))]),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.snapshot().unwrap().instances[&1]
            .variables
            .get(&200)
            .cloned()
    };
    assert_eq!(scale(ALLY, Value::Null), Some(Value::Float(1.0)));
    assert_eq!(scale(ALLY, Value::Integer(1)), Some(Value::Float(1.0)));
    assert_eq!(scale(ALLY, Value::Float(1.25)), None);
    assert_eq!(scale(FAR_ALLY, Value::Null), None);
}

/// `STU_BD2D717B` in a world that lists the match's bodies: the bodies a
/// participant (a player or an AI hero) possesses, in the listed order; a
/// training bot is no participant. A world that lists none can't tell.
#[test]
fn the_participants_bodies_are_the_listed_bodies_of_players() {
    let site = Site {
        entity: SEARCHER,
        instance: 1,
        graph: 42,
        node: None,
    };
    let player = |entity: u32| TargetCandidate {
        controller: Some(entity & !0xff),
        player: Some(entity & !0xff),
        ..body(entity, 0, [0.0; 3])
    };
    let training_bot = TargetCandidate {
        controller: Some(0x8000_0601),
        ai: true,
        ..body(ALLY, 1, [0.0; 3])
    };
    let world = Bodies(vec![player(ENEMY), training_bot, player(SEARCHER)]);
    for primary in [false, true] {
        assert_eq!(
            world.participant_bodies(site, primary),
            Some(vec![ENEMY, SEARCHER])
        );
        assert_eq!(EmptyWorld.participant_bodies(site, primary), None);
    }
    // One player's pilot kept behind the mech he plays.
    let bodies = expr::BodyPossession::new(Some(SECOND_ENEMY), Some(ENEMY));
    let mut kept = player(ENEMY);
    kept.possession = bodies;
    let mut played = player(SECOND_ENEMY);
    played.possession = bodies;
    let world = Bodies(vec![played, kept]);
    assert_eq!(
        world.participant_bodies(site, false),
        Some(vec![SECOND_ENEMY])
    );
    assert_eq!(world.participant_bodies(site, true), Some(vec![ENEMY]));
}

#[test]
fn foreign_health_reads_keep_pool_kinds_and_a_known_zero_pool_set() {
    use crate::vitals::{PoolFlags, Vitals};

    let site = Site {
        entity: SEARCHER,
        instance: 1,
        graph: 42,
        node: None,
    };
    let mut vitals = Vitals::empty();
    vitals.add_pool(PoolKind::Health, 200.0, 80.0).unwrap();
    vitals.add_pool(PoolKind::Armour, 100.0, 60.0).unwrap();
    vitals.add_pool(PoolKind::Shields, 75.0, 30.0).unwrap();
    vitals
        .add_pool_with_flags(
            PoolKind::Shields,
            50.0,
            40.0,
            PoolFlags {
                temporary: true,
                normal: false,
                exclude_from_normal: false,
            },
            None,
        )
        .unwrap();
    let mut world = Bodies(vec![body(ALLY, 0, [0.0; 3])]);
    world.0[0].health = Some(vitals.health_snapshot());
    for scope in [HealthScope::Normal, HealthScope::All] {
        assert_eq!(
            world.listed_health(site, ALLY, scope, Some(PoolKind::Health), false),
            Some(80.0)
        );
        assert_eq!(
            world.listed_health(site, ALLY, scope, Some(PoolKind::Armour), false),
            Some(60.0)
        );
    }
    assert_eq!(
        world.listed_health(site, ALLY, HealthScope::Normal, None, false),
        Some(170.0)
    );
    assert_eq!(
        world.listed_health(site, ALLY, HealthScope::All, None, false),
        Some(210.0)
    );
    assert_eq!(
        world.listed_health(
            site,
            ALLY,
            HealthScope::Normal,
            Some(PoolKind::Shields),
            true
        ),
        Some(75.0)
    );
    assert_eq!(
        world.listed_health(site, ALLY, HealthScope::All, Some(PoolKind::Shields), true),
        Some(125.0)
    );
    assert_eq!(
        world.listed_health(site, ENEMY, HealthScope::All, None, false),
        None
    );
    // An actor the listed body owns answers from its own pools: Reinhardt's
    // `0095` pos21 reads his barrier's (#38, 1600 at most) into #586.
    const BARRIER: u32 = 0x8f00_0001;
    let mut barrier = Vitals::empty();
    barrier.add_pool(PoolKind::Health, 1600.0, 1577.5).unwrap();
    world.0[0].spawned = vec![OwnedEntity {
        entity: BARRIER,
        projectile: false,
        position: [1.0, 2.0, 3.0],
        health: Some(barrier.health_snapshot()),
    }];
    assert_eq!(world.entity_position(site, BARRIER), Some([1.0, 2.0, 3.0]));
    assert_eq!(
        world.listed_health(site, BARRIER, HealthScope::All, None, false),
        Some(1577.5)
    );
    assert_eq!(
        world.listed_health(
            site,
            BARRIER,
            HealthScope::All,
            Some(PoolKind::Health),
            true
        ),
        Some(1600.0)
    );
    world.0[0].spawned[0].health = None;
    assert_eq!(
        world.listed_health(site, BARRIER, HealthScope::All, None, false),
        None
    );

    // Keep the same listed body, but publish its now-empty authoritative
    // pools. A foreign death criterion needs zero, not missing metadata.
    world.0[0].dead = true;
    world.0[0].health = Some(Vitals::empty().health_snapshot());
    assert_eq!(world.0[0].entity, ALLY);
    for scope in [HealthScope::Normal, HealthScope::All] {
        for kind in [
            None,
            Some(PoolKind::Health),
            Some(PoolKind::Armour),
            Some(PoolKind::Shields),
        ] {
            for maximum in [false, true] {
                assert_eq!(
                    world.listed_health(site, ALLY, scope, kind, maximum),
                    Some(0.0)
                );
            }
        }
    }
    world.0[0].health = None;
    assert_eq!(
        world.listed_health(site, ALLY, HealthScope::All, None, false),
        None
    );
    world.0.clear();
    assert_eq!(
        world.listed_health(site, ALLY, HealthScope::All, None, false),
        None
    );
}

/// A cone takes a body when its capsule's surface comes within the
/// half-angle, not only its axis: the client's own test of the Tactical
/// Visor's cone (`0x7FF789B9E660`, hooked in a game run on 2026-11-22,
/// refs report `CombatFeel.md`) with these inputs took the Training Bot
/// 22.5° from its axis at 24° up (the axis point was at 24.3°, outside),
/// and left it at 27° up.
#[test]
fn a_cone_takes_a_body_whose_surface_is_inside_it() {
    let bot = TargetCandidate {
        height: 2.0,
        radius: 0.5,
        ..body(ENEMY, 1, [46.480_468_75, 2.0, 10.191_406_25])
    };
    let centre = [44.868_164_062_5, 3.550_030_469_894_409, 20.906_25];
    let cone = |direction| targets::Cone {
        direction,
        cos: [0.923_879_504_203_796_4; 2],
        cylinder: None,
    };
    let taken = cone([
        0.135_743_021_965_026_86,
        0.407_256_245_613_098_14,
        -0.903_170_049_190_521_2,
    ]);
    assert!(targets::in_cone(&bot, centre, &taken, 45.0, 0.0));
    let left = cone([
        0.132_273_226_976_394_65,
        0.456_022_411_584_854_1,
        -0.880_083_680_152_893_1,
    ]);
    assert!(!targets::in_cone(&bot, centre, &left, 45.0, 0.0));
    // A metre more of body (`m_16BDE607`) reaches into it.
    assert!(targets::in_cone(&bot, centre, &left, 45.0, 1.0));
}

/// The listed bodies tell another body's current possessor
/// (`STU_F7262B36`): its controller, as Biotic Grenade's enemy aura `0C72`
/// rid21 asks of the thrower's body on the body it hit. A controller or an
/// unlisted entity isn't a listed body.
#[test]
fn a_listed_bodys_current_possessor_is_its_controller() {
    const CONTROLLER: u32 = 0xa000_0300;
    let bodies = [TargetCandidate {
        controller: Some(CONTROLLER),
        ..body(ENEMY, 1, [0.0; 3])
    }];
    let possessor = |entity| listed_relation(&bodies, EntityRelation::CurrentPossessor, entity);
    assert_eq!(possessor(ENEMY), Some(CONTROLLER));
    assert_eq!(possessor(CONTROLLER), None);
    assert_eq!(possessor(ALLY), None);
}

/// Soldier: 76's search when his Biotic Field lands (`0257` st6): a 10 m
/// sphere a metre over his feet, allies (`m_66747E7D` 1) but not himself
/// (`m_89831602` 4), living (`m_4EA686DB` 16) heroes (`m_84065FD1` 1); the
/// targets to #375, their count to #1192. A switch reads the count. It
/// tests the found bodies again (`m_32AFE9AA`) and, unlike `0257` (every
/// 12 frames, `m_DD792FF0` 3), searches every frame unless `extra` says.
fn search_fixture(filter: Json, extra: Json) -> GraphStore {
    let mut search = json!({
        "m_8DCA77B6":{"$":"STU_B5A0CAF0"},
        "m_05BE62DD":{"$":"STUConfigVarVec3","m_value":{"X":0.0,"Y":1.0,"Z":0.0}},
        "m_radius":{"$":"STUConfigVarInt","m_value":10},
        "m_A30B383E":{"$":"STUConfigVarInt","m_value":360},
        "m_filter":filter,
        "m_8A2905A0":var(375, false),
        "m_1B89EA79":var(1192, false),
        "m_8CBE558B":{"$":"STUConfigVarInt","m_value":0},
        "m_DD792FF0":0, "m_08285CD6":1, "m_E4A295CE":1, "m_32AFE9AA":1,
    });
    for (key, value) in extra.as_object().unwrap() {
        search[key] = value.clone();
    }
    store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug"), (2, "m_beginPlug")], &[])}),
            ),
            node(1, "STUStatescriptStateTrackTargets", Some(0), search),
            node(
                2,
                "STUStatescriptStateBooleanSwitch",
                Some(1),
                json!({"m_condition":{"$":"STU_919FD47C","m_expression":{
                    "m_opcodes":[8,0,6,0,36,0], "m_dynamicVars":[var(1192, false)],
                    "m_D99EF254":[0.0]
                }}}),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    )])
}

fn allies_filter() -> Json {
    json!({"$":"STUConfigVarFilter","m_84065FD1":1,"m_1E14CCA8":0,"m_4EA686DB":16,
        "m_27CF71D5":0,"m_66747E7D":1,"m_89831602":4,"m_condition":null})
}

fn found(component: &Component) -> (Vec<u32>, Value, Value, StateKind) {
    let snapshot = component.snapshot().unwrap();
    let instance = &snapshot.instances[&1];
    (
        instance.states[&0]
            .tracked
            .iter()
            .map(|target| target.entity)
            .collect(),
        instance.variables.get(&375).cloned().unwrap_or(Value::Null),
        instance
            .variables
            .get(&1192)
            .cloned()
            .unwrap_or(Value::Null),
        instance.states[&1].kind,
    )
}

#[test]
fn target_search_uses_supplied_filter_words_not_participant_ownership() {
    let mut filter = allies_filter();
    filter["m_84065FD1"] = json!(64);
    let mut actor = body(ALLY, 0, [3.0, 0.0, 0.0]);
    actor.controller = Some(0xa000_0200);
    actor.player = actor.controller;
    // Routing and an independently supplied category do not imply kind64.
    actor.filter = 0x80_0000 | 0x1_0000 | 0x4_0000;
    let mut world = Bodies(vec![body(SEARCHER, 0, [0.0; 3]), actor]);
    let mut component = Component::start(
        Arc::new(search_fixture(filter, json!({}))),
        SEARCHER,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(found(&component).0.is_empty());
    world.0[1].filter |= 64;
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(found(&component).0, vec![ALLY]);
    world.0[1].controller = None;
    world.0[1].player = None;
    component.advance_frame(2, &mut world).unwrap();
    assert_eq!(found(&component).0, vec![ALLY]);
    world.0[1].filter &= !64;
    component.advance_frame(3, &mut world).unwrap();
    assert!(found(&component).0.is_empty());
}

/// A body entering the sphere joins the targets and one leaving it, or
/// dying, goes; each change rewrites the outputs, and the switch reading
/// the count follows. The searcher, the enemy, the dead and the far ally
/// are never found. The owner frame's list holds only dropped targets
/// still waiting (`m_93AB8C13`, unset): it is empty, the bit alone.
#[test]
fn a_target_search_follows_bodies_in_and_out_of_its_sphere() {
    use crate::{
        codecs::CodecTable,
        snapshot::{SnapshotEncoder, View},
    };

    let graphs = Arc::new(search_fixture(allies_filter(), json!({})));
    let mut dead = body(DEAD_ALLY, 0, [1.0, 0.0, 0.0]);
    dead.dead = true;
    dead.filter |= targets::DEAD;
    let mut world = Bodies(vec![
        body(SEARCHER, 0, [0.0; 3]),
        body(ALLY, 0, [3.0, 0.0, 0.0]),
        body(ENEMY, 1, [2.0, 0.0, 0.0]),
        body(FAR_ALLY, 0, [30.0, 0.0, 0.0]),
        dead,
    ]);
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
    let entities = |entities: &[u32]| {
        Value::Array(
            entities
                .iter()
                .map(|&entity| Value::Entity(entity))
                .collect(),
        )
    };
    assert_eq!(
        found(&component),
        (
            vec![ALLY],
            entities(&[ALLY]),
            Value::Integer(1),
            StateKind::BooleanSwitch(true)
        )
    );

    // The far ally walks in, within 10 m of the sphere's centre.
    world.0[3].feet = [9.5, 0.0, 0.0];
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(
        found(&component),
        (
            vec![ALLY, FAR_ALLY],
            entities(&[ALLY, FAR_ALLY]),
            Value::Integer(2),
            StateKind::BooleanSwitch(true)
        )
    );
    let snapshot = component.snapshot().unwrap();
    let codecs = CodecTable::client();
    let encoder = SnapshotEncoder::new(&graphs, &codecs);
    let owner = encoder.project(snapshot, View::Owner).unwrap();
    assert_eq!(
        owner.state_payload(1, 0).unwrap()["targets"],
        Value::Array(Vec::new())
    );
    encoder.full(&owner).unwrap();

    // The first ally walks off; the other stays.
    world.0[1].feet = [40.0, 0.0, 0.0];
    component.advance_frame(2, &mut world).unwrap();
    assert_eq!(
        found(&component),
        (
            vec![FAR_ALLY],
            entities(&[FAR_ALLY]),
            Value::Integer(1),
            StateKind::BooleanSwitch(true)
        )
    );

    // The other dies: nobody is left, and the switch turns.
    world.0[3].dead = true;
    world.0[3].filter |= targets::DEAD;
    component.advance_frame(3, &mut world).unwrap();
    assert_eq!(
        found(&component),
        (
            Vec::new(),
            entities(&[]),
            Value::Integer(0),
            StateKind::BooleanSwitch(false)
        )
    );
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.initialization_complete());
    // Every field this form sets is understood: no assumption.
    assert!(
        !snapshot
            .assumptions
            .iter()
            .any(|item| item.class.starts_with("STUStatescriptStateTrackTargets")),
        "{:?}",
        snapshot.assumptions
    );
}

/// Grace holds a dropped body for 700 ms; re-entry clears the timer.
#[test]
fn target_grace_expires_and_reentry_resets_the_drop_time() {
    use crate::{
        codecs::CodecTable,
        snapshot::{SnapshotEncoder, View},
    };
    let graphs = Arc::new(search_fixture(
        allies_filter(),
        json!({
            "m_93AB8C13":{"$":"STUConfigVarFloat","m_value":0.7}
        }),
    ));
    let mut world = Bodies(vec![
        body(SEARCHER, 0, [0.0; 3]),
        body(ALLY, 0, [1.0, 0.0, 0.0]),
    ]);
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
    world.0[1].feet = [40.0, 0.0, 0.0];
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(found(&component).0, [ALLY]);
    world.0[1].feet = [1.0, 0.0, 0.0];
    component.advance_frame(2, &mut world).unwrap();
    assert!(
        component.snapshot().unwrap().instances[&1].states[&0]
            .dropped_targets
            .is_empty()
    );
    world.0[1].feet = [40.0, 0.0, 0.0];
    let dropped_frame = 3;
    let expiry_frame = dropped_frame + 700_u32.div_ceil(FRAME_MS as u32);
    for frame in dropped_frame..expiry_frame {
        component.advance_frame(frame, &mut world).unwrap();
        assert_eq!(found(&component).0, [ALLY]);
    }
    let codecs = CodecTable::client();
    let encoder = SnapshotEncoder::new(&graphs, &codecs);
    let projected = encoder
        .project(component.snapshot().unwrap(), View::Owner)
        .unwrap();
    let age = u64::from(expiry_frame - 1 - dropped_frame) * FRAME_MS;
    assert_eq!(
        projected.state_payload(1, 0).unwrap()["targets"],
        Value::Array(vec![Value::Array(vec![
            Value::Entity(ALLY),
            Value::Integer(age as i64)
        ])])
    );
    component.advance_frame(expiry_frame, &mut world).unwrap();
    assert!(found(&component).0.is_empty());
}

#[test]
fn the_native_movement_parent_is_not_the_owner_or_controller() {
    const PLATFORM: u32 = 0x8000_078b;
    let mut rider = body(ALLY, 0, [0.0; 3]);
    rider.controller = Some(0xa000_0200);
    rider.movement_parent = Some(PLATFORM);
    let mut world = Bodies(vec![rider, body(ENEMY, 1, [0.0; 3])]);
    for (entity, parent) in [(ALLY, PLATFORM), (ENEMY, 0), (PLATFORM, 0), (0, 0)] {
        let config = json!({"$":"STU_42259244","m_entity":var(100, true)});
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                entry(&[(1, "m_inPlug")]),
                node(
                    1,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({
                        "m_out_Var":var(999, true), "m_value":config
                    }),
                ),
            ],
            json!([]),
            json!([0]),
        )]));
        let component = start_with(
            graphs,
            Variables::from([(100, Value::Entity(entity))]),
            0,
            &mut world,
        );
        assert_eq!(
            component.snapshot().unwrap().variables[&999],
            Value::Entity(parent)
        );
    }
}

/// A supported native search publishes an empty array, not an unset output,
/// even with slot 55's custom-seconds property. Slam's transition reads that
/// array before its instantaneous health attempt can finish.
#[test]
fn a_target_search_with_custom_seconds_publishes_its_empty_outputs() {
    for custom in [
        json!({"$":"STUConfigVarInt","m_value":1}),
        json!({"$":"STUConfigVarInt","m_value":2}),
        json!({"$":"STUConfigVarInt","m_value":5}),
        var(900, false),
    ] {
        let mut world = Bodies(vec![body(SEARCHER, 0, [0.0; 3])]);
        let component = Component::start(
            Arc::new(search_fixture(
                allies_filter(),
                json!({"m_2A0FB8BB":custom}),
            )),
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        let (tracked, output, count, _) = found(&component);
        assert!(tracked.is_empty());
        assert_eq!(output, Value::Array(vec![]));
        assert_eq!(count, Value::Integer(0));
    }
}

/// A search with `m_DD792FF0` 3 searches at its begin, then only every 12
/// frames, at frames 10, 22, 34, …: the client's gate (`0x7FF789BB9460`)
/// takes the frames where `(frame + h) as i32 % 12 == 0`, `h` = FNV-1a of
/// the bytes of `SEARCHER ^ rid` (`0xA000_0101 ^ 1` = `0xA000_0100`: bytes
/// 00 01 00 A0) = `0xACB0_3DAA`, -1397736022 as i32, and -1397736022 + 10
/// = -12 × 116478001. Without `m_32AFE9AA` a found body stays found after
/// it walks off.
#[test]
fn a_target_search_runs_on_its_rate_frames_and_keeps_bodies_without_recheck() {
    let run = |recheck: u64, custom: Json| {
        let graphs = Arc::new(search_fixture(
            allies_filter(),
            json!({"m_DD792FF0":3, "m_32AFE9AA":recheck, "m_2A0FB8BB":custom}),
        ));
        let mut world = Bodies(vec![
            body(SEARCHER, 0, [0.0; 3]),
            body(ALLY, 0, [3.0, 0.0, 0.0]),
            body(FAR_ALLY, 0, [30.0, 0.0, 0.0]),
        ]);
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
        assert_eq!(found(&component).0, [ALLY]);
        // The far ally walks in and the first ally off at frame 1; the
        // search sees it only at frame 10.
        world.0[1].feet = [40.0, 0.0, 0.0];
        world.0[2].feet = [9.5, 0.0, 0.0];
        let mut seen = Vec::new();
        // 313 × 16 ms = 5008 ms: also cross the custom value's five seconds.
        // Slot 55 does not expire the state or replace the enum's cadence.
        for frame in 1..=313 {
            component.advance_frame(frame, &mut world).unwrap();
            seen.push((frame, found(&component).0));
        }
        assert!(component.snapshot().unwrap().instances[&1].states[&0].active);
        seen.dedup_by(|later, earlier| later.1 == earlier.1);
        seen
    };
    for custom in [
        Json::Null,
        json!({"$":"STUConfigVarInt","m_value":5}),
        var(900, false),
    ] {
        assert_eq!(
            run(1, custom.clone()),
            [(1, vec![ALLY]), (10, vec![FAR_ALLY])],
            "tested again"
        );
        assert_eq!(
            run(0, custom),
            [(1, vec![ALLY]), (10, vec![ALLY, FAR_ALLY])],
            "kept"
        );
    }
}

#[test]
fn a_target_search_uses_known_source_team_before_source_is_query_listed() {
    struct KnownSource {
        bodies: Vec<TargetCandidate>,
        team: Option<i64>,
    }

    impl World for KnownSource {
        fn target_candidates(&self, _site: Site) -> Option<&[TargetCandidate]> {
            Some(&self.bodies)
        }

        fn entity_team(&self, _site: Site, entity: u32) -> Option<i64> {
            (entity == SEARCHER).then_some(self.team).flatten()
        }

        fn entity_position(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
            (entity == SEARCHER).then_some([0.0; 3])
        }
    }

    let graphs = Arc::new(search_fixture(allies_filter(), json!({})));
    for (team, expected) in [
        (Some(0), vec![ALLY]),
        (Some(1), vec![ENEMY]),
        (Some(-1), vec![]),
        (Some(4), vec![]),
        (None, vec![]),
    ] {
        let mut world = KnownSource {
            bodies: vec![
                body(ALLY, 0, [3.0, 0.0, 0.0]),
                body(ENEMY, 1, [3.0, 0.0, 0.0]),
            ],
            team,
        };
        let component = Component::start(
            Arc::clone(&graphs),
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert_eq!(found(&component).0, expected, "source team {team:?}");
    }
}

#[test]
fn a_target_search_started_before_the_body_list_keeps_its_authored_cadence() {
    let graphs = Arc::new(search_fixture(allies_filter(), json!({"m_DD792FF0":3})));
    let mut component = Component::start(
        graphs,
        SEARCHER,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(component.snapshot().unwrap().initialization_complete());
    assert_eq!(found(&component).0, Vec::<u32>::new());
    let mut world = Bodies(vec![
        body(SEARCHER, 0, [0.0; 3]),
        body(ALLY, 0, [3.0, 0.0, 0.0]),
    ]);
    // Rate3's existing FNV phase is10, then22 (see the rate test above).
    // Receiving the body list must not force a search outside that cadence.
    for frame in 1..10 {
        component.advance_frame(frame, &mut world).unwrap();
        assert_eq!(found(&component).0, Vec::<u32>::new(), "frame {frame}");
    }
    component.advance_frame(10, &mut world).unwrap();
    let (targets, output, count, _) = found(&component);
    assert_eq!(targets, [ALLY]);
    assert_eq!(output, Value::Array(vec![Value::Entity(ALLY)]));
    assert_eq!(count, Value::Integer(1));
    world.0[1].feet = [40.0, 0.0, 0.0];
    for frame in 11..22 {
        component.advance_frame(frame, &mut world).unwrap();
        assert_eq!(found(&component).0, [ALLY], "frame {frame}");
    }
    component.advance_frame(22, &mut world).unwrap();
    let (targets, output, count, _) = found(&component);
    assert_eq!(targets, Vec::<u32>::new());
    assert_eq!(output, Value::Array(Vec::new()));
    assert_eq!(count, Value::Integer(0));
}

/// The two searches of a hammer swing (`0048` st1 and st8) write the same
/// list: neither drops the other's bodies, and none comes in twice. The
/// first one sweeps from x = -2 to 2 in 64 ms, so the bodies on its way
/// come in as it passes them.
#[test]
fn moving_searches_fill_one_shared_list() {
    let point = |x: f64| json!({"$":"STUConfigVarVec3","m_value":{"X":x,"Y":1.0,"Z":3.0}});
    let search = |start, end| {
        json!({
            "m_8DCA77B6":{"$":"STU_B5A0CAF0"},
            "m_05BE62DD":point(start),
            "m_B3A77CD0":point(end),
            "m_2F88C5F2":{"$":"STUConfigVarFloat","m_value":0.064},
            "m_radius":{"$":"STUConfigVarFloat","m_value":0.25},
            "m_filter":allies_filter(),
            "m_8A2905A0":var(375, false),
            "m_32AFE9AA":0,
            "m_DD792FF0":0,
        })
    };
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug"), (2, "m_beginPlug")]),
            node(1, CLASS, Some(0), search(-2.0, 2.0)),
            node(2, CLASS, Some(1), search(4.0, 4.0)),
        ],
        json!([1, 2]),
        json!([0]),
    )]));
    const CLASS: &str = "STUStatescriptStateTrackTargets";
    let mut world = Bodies(vec![
        body(SEARCHER, 0, [0.0; 3]),
        body(ALLY, 0, [-2.0, 0.0, 3.0]),
        body(FAR_ALLY, 0, [4.0, 0.0, 3.0]),
        body(DEAD_ALLY, 0, [0.0, 0.0, 3.0]),
        body(ENEMY, 0, [2.0, 0.0, 3.0]),
    ]);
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
    let list = |component: &Component| {
        component.resolved_variable(
            1,
            Variable {
                scope: Scope::Instance,
                id: 375,
            },
        )
    };
    let entities = |ids: &[u32]| {
        Some(Value::Array(
            ids.iter().copied().map(Value::Entity).collect(),
        ))
    };
    assert_eq!(list(&component), entities(&[ALLY, FAR_ALLY]));
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(list(&component), entities(&[ALLY, FAR_ALLY, DEAD_ALLY]));
    for frame in [5, 10] {
        component.advance_frame(frame, &mut world).unwrap();
        assert_eq!(
            list(&component),
            entities(&[ALLY, FAR_ALLY, DEAD_ALLY, ENEMY])
        );
    }
}

/// The filter as the client's `Filter_TestTeamMasks`: required relation
/// (`m_66747E7D` 1 friendly, 2 hostile), excluded relation (`m_89831602` 1
/// friendly with the searcher, 2 hostile, 4 the searcher) and the all-of
/// mask (`m_1E14CCA8`, a team's bit `0x800000 << team`) on the body's
/// filter word. Without teams (a free-for-all) only the searcher is his own
/// ally. Then the tag lists (`0x7FF789C1EC70`): any of `m_9C7BD8B8`, all
/// of `m_B486603E`, none of `m_8B2A4DF3`; a body whose tags the world
/// can't tell leaves the search finding nothing.
#[test]
fn a_target_search_filters_by_team_and_the_searcher_as_authored() {
    let run = |relation: u64, flags: u64, all: u64, teams: bool| {
        let mut filter = allies_filter();
        filter["m_66747E7D"] = json!(relation);
        filter["m_89831602"] = json!(flags);
        filter["m_1E14CCA8"] = json!(all);
        let mut world = Bodies(
            [
                body(SEARCHER, 0, [0.0; 3]),
                body(ALLY, 0, [3.0, 0.0, 0.0]),
                body(ENEMY, 1, [2.0, 0.0, 0.0]),
            ]
            .into_iter()
            .map(|mut candidate| {
                if !teams {
                    candidate.team = None;
                    candidate.filter = (candidate.filter & !0x0f80_0000) | 0x0800_0000;
                }
                candidate
            })
            .collect(),
        );
        let component = Component::start(
            Arc::new(search_fixture(filter, json!({}))),
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        found(&component).0
    };
    assert_eq!(run(2, 0, 0, true), [ENEMY]);
    assert_eq!(run(1, 0, 0, true), [SEARCHER, ALLY]);
    assert_eq!(run(0, 0, 0, true), [SEARCHER, ALLY, ENEMY]);
    assert_eq!(run(0, 4, 0, true), [ALLY, ENEMY]);
    // Quick melee: enemies only.
    assert_eq!(run(0, 1, 0, true), [ENEMY]);
    assert_eq!(run(0, 5, 0, true), [ENEMY]);
    // Brigitte: allies with herself; Moira: allies without herself.
    assert_eq!(run(0, 2, 0, true), [SEARCHER, ALLY]);
    assert_eq!(run(0, 6, 0, true), [ALLY]);
    // Team 1's bit: its bodies whatever the relation.
    assert_eq!(run(0, 0, 0x80_0000 << 1, true), [ENEMY]);
    assert_eq!(run(1, 0, 0, false), [SEARCHER]);
    assert_eq!(run(2, 0, 0, false), [ALLY, ENEMY]);
    assert_eq!(run(0, 1, 0, false), [ALLY, ENEMY]);
    assert_eq!(run(0, 2, 0, false), [SEARCHER]);

    const ALLY_TAG: u64 = 0x0d60_0000_0000_003a;
    const ENEMY_TAG: u64 = 0x0d60_0000_0000_02f2;
    let tagged = |list: &str, tag: u64, known: bool| {
        let mut filter = allies_filter();
        filter["m_66747E7D"] = json!(0);
        filter["m_89831602"] = json!(0);
        filter[list] = json!({"$":"STU_357DABBB",
            "m_7D7C86A1":format!("0x{tag:016X}"),"m_resourceKey":null});
        let tags = |tags: &[u64]| Some(Arc::new(tags.iter().copied().collect()));
        let mut world = Bodies(vec![
            body(SEARCHER, 0, [0.0; 3]),
            body(ALLY, 0, [3.0, 0.0, 0.0]),
            body(ENEMY, 1, [2.0, 0.0, 0.0]),
        ]);
        world.0[0].tags = known.then(|| Arc::new(Default::default()));
        world.0[1].tags = tags(&[ALLY_TAG]);
        world.0[2].tags = tags(&[ENEMY_TAG]);
        let component = Component::start(
            Arc::new(search_fixture(filter, json!({}))),
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        let gaps: Vec<_> = component
            .snapshot()
            .unwrap()
            .assumptions
            .iter()
            .filter(|item| item.class.starts_with("STUStatescriptStateTrackTargets"))
            .map(|item| item.class.clone())
            .collect();
        (found(&component).0, gaps)
    };
    assert_eq!(tagged("m_9C7BD8B8", ALLY_TAG, true), (vec![ALLY], vec![]));
    assert_eq!(tagged("m_B486603E", ENEMY_TAG, true), (vec![ENEMY], vec![]));
    assert_eq!(
        tagged("m_8B2A4DF3", ALLY_TAG, true),
        (vec![SEARCHER, ENEMY], vec![])
    );
    assert_eq!(
        tagged("m_9C7BD8B8", ALLY_TAG, false),
        (
            vec![],
            vec!["STUStatescriptStateTrackTargets m_filter.m_9C7BD8B8".to_owned()]
        )
    );
}

/// Rocket Punch's searches (`0D06` st6, st72) set `m_E474FFD6`: a cylinder
/// along the diameter instead of a cone (`0x7FF789B9E660`). With a 60°
/// angle and a 3 m radius a body is found when its axis is ahead of the
/// centre and within sin 30° × 3 = 1.5 m of the line: the enemy 1.2 m to
/// the side 1 m ahead (outside the 30° cone) is found, the one 2 m to the
/// side and the one behind are not. The vertical scale `m_3119AD61` (1.21
/// on the punch) changes nothing for bodies level with the centre.
#[test]
fn a_cylinder_search_finds_the_bodies_near_its_line_ahead() {
    const THIRD_ENEMY: u32 = 0xa000_0303;
    let enemies = json!({"$":"STUConfigVarFilter","m_84065FD1":1,"m_1E14CCA8":0,
        "m_4EA686DB":16,"m_27CF71D5":0,"m_66747E7D":0,"m_89831602":1,"m_condition":null});
    let found_with = |cylinder: u64| {
        let graphs = Arc::new(search_fixture(
            enemies.clone(),
            json!({
                "m_radius":{"$":"STUConfigVarInt","m_value":3},
                "m_A30B383E":{"$":"STUConfigVarInt","m_value":60},
                "m_3119AD61":{"$":"STUConfigVarFloat","m_value":1.21},
                "m_E474FFD6":{"$":"STUConfigVarBool","m_value":cylinder},
                "m_08285CD6":0,
            }),
        ));
        let mut world = Bodies(vec![
            body(SEARCHER, 0, [0.0; 3]),
            body(ENEMY, 1, [1.2, 0.0, 1.0]),
            body(SECOND_ENEMY, 1, [2.0, 0.0, 1.5]),
            body(THIRD_ENEMY, 1, [0.5, 0.0, -1.0]),
        ]);
        let component = Component::start(
            graphs,
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        found(&component).0
    };
    assert_eq!(found_with(1), [ENEMY]);
    assert_eq!(found_with(0), Vec::<u32>::new());
}

/// A form with a part the server doesn't model (here the scoring
/// `m_84E5DE4E`) finds nothing and says which part, without stopping the
/// body; so does a world that lists no bodies. The outputs keep their
/// values.
#[test]
fn a_target_search_the_server_cant_run_finds_nothing_and_names_the_gap() {
    let run = |filter: Json, extra: Json, lists: bool| {
        let graphs = Arc::new(search_fixture(filter, extra));
        let start = |world: &mut Bodies| {
            Component::start(
                Arc::clone(&graphs),
                SEARCHER,
                Variables::new(),
                vec![Root::new(1, 42)],
                0,
                world,
                MAX_INIT_WORK,
            )
        };
        let component = if lists {
            start(&mut Bodies(vec![body(ALLY, 0, [1.0, 0.0, 0.0])]))
        } else {
            Component::start(
                Arc::clone(&graphs),
                SEARCHER,
                Variables::new(),
                vec![Root::new(1, 42)],
                0,
                &mut EmptyWorld,
                MAX_INIT_WORK,
            )
        }
        .unwrap();
        let snapshot = component.snapshot().unwrap();
        assert!(snapshot.initialization_complete());
        assert_eq!(found(&component).0, Vec::<u32>::new());
        assert_eq!(found(&component).2, Value::Null);
        snapshot
            .assumptions
            .iter()
            .filter(|item| item.class.starts_with("STUStatescriptStateTrackTargets"))
            .map(|item| (item.class.clone(), item.answer))
            .collect::<Vec<_>>()
    };
    let owner = json!({"$":"STU_21A13145","m_entity":{"$":"STU_B5A0CAF0"}});
    assert_eq!(
        run(allies_filter(), json!({"m_84E5DE4E":owner}), true),
        [(
            "STUStatescriptStateTrackTargets m_84E5DE4E".to_owned(),
            "finds no targets"
        )]
    );
    assert_eq!(
        run(allies_filter(), json!({}), false),
        [(
            "STUStatescriptStateTrackTargets bodies".to_owned(),
            "finds no targets (the world lists none)"
        )]
    );
}

/// Bodies to search, where the searcher's player saw them (none: the
/// world can't tell), and the health changes a world applies.
#[derive(Default)]
struct Healer {
    bodies: Vec<TargetCandidate>,
    seen: Option<Vec<SeenBody>>,
    changes: Vec<HealthChange>,
    facing: Option<[i32; 2]>,
}

impl World for Healer {
    fn target_candidates(&self, _site: Site) -> Option<&[TargetCandidate]> {
        Some(&self.bodies)
    }

    fn seen_bodies(&self, _site: Site) -> Option<SeenBodies<'_>> {
        self.seen.as_deref().map(SeenBodies::Rewound)
    }

    fn entity_facing(&self, _site: Site, _entity: u32) -> Option<[i32; 2]> {
        self.facing
    }

    fn modify_health(&mut self, change: HealthChange) -> bool {
        self.changes.push(change);
        true
    }

    /// The searcher's eye (`STU_21A13145`), 1.6 m over its feet.
    fn native(&mut self, _site: Site, config: &Json) -> Option<Value> {
        (config["$"] == "STU_21A13145").then(|| {
            let [x, y, z] = self.bodies[0].feet;
            Value::Vector([x, y + 1.6, z])
        })
    }
}

/// Quick melee's form (`0043` st5 starting st4): a 1 m search 1.5 m ahead
/// of the owner's eye (1.6 m over his feet), turned by his pitch about the
/// eye too (`m_0297060F`), his enemies (`m_89831602` 1) of kind 64 but the
/// dead, the found to #375 and kept (no `m_32AFE9AA`); a ModifyHealth of
/// 30 to #375 with a tag and a loadout, a blow (`m_7B2B3F5C` 0) of damage
/// (`m_93CDFD2F` 1). The search rewinds (`m_1C2A9945`); its line of sight
/// (`m_95FFC3C5`) isn't modelled.
fn melee_fixture(rate: bool) -> GraphStore {
    let search = json!({
        "m_8DCA77B6":{"$":"STU_B5A0CAF0"},
        "m_05BE62DD":{"$":"STUConfigVarVec3","m_value":{"X":0.0,"Y":1.6,"Z":1.5}},
        "m_radius":{"$":"STUConfigVarInt","m_value":1},
        "m_D59188D5":{"$":"STU_21A13145","m_entity":{"$":"STU_B5A0CAF0"}},
        "m_filter":{"$":"STUConfigVarFilter","m_84065FD1":64,"m_4EA686DB":20,
            "m_66747E7D":0,"m_89831602":1},
        "m_8A2905A0":var(375, false),
        "m_subgraphPlug":plug(&[(2, "m_beginPlug")], &[1]),
        "m_DD792FF0":0, "m_08285CD6":1, "m_0297060F":1, "m_95FFC3C5":1,
        "m_32AFE9AA":0, "m_E4A295CE":1, "m_1C2A9945":1,
    });
    let modify = json!({
        "m_FA3ECC43":var(375, false),
        "m_7B2B3F5C":i32::from(rate),
        // Actual `0043` st4 keeps polling its sweep; default 1 is a
        // completing one-shot, not the authored quick-melee lifetime.
        "m_8B707686":0,
        "m_95F1FB0B":if rate { json!({"$":"STUConfigVarFloat","m_value":0.5}) } else { Json::Null },
        "m_modifyHealth":{
            "$":"STUStatescriptModifyHealth",
            "m_amount":{"$":"STUConfigVarInt","m_value":30},
            "m_148F3152":[{"$":"STUStatescriptModifyHealthTag",
                "m_EE3055BD":{"$":"STUConfigVarIdentifier","m_identifier":"0x0D80000000000302"}}],
            "m_instigator":{"$":"STU_B5A0CAF0"},
            "m_loadout":{"$":"STUConfigVarLoadout","m_loadout":"0x0B900000000002F5"},
            "m_93CDFD2F":1,
        },
    });
    store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(1, "STUStatescriptStateTrackTargets", Some(0), search),
            node(2, "STUStatescriptStateModifyHealth", Some(1), modify),
        ],
        json!([1, 2]),
        json!([0]),
    )])
}

/// A blow strikes each body the search finds once per activation: the one
/// ahead at once, one that walks in at the tick it is found, none again
/// while it stays, as damage from the owner with the authored tag and
/// loadout. The sphere goes 1.5 m along where the owner looks.
#[test]
fn a_modify_health_blow_strikes_each_found_body_once() {
    let graphs = Arc::new(melee_fixture(false));
    let mut world = Healer {
        // Facing +x (yaw a quarter turn), level.
        facing: Some([16384, 0]),
        bodies: vec![
            body(SEARCHER, 0, [0.0; 3]),
            // 1.5 m ahead: within the sphere.
            body(ENEMY, 1, [1.5, 0.0, 0.0]),
            // 1.5 m behind: out of it.
            body(SECOND_ENEMY, 1, [-1.5, 0.0, 0.0]),
        ],
        changes: Vec::new(),
        seen: None,
    };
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
    let struck = |world: &mut Healer| {
        std::mem::take(&mut world.changes)
            .into_iter()
            .map(|change| (change.target, change.amount, change.heal, change.frame))
            .collect::<Vec<_>>()
    };
    assert_eq!(struck(&mut world), [(ENEMY, 30.0, false, 0)]);
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(struck(&mut world), []);
    // The second enemy comes round in front: struck once, at frame 2.
    world.bodies[2].feet = [1.2, 0.0, 0.4];
    component.advance_frame(2, &mut world).unwrap();
    let changes = std::mem::take(&mut world.changes);
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert_eq!(
        (
            change.target,
            change.instigator,
            change.frame,
            change.loadout
        ),
        (SECOND_ENEMY, SEARCHER, 2, Some(0x0b90_0000_0000_02f5))
    );
    assert_eq!(
        change.tags.iter().collect::<Vec<_>>(),
        [0x0d80_0000_0000_0302]
    );
    component.advance_frame(3, &mut world).unwrap();
    assert_eq!(struck(&mut world), []);
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.initialization_complete());
    let assumed: Vec<_> = snapshot
        .assumptions
        .iter()
        .map(|item| (item.class.as_str(), item.answer))
        .collect();
    assert!(assumed.contains(&(
        "STUStatescriptStateTrackTargets m_95FFC3C5",
        "no line-of-sight test"
    )));
    // The world can't tell where the searcher's player saw the bodies.
    assert!(assumed.contains(&(
        "STUStatescriptStateTrackTargets m_1C2A9945",
        "bodies where the match places them now, not rewound"
    )));
}

/// `010A` st3's native one-shot completion cannot depend on a recipient
/// or a linked finished plug: even an empty landing must run its onBegin
/// presentation, retire, and admit another landing. The default flag is 1.
#[test]
fn an_instant_health_attempt_retires_and_repeats_even_without_targets() {
    for (completion, dynamic_duration) in [
        (Json::Null, false),
        (json!(1), false),
        (Json::Null, true),
        (json!(1), true),
    ] {
        let increment = json!({
            "$":"STU_919FD47C",
            "m_expression":{
                "m_opcodes":[8,0,6,0,23,0],
                "m_dynamicVars":[var(100,true)],
                "m_D99EF254":[1.0]
            }
        });
        let mut health = json!({
            "m_FA3ECC43":var(375,false),
            "m_7B2B3F5C":0,
            "m_modifyHealth":{
                "$":"STUStatescriptModifyHealth",
                "m_amount":{"$":"STUConfigVarInt","m_value":30},
                "m_93CDFD2F":1
            },
            "m_onBeginPlug":plug(&[(2,"m_inPlug")], &[]),
            "m_onEndPlug":plug(&[(3,"m_inPlug")], &[])
        });
        if !completion.is_null() {
            health["m_8B707686"] = completion;
        }
        if dynamic_duration {
            health["m_95F1FB0B"] = var(200, false);
        }
        let fixture = graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntryGameMessage",
                    None,
                    json!({
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000001"},
                        "m_outPlug":plug(&[(1,"m_beginPlug")], &[])
                    }),
                ),
                node(1, "STUStatescriptStateModifyHealth", Some(0), health),
                set_entity(2, 100, increment),
                set_entity(3, 101, var(100, true)),
            ],
            json!([1]),
            json!([0]),
        );
        let mut world = Healer {
            bodies: Vec::new(),
            seen: None,
            changes: Vec::new(),
            facing: None,
        };
        let mut component = start_with(
            Arc::new(store(vec![fixture])),
            Variables::from([(100, Value::Integer(0))]),
            0,
            &mut world,
        );
        for (attempt, target) in [
            (1, Value::Null),
            (2, Value::Entity(ENEMY)),
            (3, Value::Entity(ENEMY)),
        ] {
            component
                .set_instance_variable(1, 375, target, &mut world)
                .unwrap();
            if dynamic_duration {
                component
                    .set_instance_variable(
                        1,
                        200,
                        match attempt {
                            1 => Value::Null,
                            2 => Value::Float(0.0),
                            _ => Value::Float(-1.0),
                        },
                        &mut world,
                    )
                    .unwrap();
            }
            message(&mut component, 1, &mut world);
            let snapshot = component.snapshot().unwrap();
            assert!(active(snapshot, 1).is_empty());
            assert_eq!(snapshot.variables[&100], Value::Float(f64::from(attempt)));
            // End sees the onBegin output, proving retirement was queued,
            // not performed synchronously before the presentation plugs.
            assert_eq!(snapshot.variables[&101], snapshot.variables[&100]);
        }
        assert_eq!(
            world
                .changes
                .iter()
                .map(|hit| (hit.target, hit.amount))
                .collect::<Vec<_>>(),
            [(ENEMY, 30.0), (ENEMY, 30.0)]
        );
        if dynamic_duration {
            component
                .set_instance_variable(1, 200, Value::Float(0.5), &mut world)
                .unwrap();
            message(&mut component, 1, &mut world);
            let snapshot = component.snapshot().unwrap();
            assert_eq!(active(snapshot, 1), [0]);
            assert_eq!(snapshot.variables[&100], Value::Float(4.0));
            assert_eq!(snapshot.variables[&101], Value::Float(3.0));
        }
    }
}

/// A search that rewinds (`m_1C2A9945`, quick melee) finds the bodies
/// where the searcher's player saw them: an enemy behind him now that he
/// saw ahead is struck, one ahead now that he saw behind is not, nor one
/// ahead that didn't exist at his view; the searcher's own body, which
/// his view doesn't list, stays where it is. Nothing is assumed of it.
#[test]
fn a_rewinding_search_strikes_the_bodies_where_the_searcher_saw_them() {
    const LATE_ENEMY: u32 = ENEMY + 2;
    let graphs = Arc::new(melee_fixture(false));
    let seen = |entity, feet| SeenBody {
        entity,
        feet,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
    };
    let mut world = Healer {
        // Facing +x, level: the sphere is 1.5 m ahead.
        facing: Some([16384, 0]),
        bodies: vec![
            body(SEARCHER, 0, [0.0; 3]),
            body(ENEMY, 1, [-1.5, 0.0, 0.0]),
            body(SECOND_ENEMY, 1, [1.5, 0.0, 0.0]),
            body(LATE_ENEMY, 1, [1.5, 0.0, 0.2]),
        ],
        seen: Some(vec![
            seen(ENEMY, [1.5, 0.0, 0.0]),
            seen(SECOND_ENEMY, [-1.5, 0.0, 0.0]),
        ]),
        changes: Vec::new(),
    };
    let component = Component::start(
        graphs,
        SEARCHER,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    let struck: Vec<_> = world
        .changes
        .iter()
        .map(|change| (change.target, change.instigator))
        .collect();
    assert_eq!(struck, [(ENEMY, SEARCHER)]);
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot
            .assumptions
            .iter()
            .all(|item| item.class != "STUStatescriptStateTrackTargets m_1C2A9945")
    );
}

/// Quick melee strikes neither the swinger nor his allies: looking down,
/// its sphere (1.5 m along the aim from his eye) reaches his own capsule
/// and an ally's beside him, yet a swing at nothing changes no health,
/// and a swing at an enemy who walks in strikes the enemy alone.
#[test]
fn quick_melee_strikes_neither_the_swinger_nor_his_allies() {
    let graphs = Arc::new(melee_fixture(false));
    let mut world = Healer {
        // Facing +x, an eighth of a turn down: the sphere's centre is
        // 1.06 m ahead of his feet and 0.54 m up, 0.66 m from his capsule.
        facing: Some([16384, 8192]),
        bodies: vec![
            body(SEARCHER, 0, [0.0; 3]),
            body(ALLY, 0, [1.2, 0.0, 0.6]),
            body(ENEMY, 1, [-3.0, 0.0, 0.0]),
        ],
        changes: Vec::new(),
        seen: None,
    };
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
    assert!(snapshot.initialization_complete());
    assert_eq!(
        snapshot.instances[&1].variables.get(&375),
        Some(&Value::Array(Vec::new()))
    );

    world.bodies[2].feet = [1.5, 0.0, 0.0];
    component.advance_frame(2, &mut world).unwrap();
    let struck: Vec<_> = world
        .changes
        .iter()
        .map(|change| (change.target, change.instigator, change.heal))
        .collect();
    assert_eq!(struck, [(ENEMY, SEARCHER, false)]);
}

/// A rate (`m_7B2B3F5C` 1) gives every body in its targets its amount each
/// `m_95F1FB0B` seconds, at each tick the share of the time since the last
/// (or its begin): 30 every 0.5 s is 0.96 a 16 ms frame.
#[test]
fn a_modify_health_rate_applies_a_share_each_tick() {
    let graphs = Arc::new(melee_fixture(true));
    let mut world = Healer {
        facing: Some([16384, 0]),
        bodies: vec![body(SEARCHER, 0, [0.0; 3]), body(ENEMY, 1, [1.5, 0.0, 0.0])],
        changes: Vec::new(),
        seen: None,
    };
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
    assert!(world.changes.is_empty());
    for frame in 1..=2 {
        component.advance_frame(frame, &mut world).unwrap();
    }
    let shares: Vec<_> = world
        .changes
        .iter()
        .map(|change| (change.target, change.amount))
        .collect();
    // The state began at 0 ms; frame 1's tick comes at its last
    // millisecond (2 × 16 − 1 = 31 ms), frame 2's a frame later.
    let share = |ms: f64| 30.0 * (ms / 1000.0 / 0.5);
    assert_eq!(
        shares,
        [
            (ENEMY, share((2 * FRAME_MS - 1) as f64)),
            (ENEMY, share(FRAME_MS as f64))
        ]
    );
}

#[test]
fn projectile_entity_outputs_wake_the_waiting_graph_on_the_volleys_frame() {
    const BODY: u32 = 0x8000_0100;
    const ACTOR: u32 = 0x8001_0000;
    const RETIRED: u32 = 0x8001_0001;
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug"),(2,"m_beginPlug"),(3,"m_beginPlug")],&[])}),
            ),
            node(
                1,
                "STUStatescriptStateWeaponVolley",
                Some(0),
                json!({"m_A17BE89B":1,"m_numShotsPerSecond":1,"m_505472EF":var(600,false)}),
            ),
            node(
                2,
                "STUStatescriptStateWeaponVolley",
                Some(1),
                json!({"m_A17BE89B":1,"m_numShotsPerSecond":1,"m_505472EF":var(601,true)}),
            ),
            node(
                3,
                "STUStatescriptStateBooleanSwitch",
                Some(2),
                json!({"m_condition":{"$":"STU_E72F6348","m_entity":var(600,false)},
                       "m_trueSubgraphPlug":plug(&[(4,"m_beginPlug")],&[3])}),
            ),
            node(
                4,
                "STUStatescriptStateStack",
                Some(3),
                json!({"m_out_Var":var(602,true),"m_value":7}),
            ),
        ],
        json!([1, 2, 3, 4]),
        json!([0]),
    )]));
    let mut world = PlayerWorld::new(Arc::clone(&graphs), 0xa000_0100, BODY, 0x41, 0, 0);
    let absent: Arc<[(u32, Variables)]> = Arc::from([]);
    world.install_foreign_snapshot(&absent);
    let mut component = Component::start(
        graphs,
        BODY,
        Variables::from([(601, Value::Null), (602, Value::Integer(5))]),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(0, &mut world).unwrap();
    let shots = component.take_shots().unwrap();
    assert_eq!(
        shots
            .iter()
            .map(|shot| (shot.raw_state, shot.frame, shot.creator))
            .collect::<Vec<_>>(),
        [(0, 0, BODY), (1, 0, BODY)],
    );
    // Both volleys author an output; state 2 (the switch) is no volley.
    assert!(
        shots
            .iter()
            .all(|shot| component.has_projectile_entity_output(shot))
    );
    assert!(!component.has_projectile_entity_output(&ShotEvent {
        raw_state: 2,
        ..shots[0]
    }));
    assert_eq!(
        component.snapshot().unwrap().entity_variables()[&602],
        Value::Integer(5)
    );

    // The volley boundary admits the real actors first. There is no later
    // foreign-snapshot callback between publishing the output and this graph.
    let published: Arc<[(u32, Variables)]> = Arc::from([(ACTOR, Variables::new())]);
    world.install_foreign_snapshot(&published);
    let now_ms = component.now_ms();
    assert!(
        component
            .publish_projectile_entity_output(shots[0], ACTOR, &mut world)
            .unwrap()
    );
    let snapshot = component.snapshot().unwrap();
    assert_eq!(component.machine.frame, shots[0].frame);
    assert_eq!(component.now_ms(), now_ms);
    assert_eq!(snapshot.instances[&1].variables[&600], Value::Entity(ACTOR));
    assert_eq!(snapshot.entity_variables()[&602], Value::Integer(7));
    assert!(
        component
            .publish_projectile_entity_output(shots[1], ACTOR, &mut world)
            .unwrap()
    );
    assert_eq!(
        component.snapshot().unwrap().entity_variables()[&601],
        Value::Entity(ACTOR)
    );

    // A real birth can retire in this very frame. Publish that ID, not a
    // synthetic live row; its native existence predicate must remain false.
    let previous = world.install_foreign_snapshot(&absent);
    component
        .foreign_snapshot_changed(previous.as_deref().unwrap_or(&[]), &absent, &mut world)
        .unwrap();
    assert!(
        component
            .publish_projectile_entity_output(shots[0], RETIRED, &mut world)
            .unwrap()
    );
    assert_eq!(
        component.snapshot().unwrap().instances[&1].variables[&600],
        Value::Entity(RETIRED)
    );
    assert_eq!(
        world.entity_exists(
            Site {
                entity: BODY,
                instance: 1,
                graph: 42,
                node: None
            },
            RETIRED,
        ),
        Some(false),
    );
    assert_eq!(
        component.snapshot().unwrap().entity_variables()[&602],
        Value::Integer(5)
    );

    // The graph owns clearing/reset. No future snapshot may rebind an output.
    component
        .set_instance_variable(1, 600, Value::Null, &mut world)
        .unwrap();
    component
        .foreign_snapshot_changed(&absent, &absent, &mut world)
        .unwrap();
    assert_eq!(
        component.snapshot().unwrap().instances[&1].variables[&600],
        Value::Null
    );

    // The boundary may not silently defer feedback into the next command.
    component.advance_frame(1, &mut world).unwrap();
    let now_ms = component.now_ms();
    assert_eq!(
        component.publish_projectile_entity_output(shots[0], ACTOR, &mut world),
        Err(InitFault::FrameOrder {
            frame: shots[0].frame,
            now_ms
        }),
    );
    assert_eq!(
        component.snapshot().unwrap().instances[&1].variables[&600],
        Value::Null
    );
}

/// Cross-entity song/amp-style reads must follow the source, not stay at
/// the null seen at initialization. Links override stored bases in exports.
#[test]
fn a_foreign_snapshot_rechecks_linked_values_and_removals() {
    const SOURCE: u32 = 0xa000_0201;
    let condition = json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[8,0,7,1,15,0],
        "m_dynamicVars":[var(500,true),var(2381,false)]
    }});
    let graphs = Arc::new(store(vec![graph(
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
                "STUStatescriptStateBooleanSwitch",
                Some(0),
                json!({"m_condition":condition,"m_trueSubgraphPlug":plug(&[(2,"m_beginPlug")],&[1])}),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({"m_out_Var":var(600,true),"m_value":7}),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    )]));
    let mut world = PlayerWorld::new(Arc::clone(&graphs), 0xa000_0100, SEARCHER, 0x41, 0, 0);
    let mut component = Component::start(
        graphs,
        SEARCHER,
        Variables::from([(500, Value::Entity(SOURCE)), (600, Value::Integer(5))]),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_eq!(
        component.snapshot().unwrap().entity_variables()[&600],
        Value::Integer(5)
    );
    for (variables, expected) in [
        (
            vec![(SOURCE, Variables::from([(2381, Value::Bool(true))]))],
            7,
        ),
        (
            vec![(SOURCE, Variables::from([(2381, Value::Bool(false))]))],
            5,
        ),
        (
            vec![(SOURCE, Variables::from([(2381, Value::Bool(true))]))],
            7,
        ),
        (vec![], 5),
    ] {
        let previous = world.map_variables.replace(Arc::from(variables));
        let current = Arc::clone(world.map_variables.as_ref().unwrap());
        component
            .foreign_snapshot_changed(previous.as_deref().unwrap_or(&[]), &current, &mut world)
            .unwrap();
        let snapshot = component.snapshot().unwrap();
        assert_eq!(snapshot.entity_variables()[&600], Value::Integer(expected));
        let revision = snapshot.revision();
        component
            .foreign_snapshot_changed(&current, &current, &mut world)
            .unwrap();
        assert_eq!(component.snapshot().unwrap().revision(), revision);
    }
}

#[test]
fn foreign_entity_birth_and_retirement_recheck_native_existence_without_scalar_writes() {
    const SOURCE: u32 = 0x8001_0000;
    let graphs = Arc::new(store(vec![graph(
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
                "STUStatescriptStateBooleanSwitch",
                Some(0),
                json!({"m_condition":{"$":"STU_E72F6348","m_entity":var(500,true)},
                       "m_trueSubgraphPlug":plug(&[(2,"m_beginPlug")],&[1])}),
            ),
            node(
                2,
                "STUStatescriptStateStack",
                Some(1),
                json!({"m_out_Var":var(600,true),"m_value":7}),
            ),
        ],
        json!([1, 2]),
        json!([0]),
    )]));
    let mut world = PlayerWorld::new(Arc::clone(&graphs), 0xa000_0100, SEARCHER, 0x41, 0, 0);
    let mut component = Component::start(
        graphs,
        SEARCHER,
        Variables::from([(500, Value::Entity(SOURCE)), (600, Value::Integer(5))]),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_eq!(
        component.snapshot().unwrap().entity_variables()[&600],
        Value::Integer(5)
    );
    for (variables, expected) in [
        (vec![(SOURCE, Variables::new())], 7),
        (vec![], 5),
        (vec![(SOURCE, Variables::new())], 7),
        (vec![], 5),
    ] {
        let current: Arc<[(u32, Variables)]> = variables.into();
        let previous = world.install_foreign_snapshot(&current);
        component
            .foreign_snapshot_changed(previous.as_deref().unwrap_or(&[]), &current, &mut world)
            .unwrap();
        assert_eq!(
            component.snapshot().unwrap().entity_variables()[&600],
            Value::Integer(expected)
        );
        let revision = component.snapshot().unwrap().revision();
        component
            .foreign_snapshot_changed(&current, &current, &mut world)
            .unwrap();
        assert_eq!(component.snapshot().unwrap().revision(), revision);
    }
}

/// A body's world that keeps its statuses, modifiers and criteria, and
/// knows where the entities it lists stand (its own body faces yaw 0,
/// along +z).
#[derive(Default)]
struct Aurad {
    changes: Vec<HealthChange>,
    effects: BodyEffects,
    positions: Vec<(u32, [f64; 3])>,
    criteria: Vec<RaisedCriteria>,
}

impl World for Aurad {
    fn modify_health(&mut self, change: HealthChange) -> bool {
        self.changes.push(change);
        true
    }

    fn set_status(&mut self, site: Site, status: Option<i64>) -> bool {
        self.effects.set_status(site, status)
    }

    fn set_unkillable(&mut self, site: Site, floor: Option<UnkillableFloor>) -> bool {
        self.effects.set_unkillable(site, floor)
    }

    fn set_invincible(&mut self, site: Site, target: Option<u32>) -> bool {
        self.effects.set_invincible(site, target)
    }

    fn combat_mod(&mut self, site: Site, modifier: Option<CombatMod>) -> bool {
        self.effects.combat_mod(site, modifier)
    }

    fn position(&mut self, entity: u32) -> [f64; 3] {
        self.positions
            .iter()
            .find(|(listed, _)| *listed == entity)
            .map_or([0.0; 3], |(_, position)| *position)
    }

    fn entity_facing(&self, site: Site, entity: u32) -> Option<[i32; 2]> {
        (entity == site.entity).then_some([0, 0])
    }

    fn criteria(&mut self, _site: Site, raised: RaisedCriteria) {
        self.criteria.push(raised);
    }
}

/// An aura (`053:0001`, 0.1 s) whose graph 50 takes the instigator into
/// #40 at its "aura applied" entry, then holds a status of type 0, a
/// healing modifier ×0 (Biotic Grenade's `0C72` st8), an Unkillable
/// state at 0.1 of the maximum (Baptiste's Immortality Field `1763` rid1)
/// and two Invincible states, on itself (Zarya's `0244` rid19) and on #40
/// (her Projected Barrier's `025C` rid37 holds `#536`), and deals 60 to
/// its body from #40, until a 4 s wait ends the instance.
#[test]
fn an_aura_runs_its_graph_on_the_body_until_its_instance_ends() {
    const AURA: u64 = 0x0530_0000_0000_0001;
    let applied = json!({"$":"STUConfigVarGameMessage","m_gameMessage":"0x024000000000000F"});
    let aura_graph = graph(
        50,
        vec![
            node(
                0,
                "STUStatescriptEntryGameMessage",
                None,
                json!({"m_gameMessage":applied, "m_B60ABDA4":var(40, false),
                    "m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(
                1,
                "STUStatescriptStateWait",
                Some(0),
                json!({"m_timeout":{"$":"STUConfigVarInt","m_value":4},
                    "m_subgraphPlug":plug(&[(2, "m_beginPlug"), (3, "m_beginPlug"), (4, "m_beginPlug"), (6, "m_beginPlug"), (7, "m_beginPlug"), (8, "m_beginPlug")], &[1, 2, 3, 4, 5, 6]),
                    "m_onEndPlug":plug(&[(5, "m_inPlug")], &[])}),
            ),
            node(2, "STU_9028E035", Some(1), json!({"m_type":0})),
            node(
                3,
                "STUStatescriptStateCombatModFilter",
                Some(2),
                json!({"m_60703B1E":"0x0D8000000000031A",
                    "m_50530EAB":{"$":"STUConfigVarInt","m_value":0}, "m_41B10FF2":1}),
            ),
            node(
                4,
                "STUStatescriptStateModifyHealth",
                Some(3),
                json!({"m_FA3ECC43":{"$":"STU_B5A0CAF0"}, "m_7B2B3F5C":0,
                    "m_modifyHealth":{"$":"STUStatescriptModifyHealth",
                        "m_amount":{"$":"STUConfigVarInt","m_value":60},
                        "m_instigator":var(40, false), "m_93CDFD2F":1}}),
            ),
            node(5, "STU_22926252", None, json!({})),
            node(
                6,
                "STU_61FE0F01",
                Some(4),
                json!({"m_target":{"$":"STU_B5A0CAF0"},
                    "m_9E6692C4":{"$":"STUConfigVarBool","m_value":1},
                    "m_9516110B":{"$":"STUConfigVarFloat","m_value":0.1}}),
            ),
            node(
                7,
                "STU_D07EBF01",
                Some(5),
                json!({"m_target":{"$":"STU_B5A0CAF0"}}),
            ),
            node(
                8,
                "STU_D07EBF01",
                Some(6),
                json!({"m_target":var(40, false)}),
            ),
        ],
        json!([1, 2, 3, 4, 6, 7, 8]),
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
                "auras":{"0x0530000000000001":{"m_5A4051BC":"0x0580000000000032","m_7DAE8F10":4.5}}
            }))
            .unwrap(),
        )
        .unwrap(),
    );
    let mut world = Aurad::default();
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
    let id = component
        .apply_aura(AURA, SEARCHER, ENEMY, ENEMY, &[], &mut world)
        .unwrap()
        .unwrap();
    assert_eq!(
        world
            .changes
            .iter()
            .map(|change| (change.target, change.instigator, change.amount, change.heal))
            .collect::<Vec<_>>(),
        [(SEARCHER, ENEMY, 60.0, false)]
    );
    assert!(world.effects.invulnerable());
    let healing = |effects: &BodyEffects| {
        effects
            .scale(HEALING_TAKEN, &mut DamageTags::default(), &[])
            .factor
    };
    assert_eq!(healing(&world.effects), 0.0);
    // The config's float is the authored f32 0.1.
    assert_eq!(world.effects.unkillable(), Some(f64::from(0.1_f32)));
    // `m_9E6692C4`: down at the floor of 20, not above it.
    let mut vitals = crate::vitals::Vitals::new(200.0, 0.0, 0.0);
    assert_eq!(world.effects.downed(&vitals), Some(false));
    let hit = crate::vitals::Death {
        time: 0.0,
        frame: 0,
        killer: ENEMY,
    };
    vitals.damage_with_floor(
        500.0,
        hit,
        world.effects.unkillable(),
        crate::vitals::PoolKinds::ALL,
    );
    assert_eq!(world.effects.downed(&vitals), Some(true));
    assert!(world.effects.invincible(SEARCHER) && world.effects.invincible(ENEMY));
    assert_eq!(
        world.effects.invincible_targets().collect::<Vec<_>>(),
        [SEARCHER, ENEMY]
    );
    // 4 s (250 frames of 16 ms) later the wait ends, the instance exits
    // and its states let go.
    for frame in 1..=251 {
        component.advance_frame(frame, &mut world).unwrap();
    }
    assert!(!component.snapshot().unwrap().instances.contains_key(&id));
    assert!(!world.effects.invulnerable());
    assert_eq!(healing(&world.effects), 1.0);
    assert_eq!(world.effects.unkillable(), None);
    assert_eq!(world.effects.downed(&vitals), None);
    assert_eq!(world.effects.invincible_targets().count(), 0);
    assert!(component.snapshot().unwrap().initialization_complete());
    // Destroyed from outside before its wait ends (a closed scope's
    // instance), its states let go all the same.
    let id = component
        .apply_aura(AURA, SEARCHER, ENEMY, ENEMY, &[], &mut world)
        .unwrap()
        .unwrap();
    assert_eq!(world.effects.unkillable(), Some(f64::from(0.1_f32)));
    component.destroy_instance(id, &mut world).unwrap();
    assert!(!component.snapshot().unwrap().instances.contains_key(&id));
    assert!(!world.effects.invulnerable());
    assert_eq!(healing(&world.effects), 1.0);
    assert_eq!(world.effects.unkillable(), None);
    assert_eq!(world.effects.invincible_targets().count(), 0);
}

/// Alias `0C8:0001` of [`Animations`].
const ANIMATED: &str = "0x0C80000000000001";
const ANIMATED_ALIAS: u64 = 0x0C80_0000_0000_0001;
const ANIMATED_CATEGORY: u64 = 0x0280_0000_0000_011B;

/// A body whose animation data knows one alias ([`ANIMATED`]): 1.25 s, or
/// 0.5 s with category `015:011B`, and a scalar of 0.75.
struct Animations;

impl World for Animations {
    fn unknowns(&self) -> Unknowns {
        Unknowns::Refuse
    }

    fn animation_length(
        &self,
        _site: Site,
        _trees: &[u64],
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        (alias == ANIMATED_ALIAS).then_some(if category == ANIMATED_CATEGORY {
            0.5
        } else {
            1.25
        })
    }

    fn animation_output(
        &self,
        _site: Site,
        _trees: &[u64],
        query: AnimationQuery,
    ) -> Option<Value> {
        (query.alias == ANIMATED_ALIAS).then_some(match query.slot {
            1 => Value::Vector([if query.time >= 0.5 { 2.0 } else { 0.0 }, 0.0, 0.0]),
            2 => Value::Float(0.75),
            5 => Value::Bool(query.time >= 0.5),
            _ => Value::Null,
        })
    }
}

/// An `Anim` state (node 1) entered at 1600 ms (frame 100) with `fields`
/// and alias `alias`.
fn start_anim(alias: Json, fields: Json, world: &mut impl World) -> Component {
    let mut fields = fields;
    fields["m_11E0A658"] = alias;
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1,"m_beginPlug")],&[])}),
            ),
            node(1, "STUStatescriptStateAnim", Some(0), fields),
        ],
        json!([1]),
        json!([0]),
    );
    Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        100,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

fn anim_alias(alias: &str) -> Json {
    json!({"$":"STUConfigVarAnimAlias","m_animAlias":alias,"m_resourceKey":null})
}

/// Each pending timer of the state as (due ms, finish).
fn anim_timers(component: &Component) -> Vec<(u64, bool)> {
    component
        .snapshot()
        .unwrap()
        .pending_timers
        .get(&1)
        .into_iter()
        .flatten()
        .map(|timer| (timer.due_ms, timer.finish))
        .collect()
}

/// leafall903/ORPHEUS `c239a84` `Anim.on_enter`: with no authored length
/// (or one under 1000 × `f32::EPSILON`), the state runs for its
/// animation's length on the body, times `m_speedScalar`, for the category
/// it names; timer 1 and the finish come then.
#[test]
fn an_anim_without_a_length_runs_for_the_body_animation_length() {
    let speed = json!({"m_speedScalar":{"$":"STUConfigVarFloat","m_value":2.0}});
    let component = start_anim(anim_alias(ANIMATED), speed, &mut Animations);
    assert_eq!(anim_timers(&component), [(4100, false), (4100, true)]);
    let category = json!({"m_22326315":{
        "$":"STUConfigVarAnimCategory","m_category":"0x028000000000011B","m_resourceKey":null
    }});
    let component = start_anim(anim_alias(ANIMATED), category, &mut Animations);
    assert_eq!(anim_timers(&component), [(2100, false), (2100, true)]);
    let zero = json!({"m_86701C3E":{"$":"STUConfigVarFloat","m_value":0.0001}});
    let component = start_anim(anim_alias(ANIMATED), zero, &mut Animations);
    assert_eq!(anim_timers(&component), [(2850, false), (2850, true)]);
    let authored = json!({"m_86701C3E":{"$":"STUConfigVarFloat","m_value":0.025}});
    let component = start_anim(anim_alias(ANIMATED), authored, &mut Animations);
    assert_eq!(anim_timers(&component), [(1625, false), (1625, true)]);
    assert!(component.snapshot().unwrap().assumptions.is_empty());
}

/// `m_37EE887D` arms no timer, whatever the length: the state stays on.
#[test]
fn an_anim_that_skips_its_timer_stays_on() {
    let fields = json!({
        "m_37EE887D":{"$":"STUConfigVarBool","m_value":1},
        "m_86701C3E":{"$":"STUConfigVarFloat","m_value":0.025},
        "m_EBEFB4A7":var(8, false),
    });
    let mut component = start_anim(anim_alias(ANIMATED), fields, &mut Animations);
    assert_eq!(anim_timers(&component), []);
    let output = Variable {
        scope: Scope::Instance,
        id: 8,
    };
    // Frame100 ends at1615 ms: .015/.025 gives phase=.6;
    // native output velocity is scaled by model length / play length=50.
    component.advance_frame(100, &mut Animations).unwrap();
    assert_eq!(
        component.resolved_variable(1, output),
        Some(Value::Vector([100.0, 0.0, 0.0]))
    );
    component.advance_frame(200, &mut Animations).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    // Frame200 ends at3215 ms, so phase=64.6 still samples the high lane.
    assert_eq!(
        component.resolved_variable(1, output),
        Some(Value::Vector([100.0, 0.0, 0.0]))
    );
    component.advance_frame(201, &mut Animations).unwrap();
    // m37 loops the playback clock independently of the clip record flags.
    assert_eq!(
        component.resolved_variable(1, output),
        Some(Value::Vector([0.0; 3]))
    );
}

/// The client's timer `0x7FF789BD1E70`: timer 1 comes at the length's end
/// always, the finish only without `m_2DEAE6A9`, which keeps the state on
/// (a spawn door's `0D32` st0: 0.05 s, `m_2DEAE6A9` true), also with no
/// time to run (a zero alias: timer 1 runs at its begin, and no finish
/// follows). `m_154DBA91` is a play parameter: the state finishes.
#[test]
fn an_anim_with_m_2deae6a9_holds_after_its_length() {
    let holds = json!({
        "m_2DEAE6A9":{"$":"STUConfigVarBool","m_value":1},
        "m_7CC54480":{"$":"STUConfigVarBool","m_value":1},
        "m_86701C3E":{"$":"STUConfigVarFloat","m_value":0.05},
    });
    let mut component = start_anim(anim_alias(ANIMATED), holds, &mut Animations);
    assert_eq!(anim_timers(&component), [(1650, false)]);
    component.advance_frame(200, &mut Animations).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    let holds = json!({"m_2DEAE6A9":{"$":"STUConfigVarBool","m_value":1}});
    let mut component = start_anim(Json::Null, holds, &mut Animations);
    assert_eq!(anim_timers(&component), []);
    component.advance_frame(200, &mut Animations).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    let plays = json!({
        "m_154DBA91":{"$":"STUConfigVarBool","m_value":1},
        "m_86701C3E":{"$":"STUConfigVarFloat","m_value":0.05},
    });
    let mut component = start_anim(anim_alias(ANIMATED), plays, &mut Animations);
    assert_eq!(anim_timers(&component), [(1650, false), (1650, true)]);
    component.advance_frame(200, &mut Animations).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), Vec::<u16>::new());
}

/// An alias the body's data doesn't know, with no authored length, never
/// ends by itself, and the answer is recorded; a zero alias skips the model
/// query (length 0) and ends at once.
#[test]
fn an_anim_the_data_cant_time_never_ends_and_a_zero_alias_ends_at_once() {
    let mut component = start_anim(anim_alias("0x0C80000000000002"), json!({}), &mut Animations);
    assert_eq!(anim_timers(&component), []);
    let assumed: Vec<_> = component
        .snapshot()
        .unwrap()
        .assumptions
        .iter()
        .map(|item| (item.site.node, item.class.as_str(), item.answer))
        .collect();
    assert_eq!(
        assumed,
        [(Some(1), "STUStatescriptStateAnim", "never ends by itself")]
    );
    component.advance_frame(200, &mut Animations).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
    let mut component = start_anim(Json::Null, json!({}), &mut Animations);
    component.advance_frame(101, &mut Animations).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert!(snapshot.assumptions.is_empty());
    assert_eq!(active(snapshot, 1), Vec::<u16>::new());
}

/// `m_D44E0893` reads the animation's scalar (output slot 2) while the
/// state runs, and is let go when it ends.
#[test]
fn an_anim_outputs_its_scalar_while_it_runs() {
    let fields = json!({
        "m_D44E0893":var(7, false),
        "m_EBEFB4A7":var(8, false),
        "m_C2F82271":[{
            "m_EDACD840":{"$":"STUConfigVarIdentifier","m_identifier":"0x0D80000000008814"},
            "m_F94DAB61":var(9, false),
        }],
        "m_86701C3E":{"$":"STUConfigVarFloat","m_value":0.025},
    });
    let mut component = start_anim(anim_alias(ANIMATED), fields, &mut Animations);
    let output = Variable {
        scope: Scope::Instance,
        id: 7,
    };
    assert_eq!(
        component.resolved_variable(1, output),
        Some(Value::Float(0.75))
    );
    let vector = Variable {
        scope: Scope::Instance,
        id: 8,
    };
    let named = Variable {
        scope: Scope::Instance,
        id: 9,
    };
    assert_eq!(
        component.resolved_variable(1, vector),
        Some(Value::Vector([0.0; 3]))
    );
    assert_eq!(
        component.resolved_variable(1, named),
        Some(Value::Bool(false))
    );
    component.advance_frame(100, &mut Animations).unwrap();
    // Native BD0850 scales velocity by model_length / play_length: 1.25/.025 = 50.
    assert_eq!(
        component.resolved_variable(1, vector),
        Some(Value::Vector([100.0, 0.0, 0.0]))
    );
    assert_eq!(
        component.resolved_variable(1, named),
        Some(Value::Bool(true))
    );
    component.advance_frame(102, &mut Animations).unwrap();
    assert_eq!(active(component.snapshot().unwrap(), 1), Vec::<u16>::new());
    assert_eq!(component.resolved_variable(1, output), Some(Value::Null));
    assert_eq!(component.resolved_variable(1, vector), Some(Value::Null));
    assert_eq!(component.resolved_variable(1, named), Some(Value::Null));
}

/// An `Anim` that plays stores its handle in `m_7CCEC4F0`, and
/// `STU_6E18DEA0` with that handle restarts it while it plays (the
/// client's `0x7FF78981C830` → `0x7FF789BCEEE0`): its timer and finish
/// move to its length from the restart. Its play ends its length less
/// 1/30 s after it began playing; a restart later than 1 ms before that
/// changes nothing.
#[test]
fn the_restart_action_moves_a_playing_anims_end() {
    let wait = |seconds: f64, action: u16| {
        json!({
            "m_timeout":{"$":"STUConfigVarFloat","m_value":seconds},
            "m_onFinishedPlug":plug(&[(action,"m_inPlug")],&[]),
        })
    };
    let restart = json!({"m_EDB2BD2A":var(7, false)});
    let fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug"), (2, "m_beginPlug"), (4, "m_beginPlug")]),
            node(
                1,
                "STUStatescriptStateAnim",
                Some(0),
                json!({"m_11E0A658":anim_alias(ANIMATED), "m_7CCEC4F0":var(7, false)}),
            ),
            node(2, "STUStatescriptStateWait", Some(1), wait(0.5, 3)),
            node(3, "STU_6E18DEA0", None, restart.clone()),
            node(4, "STUStatescriptStateWait", Some(2), wait(1.74, 5)),
            node(5, "STU_6E18DEA0", None, restart),
        ],
        json!([1, 2, 4]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        42,
        Variables::new(),
        vec![Root::new(1, 42)],
        100,
        &mut Animations,
        MAX_INIT_WORK,
    )
    .unwrap();
    let anim_end = |component: &Component| -> Vec<(u64, bool)> {
        component.snapshot().unwrap().pending_timers[&1]
            .iter()
            .filter(|timer| timer.raw_state == 0)
            .map(|timer| (timer.due_ms, timer.finish))
            .collect()
    };
    let handle = Variable {
        scope: Scope::Instance,
        id: 7,
    };
    assert_eq!(
        component.resolved_variable(1, handle),
        Some(Value::Handle {
            kind: 3,
            instance: 1,
            state: 0,
            extra: 0
        })
    );
    // Begun at 1600 ms, 1.25 s long.
    assert_eq!(anim_end(&component), [(2850, false), (2850, true)]);
    // The first restart: the wait due at 2100 ms ends in frame 132, at
    // 2112 ms; the timer goes 1.25 s from then.
    component.advance_frame(132, &mut Animations).unwrap();
    assert_eq!(anim_end(&component), [(3362, false), (3362, true)]);
    // The second, due at 3340 ms, runs in frame 209 (3344 ms), past the
    // end of the play that began at 2112 ms: 2112 + 1250 - 33 = 3329 ms.
    component.advance_frame(209, &mut Animations).unwrap();
    assert_eq!(anim_end(&component), [(3362, false), (3362, true)]);
    component.advance_frame(211, &mut Animations).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert_eq!(active(snapshot, 1), Vec::<u16>::new());
    assert!(snapshot.diagnostics.is_empty());
}

/// A modifier applies only to a change with one of its required tags
/// (`m_F60AA143`), and the tags it adds (`m_029060AC`) count for the
/// modifiers after it (the client's CombatModFilter query, HealthAuras.md
/// "Client tools pass (2026-11-16)"); of one kind, the additions sum before
/// the multipliers scale them, whatever their order, and other kinds don't
/// count. The additions marked `m_941C56C2` reduce by half at most
/// together (Nano Boost's `0B9F` st18 -0.5 and Orisa's Fortify `0CF4` st4
/// -0.4 take 50 %, not 90 %), unless one alone reduces by more; the others
/// add after the cap (Discord's `0178` st8 +0.25). Each modifier's notice
/// carries its part of the change, the parts summing to the change, to
/// the entity it credits.
#[test]
fn combat_modifiers_honour_tags_and_combine_by_kind() {
    const REQUIRED: u64 = 0x0d80_0000_0000_06f9;
    const ADDED: u64 = 0x0d80_0000_0000_7139;
    let site = |node| Site {
        entity: 0xa000_0101,
        instance: 1,
        graph: 0x42,
        node: Some(node),
    };
    let modifier = |kind, value, multiplies, required: &[u64], added: &[u64]| CombatMod {
        kind,
        value,
        multiplies,
        required: required.to_vec(),
        exempt: Vec::new(),
        added: added.to_vec(),
        owner: 0xa000_0101,
        credit: 0xa000_0101,
        identifier: Value::Null,
        capped: false,
        party: None,
    };
    let reduction = |value| CombatMod {
        capped: true,
        ..modifier(DAMAGE_TAKEN, value, false, &[], &[])
    };
    let scaled = |effects: &BodyEffects, kind, tags: &[u64]| {
        let mut tags = DamageTags::from_iter(tags.iter().copied());
        effects.scale(kind, &mut tags, &[])
    };
    let scale = |effects: &BodyEffects, kind, tags: &[u64]| scaled(effects, kind, tags).factor;
    let mut effects = BodyEffects::default();
    let halved = modifier(HEALING_TAKEN, 0.5, true, &[REQUIRED], &[]);
    assert!(effects.combat_mod(site(1), Some(halved)));
    assert_eq!(scale(&effects, HEALING_TAKEN, &[]), 1.0);
    assert_eq!(scale(&effects, HEALING_TAKEN, &[REQUIRED]), 0.5);
    // A modifier before it that adds the required tag lets it apply, and
    // the change leaves with the tags they added.
    let mut effects = BodyEffects::default();
    let doubled = modifier(HEALING_TAKEN, 2.0, true, &[], &[REQUIRED]);
    assert!(effects.combat_mod(site(1), Some(doubled)));
    let quartered = modifier(HEALING_TAKEN, 0.25, true, &[REQUIRED], &[ADDED]);
    assert!(effects.combat_mod(site(2), Some(quartered)));
    let mut tags = DamageTags::NONE;
    assert_eq!(effects.scale(HEALING_TAKEN, &mut tags, &[]).factor, 0.5);
    assert_eq!(tags, DamageTags::from_iter([REQUIRED, ADDED]));
    // Damage taken: x0.5 before -0.5 is (1 - 0.5) x 0.5; the dealt +0.5
    // is the other kind's.
    let mut effects = BodyEffects::default();
    let multiplier = modifier(DAMAGE_TAKEN, 0.5, true, &[], &[]);
    assert!(effects.combat_mod(site(1), Some(multiplier)));
    assert!(effects.combat_mod(site(2), Some(reduction(-0.5))));
    let boost = modifier(DAMAGE_DEALT, 0.5, false, &[], &[]);
    assert!(effects.combat_mod(site(3), Some(boost)));
    assert_eq!(scale(&effects, DAMAGE_TAKEN, &[]), 0.25);
    assert_eq!(scale(&effects, DAMAGE_DEALT, &[]), 1.5);
    assert_eq!(scale(&effects, HEALING_DEALT, &[]), 1.0);
    // The cap: -0.5 and -0.4 reduce by 0.5; Discord's +0.25 adds after it.
    let mut effects = BodyEffects::default();
    assert!(effects.combat_mod(site(1), Some(reduction(-0.5))));
    assert!(effects.combat_mod(site(2), Some(reduction(-0.4))));
    assert_eq!(scale(&effects, DAMAGE_TAKEN, &[]), 0.5);
    let discord = modifier(DAMAGE_TAKEN, 0.25, false, &[], &[]);
    assert!(effects.combat_mod(site(3), Some(discord)));
    assert_eq!(scale(&effects, DAMAGE_TAKEN, &[]), 0.75);
    // Of 100 taken, the reductions took 50 between them (-0.5 and -0.4 cut
    // to 5/9 of their values), Discord added 25: each to its credited
    // entity, from the body, with the attacker as the other party.
    const ATTACKER: u32 = 0xa001_0101;
    let notices: Vec<_> = scaled(&effects, DAMAGE_TAKEN, &[])
        .notices(100.0, ATTACKER)
        .collect();
    let changes: Vec<f64> = notices
        .iter()
        .map(|notice| {
            assert_eq!(
                (notice.sender, notice.target, notice.message),
                (0xa000_0101, 0xa000_0101, MODIFIED)
            );
            assert_eq!(notice.parameters.get(&0x5c), Some(&Value::Entity(ATTACKER)));
            expr::to_float(&notice.parameters[&0x74d])
        })
        .collect();
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(close(changes[0], -50.0 * 5.0 / 9.0), "{changes:?}");
    assert!(close(changes[1], -40.0 * 5.0 / 9.0), "{changes:?}");
    assert!(close(changes[2], 25.0), "{changes:?}");
    // A multiplier's part is what it changes of what came before it: x0.5
    // of the 75 left.
    let halved = modifier(DAMAGE_TAKEN, 0.5, true, &[], &[]);
    assert!(effects.combat_mod(site(4), Some(halved)));
    let changes: Vec<f64> = scaled(&effects, DAMAGE_TAKEN, &[])
        .notices(100.0, ATTACKER)
        .map(|notice| expr::to_float(&notice.parameters[&0x74d]))
        .collect();
    assert!(close(changes[3], -37.5), "{changes:?}");
    assert!(close(changes.iter().sum(), -62.5), "{changes:?}");
    // One reduction beyond the cap overrides it and the others.
    let mut effects = BodyEffects::default();
    assert!(effects.combat_mod(site(1), Some(reduction(-0.75))));
    assert!(effects.combat_mod(site(2), Some(reduction(-0.4))));
    assert_eq!(scale(&effects, DAMAGE_TAKEN, &[]), 0.25);
}

/// The derived bundle's hero graphs.
fn hero_bundle() -> GraphStore {
    let data = lucy_testkit::runtime_dir().join("data");
    GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap()
}

/// The data fields of `graph`'s `CombatModFilter` state `state` in the
/// derived bundle, its plugs left out.
fn real_modifier(graphs: &GraphStore, graph: u32, state: usize) -> Json {
    const FIELDS: [&str; 12] = [
        "m_F60AA143",
        "m_5CFFCBAE",
        "m_60703B1E",
        "m_029060AC",
        "m_50530EAB",
        "m_5E6F1B8B",
        "m_6AA5D70F",
        "m_941C56C2",
        "m_893AABFC",
        "m_F7872851",
        "m_E9517777",
        "m_41B10FF2",
    ];
    let node = graphs.graph(graph).unwrap().state(state).unwrap();
    assert_eq!(node.class, "STUStatescriptStateCombatModFilter");
    let mut fields = node.fields.clone();
    fields
        .as_object_mut()
        .unwrap()
        .retain(|key, _| FIELDS.contains(&key.as_str()));
    fields
}

/// SEARCHER's component with an aura on it (`053:0001`) whose graph 50
/// holds `modifiers` (each a `CombatModFilter`'s fields) for 4 s, its
/// instigator ENEMY in #40.
fn holding(modifiers: Vec<Json>, world: &mut Aurad) -> Component {
    const AURA: u64 = 0x0530_0000_0000_0001;
    let applied = json!({"$":"STUConfigVarGameMessage","m_gameMessage":"0x024000000000000F"});
    let count = modifiers.len() as u16;
    let links: Vec<(u16, &str)> = (2..2 + count).map(|node| (node, "m_beginPlug")).collect();
    let states: Vec<u16> = (1..=count).collect();
    let mut nodes = vec![
        node(
            0,
            "STUStatescriptEntryGameMessage",
            None,
            json!({"m_gameMessage":applied, "m_B60ABDA4":var(40, false),
                "m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
        ),
        node(
            1,
            "STUStatescriptStateWait",
            Some(0),
            json!({"m_timeout":{"$":"STUConfigVarInt","m_value":4},
                "m_subgraphPlug":plug(&links, &states)}),
        ),
    ];
    for (index, fields) in (0..).zip(modifiers) {
        nodes.push(node(
            2 + index,
            "STUStatescriptStateCombatModFilter",
            Some(1 + index),
            fields,
        ));
    }
    let state_nodes: Vec<u16> = (1..2 + count).collect();
    let aura_graph = graph(50, nodes, json!(state_nodes), json!([0]));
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
                "auras":{"0x0530000000000001":{"m_5A4051BC":"0x0580000000000032","m_7DAE8F10":4.5}}
            }))
            .unwrap(),
        )
        .unwrap(),
    );
    let mut component = Component::start(
        graphs,
        SEARCHER,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component
        .apply_aura(AURA, SEARCHER, ENEMY, ENEMY, &[], world)
        .unwrap()
        .unwrap();
    component
}

/// Nano Boost's `0B9F` st18 (-0.5) and Orisa's Fortify `0CF4` st4 (-0.4),
/// both marked `m_941C56C2`, as the derived bundle has them: together they
/// halve the damage the body takes rather than cut it to a tenth, and
/// Fortify alone takes 40 % off. Nano Boost's st19 (+0.5 dealt) is apart.
#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn nano_boost_and_fortify_together_reduce_damage_by_half() {
    let graphs = hero_bundle();
    let mut world = Aurad::default();
    let modifiers = vec![
        real_modifier(&graphs, 0x0b9f, 18),
        real_modifier(&graphs, 0x0cf4, 4),
        real_modifier(&graphs, 0x0b9f, 19),
    ];
    holding(modifiers, &mut world);
    let held: Vec<_> = world.effects.modifiers().collect();
    assert!(held.iter().all(|modifier| modifier.credit == SEARCHER));
    let capped: Vec<_> = held.iter().map(|modifier| modifier.capped).collect();
    assert_eq!(capped, [true, true, false]);
    let scale =
        |effects: &BodyEffects, kind| effects.scale(kind, &mut DamageTags::default(), &[]).factor;
    assert_eq!(scale(&world.effects, DAMAGE_TAKEN), 0.5);
    assert_eq!(scale(&world.effects, DAMAGE_DEALT), 1.5);
    let mut world = Aurad::default();
    holding(vec![real_modifier(&graphs, 0x0cf4, 4)], &mut world);
    assert!((scale(&world.effects, DAMAGE_TAKEN) - 0.6).abs() < 1e-6);
}

/// Genji's Deflect `03A3` st59 (×0 for `03EF`/`0302`/`20EC`), as the
/// derived bundle has it, with its party filter `dot(param(8) - owner(),
/// STU_021D01CD(owner())) > 0`: the VM tests it with the attacker as
/// `param(8)`, as the client's query 0x7FF789C375A0 binds it. A hit with
/// one of those tags from an attacker in front of Genji (who faces +z)
/// takes nothing; from behind, or without the tags, all of it.
#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn deflect_stops_only_the_hits_of_attackers_in_front() {
    const FRONT: u32 = ENEMY;
    const BEHIND: u32 = 0xa000_0401;
    let graphs = hero_bundle();
    let mut world = Aurad {
        positions: vec![(FRONT, [1.0, 0.0, 5.0]), (BEHIND, [1.0, 0.0, -5.0])],
        ..Aurad::default()
    };
    let component = holding(vec![real_modifier(&graphs, 0x03a3, 59)], &mut world);
    let deflected = world.effects.modifiers().next().unwrap().required[0];
    assert_eq!(deflected, 0x0d80_0000_0000_03ef);
    let mut scale = |attacker, tags: &[u64]| {
        let passed = component.passed_party_filters(
            &mut world,
            |world| &world.effects,
            DAMAGE_TAKEN,
            attacker,
        );
        let mut tags = DamageTags::from_iter(tags.iter().copied());
        world.effects.scale(DAMAGE_TAKEN, &mut tags, &passed).factor
    };
    assert_eq!(scale(FRONT, &[deflected]), 0.0);
    assert_eq!(scale(BEHIND, &[deflected]), 1.0);
    assert_eq!(scale(FRONT, &[]), 1.0);
}

/// A modifier is the body's own and credits the entity it names
/// (`m_F7872851`), as the derived bundle has it: Echo's `1544` st38 (+0
/// dealt, adding tag `7139`) names `#40`, here the aura's instigator.
#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn a_modifier_credits_the_entity_it_names() {
    let graphs = hero_bundle();
    let mut world = Aurad::default();
    holding(vec![real_modifier(&graphs, 0x1544, 38)], &mut world);
    let [modifier] = world
        .effects
        .modifiers()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(
        (
            modifier.owner,
            modifier.credit,
            modifier.kind,
            modifier.value,
            modifier.added.as_slice()
        ),
        (
            SEARCHER,
            ENEMY,
            DAMAGE_DEALT,
            0.0,
            [0x0d80_0000_0000_7139].as_slice()
        )
    );
}

/// Mercy's Damage Boost on the derived bundle's graphs: her weapon `006B`
/// st35 puts aura `0016` on the beamed body, whose graph `006C` takes the
/// instigator into `#40` and the applier (the ApplyAura instance's `#27`)
/// into `#41`. Its st6 (+`#174`, 0.3 from rid16) scales the damage the
/// beamed body deals, credited to Mercy, and after 1 s its criteria `05CF`
/// is heard by the body and Mercy (`#1839`: owner, then `#41`). Its
/// Valkyrie chain `02CD` (`10DD`, put on another body by `006C` st11 with
/// the beamed body as instigator) credits Mercy too.
#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn mercys_damage_boost_is_the_beamed_bodys_and_credits_mercy() {
    const MERCY: u32 = 0xa000_0201;
    const DAMAGE_BOOST: u64 = 0x04a0_0000_0000_0016;
    const CHAIN: u64 = 0x04a0_0000_0000_02cd;
    let graphs = Arc::new(hero_bundle());
    assert_eq!(
        graphs.aura(DAMAGE_BOOST).and_then(|aura| aura.graph),
        Some(0x006c)
    );
    assert_eq!(graphs.aura(CHAIN).and_then(|aura| aura.graph), Some(0x10dd));
    let boosted = |aura, instigator| {
        let mut world = Aurad::default();
        let mut component = Component::start(
            Arc::clone(&graphs),
            SEARCHER,
            Variables::new(),
            Vec::new(),
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component
            .apply_aura(aura, SEARCHER, instigator, MERCY, &[], &mut world)
            .unwrap()
            .unwrap();
        for frame in 1..=64 {
            component.advance_frame(frame, &mut world).unwrap();
        }
        world
    };
    for (aura, instigator) in [(DAMAGE_BOOST, MERCY), (CHAIN, ENEMY)] {
        let world = boosted(aura, instigator);
        // `#174` is the authored f32 0.3.
        let mut tags = DamageTags::NONE;
        let scaled = world.effects.scale(DAMAGE_DEALT, &mut tags, &[]);
        assert!((scaled.apply(100.0) - 130.0).abs() < 1e-4, "{aura:X}");
        let [notice] = scaled
            .notices(100.0, ENEMY)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert_eq!(
            (notice.sender, notice.target, notice.message),
            (SEARCHER, MERCY, MODIFIED)
        );
        assert!((expr::to_float(&notice.parameters[&0x74d]) - 30.0).abs() < 1e-4);
        let heard: Vec<_> = world
            .criteria
            .iter()
            .filter(|raised| raised.identifier == 0x0d80_0000_0000_05cf)
            .map(|raised| raised.audience.clone())
            .collect();
        assert_eq!(heard, [Some(vec![SEARCHER, MERCY])], "{aura:X}");
    }
}

#[test]
fn nested_recipient_plays_use_caller_overrides_defaults_and_entry_parameters() {
    #[derive(Default)]
    struct Plays {
        requests: Vec<PlayRequest>,
    }
    impl World for Plays {
        fn play_script(&mut self, _site: Site, request: PlayRequest) -> bool {
            self.requests.push(request);
            true
        }
    }
    let entry = |next| {
        node(
            0,
            "STUStatescriptEntry",
            None,
            json!({"m_outPlug":plug(&[(next, "m_inPlug")], &[])}),
        )
    };
    let mut helper = graph(
        43,
        vec![
            entry(1),
            node(
                1,
                "STUStatescriptActionPlayScript",
                None,
                json!({
                    "m_69F4B52C":{"$":"STU_9DB46B98","m_6525E98B":{
                        "m_graph":"0x058000000000002C",
                        "m_1EB5A024":[{"m_0D09D2D9":"0x0D800000000000D7","m_value":var(100,false)}]
                    }},
                    "m_script":{"$":"STU_105E1BCC","m_graph":"0x058000000000FFFF"},
                    "m_targets":{"$":"STU_B5A0CAF0"},
                    "m_AA4DE426":2,
                    "m_params":[{"m_B5051BCE":"0x0A4000000000002A","m_value":var(101,false)}],
                }),
            ),
        ],
        json!([]),
        json!([0]),
    );
    helper["fields"]["m_publicSchema"] = json!({"m_entries":[
        {"m_0D09D2D9":"0x0D80000000000064","m_value":0.8},
        {"m_0D09D2D9":"0x0D80000000000065","m_value":7}
    ]});
    let mut reaction = graph(
        44,
        vec![
            node(
                0,
                "STU_BB4AC733",
                None,
                json!({
                    "m_params":[{"m_B5051BCE":"0x0A4000000000002A","m_out_Var":var(102,false)}],
                    "m_B60ABDA4":var(40,false),
                    "m_outPlug":plug(&[(1,"m_beginPlug")],&[])
                }),
            ),
            node(
                1,
                "STUStatescriptStateWait",
                Some(0),
                json!({"m_timeout":var(215,false)}),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    reaction["fields"]["m_publicSchema"] = json!({"m_entries":[
        {"m_0D09D2D9":"0x0D800000000000D7","m_value":5.0},
        {"m_0D09D2D9":"0x0D80000000000067","m_value":11}
    ]});
    let source = graph(
        42,
        vec![
            entry(1),
            node(
                1,
                "STUStatescriptActionPlayScript",
                None,
                json!({
                    "m_69F4B52C":{"$":"STU_9DB46B98"},
                    "m_script":{"$":"STU_105E1BCC","m_graph":"0x058000000000002B"},
                    "m_targets":var(200,true)
                }),
            ),
        ],
        json!([]),
        json!([0]),
    );
    let graphs = Arc::new(store(vec![source, helper, reaction]));
    let mut world = Plays::default();
    let _source = Component::start(
        graphs.clone(),
        SEARCHER,
        Variables::from([(200, Value::Entity(ENEMY))]),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_eq!(world.requests.len(), 1);
    let request = world.requests.pop().unwrap();
    assert_eq!(
        (request.graph, request.target, request.creator),
        (43, ENEMY, SEARCHER)
    );
    let mut target = Component::start(
        graphs,
        ENEMY,
        Variables::new(),
        Vec::new(),
        0,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    target.play_script(&request, &mut EmptyWorld).unwrap();
    let snapshot = target.snapshot().unwrap();
    assert!(
        snapshot.initialization_complete(),
        "{:?}",
        snapshot.diagnostics
    );
    let reacted = snapshot
        .instances
        .values()
        .find(|instance| instance.graph == 44)
        .unwrap();
    assert_eq!(reacted.source, SEARCHER);
    assert_eq!(reacted.variables[&215], Value::Float(0.8));
    assert_eq!(reacted.variables[&102], Value::Integer(7));
    assert_eq!(reacted.variables[&103], Value::Integer(11));
    assert_eq!(reacted.variables[&40], Value::Entity(ENEMY));
    assert!(reacted.states[&0].active);
}

#[test]
fn an_untimed_anim_keeps_its_handle_when_its_output_model_is_unknown() {
    let component = start_anim(
        anim_alias("0x0C80000000000002"),
        json!({
            "m_37EE887D":{"$":"STUConfigVarBool","m_value":1},
            "m_7CCEC4F0":var(7, false),
            "m_EBEFB4A7":var(8, false),
        }),
        &mut Animations,
    );
    assert_eq!(
        component.resolved_variable(
            1,
            Variable {
                scope: Scope::Instance,
                id: 7
            }
        ),
        Some(Value::Handle {
            kind: 3, // Native Anim kind; see timers::ANIMATION_HANDLE.
            instance: 1,
            state: 0,
            extra: 0,
        })
    );
    assert_eq!(
        component.resolved_variable(
            1,
            Variable {
                scope: Scope::Instance,
                id: 8
            }
        ),
        Some(Value::Null)
    );
    assert!(!component.snapshot().unwrap().bindings.contains_key(&(1, 8)));
    assert_eq!(anim_timers(&component), []);
    assert_eq!(active(component.snapshot().unwrap(), 1), [0]);
}

/// Weapon predicates read the firing instance and the candidate's real
/// World facts. These explicit masks test Baptiste's authored kind1/kind64
/// branches; they do not establish which physical bodies carry those bits.
#[test]
fn weapon_hit_filters_read_live_health_relationship_and_actor_masks() {
    use crate::vitals::{HealthSnapshot, Vitals};
    use crate::weapons::{HitDefinition, HitFilterPath};
    struct Targets(Vec<(u32, i64, u64, HealthSnapshot)>);
    impl World for Targets {
        fn entity_team(&self, _site: Site, entity: u32) -> Option<i64> {
            if entity == 0x101 {
                return Some(0);
            }
            self.0
                .iter()
                .find(|target| target.0 == entity)
                .map(|target| target.1)
        }
        fn entity_filter_flags(&self, _site: Site, entity: u32) -> Option<u64> {
            self.0
                .iter()
                .find(|target| target.0 == entity)
                .map(|target| target.2)
        }
        fn listed_health(
            &self,
            _site: Site,
            entity: u32,
            scope: HealthScope,
            kind: Option<PoolKind>,
            maximum: bool,
        ) -> Option<f64> {
            let target = self.0.iter().find(|target| target.0 == entity)?;
            Some(target.3.amount(scope, kind, maximum))
        }
    }
    let parameter = |id| {
        json!({"$":"STU_919FD47C","m_expression":{
        "m_opcodes":[13,0,0],"m_dynamicVars":[var(id,false)]}})
    };
    let relation = |ally| {
        json!({
        "$":if ally { "STU_53F4CA65" } else { "STU_A58C1E63" },
        "m_target":parameter(10),"m_source":parameter(8)})
    };
    let mask = |kind, ally| {
        json!({"$":"STU_AC829876","m_entity":parameter(8),
        "m_filter":{"$":"STUConfigVarFilter","m_84065FD1":kind,"m_condition":relation(ally)}})
    };
    // Baptiste1932/rid54/st26, copied byte-for-byte opcode order, including
    // its nested kind1 relationship/health and kind64 relationship branches.
    let bap = json!({"$":"STUConfigVarFilter","m_84065FD1":0x3fff_ffff,
        "m_condition":{"$":"STU_919FD47C","m_expression":{
            "m_opcodes":[14,0,4,9,14,1,14,2,34,0,16,14,3,5,6,14,4,4,6,6,0,0,4,6,1,0],
            "m_D99EF254":[0.0,1.0]},
            "m_configVars":[mask(1,true),
                {"$":"STU_32E6E4D8","m_entity":parameter(8)},
                {"$":"STU_7D7D2470","m_entity":parameter(8)},
                mask(1,false),mask(64,true)]}});
    let ana = json!({"$":"STUConfigVarFilter","m_84065FD1":0x3fff_ffff,
        "m_condition":{"$":"STU_919FD47C","m_expression":{
            "m_opcodes":[14,0,3,7,14,1,14,2,34,0]},
            "m_configVars":[
                {"$":"STU_A58C1E63","m_target":parameter(8),"m_source":parameter(10)},
                {"$":"STU_32E6E4D8","m_entity":parameter(8)},
                {"$":"STU_7D7D2470","m_entity":parameter(8)}]}});
    let shot = ShotEvent {
        entity: 0x101,
        creator: 0x101,
        instance: 1,
        graph: 42,
        raw_state: 0,
        frame: 0,
        time_ms: 0,
        activation: 1,
        activation_ms: 0,
        ordinal: 0,
        spread: None,
    };
    let health = |current| {
        let mut vitals = Vitals::empty();
        vitals.add_pool(PoolKind::Health, 200.0, current).unwrap();
        vitals.health_snapshot()
    };
    let mut world = Targets(vec![
        (0x201, 0, 1, health(100.0)),
        (0x202, 0, 1, health(200.0)),
        (0x203, 1, 1, health(100.0)),
        (0x204, 0, 64, health(100.0)),
        (0x205, 0, 64, health(200.0)),
        (0x206, 1, 64, health(100.0)),
        (0x207, 0, 2, health(100.0)),
    ]);
    // 1932's native branches are A ? hurt : !(E || A64), not A || E || A64.
    // Here A/E are the kind1 ally/hostile tests, A64 the kind64 ally test.
    for (filter, expected) in [
        (bap, [true, false, false, false, false, true, true]),
        (ana, [true, false, true, true, false, true, true]),
    ] {
        let fixture = graph(
            42,
            vec![node(
                0,
                "STUStatescriptStateWeaponVolley",
                Some(0),
                json!({"m_6396149F":{"m_DBAC4DDB":filter},
                "m_D2D11CE9":{"m_DBAC4DDB":filter},
                "m_747ECB51":{"m_volley":{
                    "m_6396149F":{"m_DBAC4DDB":filter},
                    "m_D2D11CE9":{"m_DBAC4DDB":filter}}}}),
            )],
            json!([0]),
            json!([]),
        );
        let component = Component::start(
            Arc::new(store(vec![fixture])),
            0x101,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        for path in [
            HitFilterPath::Direct,
            HitFilterPath::Blast,
            HitFilterPath::ExpiryDirect,
            HitFilterPath::ExpiryBlast,
        ] {
            for (index, expected) in expected.into_iter().enumerate() {
                let candidate = world.0[index].0;
                assert_eq!(
                    component.passes_weapon_filter(&shot, path, candidate, &mut world),
                    Ok(expected),
                    "path {path:?}, candidate {candidate:X}"
                );
            }
        }
        world.0[0].3 = health(200.0);
        assert_eq!(
            component.passes_weapon_filter(&shot, HitFilterPath::Direct, 0x201, &mut world),
            Ok(false)
        );
        world.0[0].3 = health(100.0);
        assert_eq!(
            component.passes_weapon_filter(&shot, HitFilterPath::Direct, 0x201, &mut world),
            Ok(true)
        );
        assert!(
            component
                .passes_weapon_filter(&shot, HitFilterPath::Direct, 0x999, &mut world)
                .is_err()
        );
    }
    // Operation gating is independent of the authored extra predicate:
    // even a predicate admitting an enemy cannot turn a heal into damage.
    let heal = HitDefinition::from_authored(
        &json!({"m_50C84E9E":1,
        "m_modifyHealth":{"m_93CDFD2F":0,"m_amount":20}}),
        |config| expr::evaluate(config, &mut expr::EmptyContext),
    )
    .unwrap()
    .unwrap();
    assert!(heal.admits_relation(false));
    assert!(!heal.admits_relation(true));
}

#[test]
fn client_model_looks_keep_their_strict_state_lifetime_without_a_server_renderer() {
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STU_7D71FDF3",
                Some(0),
                json!({
                    "m_BBBF2499":{"$":"STU_B5A0CAF0"},
                    "m_CC4BEAB2":{"$":"STUConfigVarModelLook","m_modelLook":"0x01A0000000004366"},
                }),
            ),
            node(
                1,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(0,"m_beginPlug")], &[])}),
            ),
            node(
                2,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000000002"},
                    "m_outPlug":plug(&[(0,"m_F198FD3A")], &[]),
                }),
            ),
        ],
        json!([0]),
        json!([1, 2]),
    );
    let mut world = EmptyWorld;
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        7,
        Variables::new(),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    for frame in [1, 16] {
        component.advance_frame(frame, &mut world).unwrap();
        let snapshot = component.snapshot().unwrap();
        assert!(snapshot.diagnostics.is_empty(), "{snapshot:#?}");
        assert!(snapshot.assumptions.is_empty(), "{snapshot:#?}");
        assert!(snapshot.instances[&1].states[&0].active);
    }
    component
        .queue_message(1, 0x0240_0000_0000_0002, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    component.advance_frame(32, &mut world).unwrap();
    assert!(!component.snapshot().unwrap().instances[&1].states[&0].active);
}

#[test]
fn a_computed_target_eye_reads_the_explicit_point_through_the_vm() {
    let eye = [1.0, 3.125, 5.0];
    let mut target = body(ENEMY, 1, [10.0, 20.0, 30.0]);
    target.eye_position = Some(eye);
    let mut world = Bodies(vec![target]);
    let site = Site {
        entity: SEARCHER,
        instance: 1,
        graph: 42,
        node: None,
    };
    assert_eq!(world.eye(site, ENEMY), None);
    assert_eq!(world.entity_eye_position(site, ENEMY), Some(eye));
    assert_eq!(world.entity_eye_position(site, SECOND_ENEMY), None);
    let fixture = graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntryGameMessage",
                None,
                json!({
                    "m_gameMessage":{"m_gameMessage":"0x0240000000001234"},
                    "m_outPlug":plug(&[(1,"m_inPlug")], &[]),
                }),
            ),
            node(
                1,
                "STUStatescriptActionSetVar",
                None,
                json!({
                    "m_out_Var":var(100,true),
                    "m_value":{"$":"STU_21A13145","m_entity":var(92,true)},
                }),
            ),
        ],
        json!([]),
        json!([0]),
    );
    let mut component = Component::start(
        Arc::new(store(vec![fixture])),
        SEARCHER,
        Variables::from([(92, Value::Entity(ENEMY))]),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component
        .queue_message(1, 0x0240_0000_0000_1234, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    let snapshot = component.snapshot().unwrap();
    assert_eq!(snapshot.variables[&100], Value::Vector(eye));
    assert!(snapshot.initialization_complete());
    let moved_eye = [2.0, 4.25, 6.0];
    world.0[0].eye_position = Some(moved_eye);
    component
        .queue_message(1, 0x0240_0000_0000_1234, Variables::new())
        .unwrap();
    component.run_now(&mut world).unwrap();
    assert_eq!(
        component.snapshot().unwrap().variables[&100],
        Value::Vector(moved_eye)
    );
    world.0[0].eye_position = None;
    assert_eq!(world.entity_eye_position(site, ENEMY), None);
    world.0[0].entity = SEARCHER;
    world.0[0].eye_position = Some(eye);
    assert_eq!(world.entity_eye_position(site, SEARCHER), None);
}

/// D.Va's `026A` st11 and st7, RIP-Tire's `0232` st24 and st23 and
/// Duplicate's `19EB` st1 and st3 name the controller and the created body
/// #38: the view target, and inside it the control. Echo's alone makes the
/// copy the player's primary body.
#[test]
fn form_graph_possession_holds_and_releases_the_same_controller() {
    const CONTROLLER: u32 = 0xa000_0100;
    const BODY: u32 = 0xa000_0101;
    const CREATED: u32 = 0xa000_0102;
    let possessor = json!({"$":"STU_DB742151","m_entity":{"$":"STU_B5A0CAF0"}});
    for (index, controller, primary) in [
        (0x026a, possessor.clone(), false),
        (0x0232, possessor, false),
        (0x19eb, var(9737, true), true),
    ] {
        let graphs = Arc::new(store(vec![graph(
            index,
            vec![
                entry(&[(1, "m_beginPlug")]),
                node(
                    1,
                    "STU_CA861E44",
                    Some(0),
                    json!({
                        "m_F3E612FD":controller.clone(),
                        "m_C98661CF":var(38, true),
                        "m_ABB82E7C":i32::from(primary),
                        "m_subgraphPlug":plug(&[(2, "m_beginPlug")], &[1]),
                    }),
                ),
                node(
                    2,
                    "STU_5AFB02C7",
                    Some(1),
                    json!({
                        "m_F3E612FD":controller,
                        "m_50D63347":var(38, true),
                    }),
                ),
                on_message(3, 1, 1, ABORT_PLUG),
            ],
            json!([1, 2]),
            json!([0, 3]),
        )]));
        let mut world = PlayerWorld::new(Arc::clone(&graphs), CONTROLLER, BODY, 0, 0, 0);
        let mut component = Component::start(
            graphs,
            BODY,
            Variables::from([
                (38, Value::Entity(CREATED)),
                (9737, Value::Entity(CONTROLLER)),
            ]),
            vec![Root::new(1, index)],
            100,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        let change = |node, request| PossessionChange {
            site: Site {
                entity: BODY,
                instance: 1,
                graph: index,
                node: Some(node),
            },
            controller: CONTROLLER,
            request,
        };
        assert_eq!(
            world.take_possession_changes(),
            [
                change(
                    1,
                    PossessionRequest::View {
                        body: CREATED,
                        primary,
                    }
                ),
                change(2, PossessionRequest::Control(CREATED)),
            ],
            "{index:X}"
        );
        component.advance_frame(101, &mut world).unwrap();
        assert!(
            world.take_possession_changes().is_empty(),
            "{index:X}: hold repeats"
        );
        // Ending must release the originally held controller, even if the
        // authored config's entity variable has since changed.
        component
            .set_entity_variable(9737, Value::Entity(0xa000_0103), &mut world)
            .unwrap();
        component.run_now(&mut world).unwrap();
        message(&mut component, 1, &mut world);
        assert_eq!(
            world.take_possession_changes(),
            [
                change(2, PossessionRequest::Release),
                change(1, PossessionRequest::Release),
            ],
            "{index:X}: the inner hold first"
        );
        let snapshot = component.snapshot().unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot.assumptions.is_empty(),
            "{:?}",
            snapshot.assumptions
        );
    }
}
