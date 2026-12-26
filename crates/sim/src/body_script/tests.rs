use super::*;
use crate::instance::TOURNAMENT_QUANTA;
use lucy_physics::mover::{
    modifiers::{JUMP_INTENT, Operation},
    sample_movement_flags,
};
use lucy_physics::{
    collision::index::TriangleIndex, contact::world::ContactWorld, mover::settings::MoverSettings,
};
use lucy_script::expr::BodyPossession;
use lucy_script::{
    target_tags::TargetTagLists,
    vm::{Site, TargetTagEffect, World},
    wire::Value,
};
use lucy_wire::entity::ComponentValue::U32Array;

#[test]
fn player_natives_follow_the_verified_owner_and_override_shapes() {
    use lucy_script::expr::EvalError;
    use serde_json::json;

    let spawn = fixture_body_factory().1;
    let mut runtime = fixture_hitscan_factory(20.0).start(spawn).unwrap();
    let evaluate = |body: &mut PlayerBodyRuntime, config: &Json| {
        body.component
            .evaluate_state_config(1, 0, config, &mut body.world)
    };
    let owner = json!({"$":"STU_B5A0CAF0","m_EE729DCB":0});
    let size = json!({"$":"STU_FDBB0B67","m_entity":owner});
    assert_eq!(evaluate(&mut runtime, &size), Ok(Value::Float(1.0)));
    for (value, supported) in [
        (Value::Integer(1), true),
        (Value::Float(1.0), true),
        (Value::Bool(true), false),
        (Value::Float(1.25), false),
        (Value::Null, true),
    ] {
        runtime
            .component
            .set_entity_variable(31_210, value, &mut runtime.world)
            .unwrap();
        assert_eq!(
            evaluate(&mut runtime, &size),
            if supported {
                Ok(Value::Float(1.0))
            } else {
                Err(EvalError::UnsupportedConfig("STU_FDBB0B67".into()))
            }
        );
    }
    let dynamic = json!({"$":"STUConfigVarDynamic","m_identifier":400,"m_60DB8F99":true});
    let dynamic_size = json!({"$":"STU_FDBB0B67","m_entity":dynamic});
    for (entity, supported) in [(spawn.entity, true), (spawn.entity + 1, false), (0, false)] {
        runtime
            .component
            .set_entity_variable(400, Value::Entity(entity), &mut runtime.world)
            .unwrap();
        assert_eq!(
            evaluate(&mut runtime, &dynamic_size).ok(),
            supported.then_some(Value::Float(1.0))
        );
    }

    // The body's controller (`STU_DB742151`) is the player's, which is no AI
    // (no component 92): the volleys deal the player's damage.
    let controller = json!({"$":"STU_DB742151","m_entity":owner,"m_EE729DCB":0});
    assert_eq!(
        evaluate(&mut runtime, &controller),
        Ok(Value::Entity(spawn.controller))
    );
    let path = json!({"$":"STU_D3EB8D87","m_00903303":controller,"m_EE729DCB":0});
    assert_eq!(evaluate(&mut runtime, &path), Ok(Value::Bool(false)));
    // Variable 400 holds no entity now: it has no controller, so no AI.
    let other_path =
        json!({"$":"STU_D3EB8D87","m_00903303":{"$":"STU_DB742151","m_entity":dynamic}});
    assert_eq!(evaluate(&mut runtime, &other_path), Ok(Value::Bool(false)));
    // IsTutorial (CE8580): whether the mode is the Tutorial
    // (leafall903/ORPHEUS, commit c239a84; Python answered null).
    let branch = json!({"$":"STU_A77AC2AC","m_EE729DCB":0});
    assert_eq!(evaluate(&mut runtime, &branch), Ok(Value::Bool(false)));
    runtime.world.mode = lucy_content::maps::TUTORIAL_MODE;
    assert_eq!(evaluate(&mut runtime, &branch), Ok(Value::Bool(true)));

    // The velocity follows the mover on a tick that keeps the last movement
    // record too; the feet are Cassidy's as his Roll began (F6272,
    // RollMovement.md), whose height the server took for his speed.
    let owner = json!({"$":"STU_B5A0CAF0"});
    let velocity = json!({"$":"STU_309B0570","m_entity":owner});
    let position = json!({"$":"STU_8CBDD81C","m_entity":owner});
    let pose = Movement {
        position: [55.166_992_187_5, 0.584_960_937_5, 18.678_710_937_5],
        ..Movement::default()
    };
    runtime.placed(pose).unwrap();
    assert_eq!(
        evaluate(&mut runtime, &velocity),
        Ok(Value::Vector([0.0; 3]))
    );
    assert_eq!(
        evaluate(&mut runtime, &position),
        Ok(Value::Vector(pose.position))
    );
    runtime.positioned(pose, [1.0, -2.0, 3.0], None, false);
    assert_eq!(
        evaluate(&mut runtime, &velocity),
        Ok(Value::Vector([1.0, -2.0, 3.0]))
    );
    assert_eq!(runtime.world.movement.velocity, [0.0; 3]);
}

#[test]
fn target_tag_effects_restore_authored_tags_and_remaining_grants() {
    let (mut factory, spawn) = fixture_body_factory();
    let authored = 0x0d60_0000_0000_0042;
    let tag = 0x0d60_0000_0000_0422;
    factory.target_tags = Some(BTreeSet::from([authored]));
    let world = &mut factory.start(spawn).unwrap().world;
    let site = Site {
        entity: spawn.entity,
        instance: 1,
        graph: 42,
        node: Some(1),
    };
    let read = |world: &PlayerWorld, tag| world.has_target_tag(site, spawn.entity, tag);
    let grant = TargetTagEffect {
        entity: spawn.entity,
        tag,
        present: true,
    };
    let suppress = TargetTagEffect {
        present: false,
        ..grant
    };
    let mask_authored = TargetTagEffect {
        tag: authored,
        ..suppress
    };

    // What component 76 carries after each change: the tags added, then
    // the tags suppressed (the client drops a suppressed tag); none while
    // no tag came or went.
    let lists = |added: &[u64], suppressed: &[u64]| {
        Some(TargetTagLists {
            added: added.to_vec(),
            suppressed: suppressed.to_vec(),
        })
    };

    assert_eq!(read(world, authored), Some(true));
    assert_eq!(world.take_target_tag_change(), None);
    assert!(world.set_target_tag_effect(site, mask_authored, true));
    assert_eq!(read(world, authored), Some(false));
    assert_eq!(world.take_target_tag_change(), lists(&[], &[authored]));
    assert!(world.set_target_tag_effect(site, mask_authored, false));
    assert_eq!(read(world, authored), Some(true));
    assert_eq!(world.take_target_tag_change(), lists(&[], &[]));

    assert_eq!(read(world, tag), Some(false));
    for _ in 0..2 {
        assert!(world.set_target_tag_effect(site, grant, true));
    }
    assert_eq!(read(world, tag), Some(true));
    assert_eq!(world.take_target_tag_change(), lists(&[tag], &[]));
    for _ in 0..2 {
        assert!(world.set_target_tag_effect(site, suppress, true));
    }
    assert_eq!(read(world, tag), Some(false));
    let both = world.take_target_tag_change();
    assert_eq!(both, lists(&[tag], &[tag]));
    assert_eq!(
        target_tags_component(&both.unwrap()).fields,
        [Some(U32Array(vec![0x422])), Some(U32Array(vec![0x422]))]
    );
    assert!(!world.set_target_tag_effect(site, grant, true));
    assert!(world.set_target_tag_effect(site, grant, false));
    assert!(world.set_target_tag_effect(site, suppress, false));
    assert_eq!(read(world, tag), Some(false));
    assert_eq!(world.take_target_tag_change(), None);
    assert!(world.set_target_tag_effect(site, suppress, false));
    assert_eq!(read(world, tag), Some(true));
    assert_eq!(world.take_target_tag_change(), lists(&[tag], &[]));
    assert!(world.set_target_tag_effect(site, grant, false));
    assert_eq!(read(world, tag), Some(false));
    assert!(!world.set_target_tag_effect(site, grant, false));
    assert_eq!(world.take_target_tag_change(), lists(&[], &[]));
}

#[test]
fn target_tag_effects_keep_unknown_tags_and_replacement_independent() {
    let (factory, spawn) = fixture_body_factory();
    let tag = 0x0d60_0000_0000_0422;
    let site = Site {
        entity: spawn.entity,
        instance: 1,
        graph: 42,
        node: Some(1),
    };
    let read = |world: &PlayerWorld| world.has_target_tag(site, spawn.entity, tag);
    let effect = TargetTagEffect {
        entity: spawn.entity,
        tag,
        present: true,
    };
    let mut runtime = factory.start(spawn).unwrap();
    assert_eq!(read(&runtime.world), None);
    let foreign = TargetTagEffect {
        entity: spawn.controller,
        ..effect
    };
    assert!(!runtime.world.set_target_tag_effect(site, foreign, true));
    assert!(runtime.world.set_target_tag_effect(site, effect, true));
    assert_eq!(read(&runtime.world), Some(true));
    assert_eq!(
        runtime.world.has_target_tag(site, spawn.entity, tag + 1),
        None
    );

    let replacement = factory
        .start(OwnerBodySpawn {
            frame: spawn.frame + 1,
            ..spawn
        })
        .unwrap();
    assert_eq!(read(&replacement.world), None);
    assert!(runtime.world.set_target_tag_effect(site, effect, false));
    assert_eq!(read(&runtime.world), None);
}

#[test]
fn health_queries_read_the_authoritative_vitals() {
    use lucy_script::expr::EvalError;
    use serde_json::json;

    let spawn = fixture_body_factory().1;
    let mut runtime = fixture_hitscan_factory(20.0).start(spawn).unwrap();
    let evaluate = |body: &mut PlayerBodyRuntime, config: &Json| {
        body.component
            .evaluate_state_config(1, 0, config, &mut body.world)
    };
    let owner = json!({"$": "STU_B5A0CAF0"});
    let current = json!({"$": "STU_32E6E4D8", "m_entity": owner});
    let maximum = json!({"$": "STU_7D7D2470", "m_entity": owner});
    assert_eq!(evaluate(&mut runtime, &current), Ok(Value::Float(200.0)));
    assert_eq!(evaluate(&mut runtime, &maximum), Ok(Value::Float(200.0)));
    runtime.world.vitals.damage(
        75.0,
        lucy_script::vitals::Death {
            time: 0.0,
            frame: spawn.frame,
            killer: spawn.entity + 1,
        },
    );
    assert_eq!(evaluate(&mut runtime, &current), Ok(Value::Float(125.0)));
    assert_eq!(evaluate(&mut runtime, &maximum), Ok(Value::Float(200.0)));

    let target = json!({"$": "STUConfigVarDynamic", "m_identifier": 400, "m_60DB8F99": true});
    let current = json!({"$": "STU_32E6E4D8", "m_entity": target});
    // Another body's pools are unknown here; no entity reads 0 (D18110,
    // `SceneWorld.native` in leafall903/ORPHEUS, commit c239a84).
    for (entity, expected) in [
        (
            spawn.entity + 1,
            Err(EvalError::UnsupportedConfig("STU_32E6E4D8".into())),
        ),
        (0, Ok(Value::Float(0.0))),
    ] {
        runtime
            .component
            .set_entity_variable(400, Value::Entity(entity), &mut runtime.world)
            .unwrap();
        assert_eq!(evaluate(&mut runtime, &current), expected);
    }
}

#[test]
fn typed_health_queries_read_the_live_distribution_after_damage() {
    use lucy_script::expr::EvalError;
    use serde_json::json;

    let (_, spawn) = fixture_body_factory();
    let mut factory = fixture_hitscan_factory(20.0);
    let mixed = HealthPools {
        health: 200.0,
        armour: 50.0,
        shields: 25.0,
    };
    let evaluate = |body: &mut PlayerBodyRuntime, config: &Json| {
        body.component
            .evaluate_state_config(1, 0, config, &mut body.world)
    };
    let query = |class, kind| {
        json!({
            "$":class, "m_entity":{"$":"STU_B5A0CAF0"}, "m_7BE02F89":null,
            "m_7E8B666C":{"$":"STU_297E1A30","m_7E8B666C":kind,"m_EE729DCB":0}
        })
    };
    let current = "STU_783B4CF0";
    let maximum = "STU_68883EAC";
    let unsupported = |class: &str| Err(EvalError::UnsupportedConfig(class.into()));

    let mut unknown = factory.start(spawn).unwrap();
    assert_eq!(
        evaluate(&mut unknown, &query(current, 0)),
        unsupported(current)
    );
    factory.pools = Some(FALLBACK_POOLS);
    let mut single = factory.start(spawn).unwrap();
    let hit = lucy_script::vitals::Death {
        time: 0.0,
        frame: spawn.frame,
        killer: spawn.entity + 1,
    };
    single.world.vitals.damage(75.0, hit);
    for (kind, amount) in [(0, 125.0), (1, 0.0), (2, 0.0)] {
        assert_eq!(
            evaluate(&mut single, &query(current, kind)),
            Ok(Value::Float(amount))
        );
    }

    factory.pools = Some(mixed);
    for id in [253, 1732, 1737] {
        factory.variables.insert(id, Value::Float(mixed.total()));
    }
    let mut body = factory.start(spawn).unwrap();
    for (kind, amount) in [(0, 200.0), (1, 50.0), (2, 25.0)] {
        // These canonical records' default flags include them in both scopes.
        for class in [current, maximum, "STU_F1C45C59", "STU_005D99E6"] {
            assert_eq!(
                evaluate(&mut body, &query(class, kind)),
                Ok(Value::Float(amount))
            );
        }
    }
    assert!(body.take_health_update().is_none());
    assert_eq!(body.world.vitals.damage(30.0, hit).dealt, 27.5);
    for (kind, amount) in [(0, 200.0), (1, 47.5), (2, 0.0)] {
        assert_eq!(
            evaluate(&mut body, &query(current, kind)),
            Ok(Value::Float(amount))
        );
    }
    assert_eq!(
        evaluate(&mut body, &query(maximum, 2)),
        Ok(Value::Float(25.0))
    );
    assert_eq!(
        body.take_health_update(),
        Some(body.world.vitals.component())
    );
    assert!(body.take_health_update().is_none());
    assert!(body.world.vitals.damage(1000.0, hit).killed);
    for kind in [0, 1, 2] {
        assert_eq!(
            evaluate(&mut body, &query(current, kind)),
            Ok(Value::Float(0.0))
        );
    }
    assert_eq!(
        evaluate(&mut single, &query(current, 3)),
        unsupported(current)
    );
    let mut null_controller = query(current, 0);
    null_controller["m_entity"] = json!({"$":"STU_F76C486C","m_D63CBEC2":{"$":"STU_B5A0CAF0"}});
    // Native C2AC30 writes0 for an invalid/null entity; an unsupported
    // selector remains an error above, and valid unknown bodies are not0.
    assert_eq!(
        evaluate(&mut single, &null_controller),
        Ok(Value::Float(0.0))
    );
}

#[test]
fn entity_relations_resolve_only_the_active_player_pair() {
    use lucy_script::expr::EvalError;
    use serde_json::json;

    let (_, mut spawn) = fixture_body_factory();
    let factory = fixture_hitscan_factory(20.0);
    spawn.controller = 0xa012_3400;
    let replacement = OwnerBodySpawn {
        entity: 0xa012_7856,
        ..spawn
    };
    let mut first = factory.start(spawn).unwrap();
    let mut second = factory.start(replacement).unwrap();
    let target = json!({"$":"STUConfigVarDynamic","m_identifier":400,"m_60DB8F99":true});
    // The client's `STU_F76C486C` is component 72's owner (a projectile's),
    // none for a body or a controller; `STU_DB742151` is the entity itself
    // if it has component 44 (the controller), else its possessor
    // (KillFeed.md, "Client tools pass (2026-11-16)").
    let owner = json!({"$":"STU_F76C486C","m_D63CBEC2":target,"m_EE729DCB":0});
    let controller = json!({"$":"STU_DB742151","m_entity":target,"m_EE729DCB":0});
    let possessor = json!({"$":"STU_F7262B36","m_801B298F":target});
    let body = json!({"$":"STU_0AC15F78","m_entity":target});
    let invalid_owner = json!({"$":"STU_F76C486C","m_D63CBEC2":target,"m_EE729DCB":1});
    let evaluate = |runtime: &mut PlayerBodyRuntime, config: &Json, target: Value| {
        runtime
            .component
            .set_entity_variable(400, target, &mut runtime.world)
            .unwrap();
        runtime
            .component
            .evaluate_state_config(1, 0, config, &mut runtime.world)
    };
    let unsupported_owner = || Err(EvalError::UnsupportedConfig("STU_F76C486C".into()));
    let unsupported_controller = || Err(EvalError::UnsupportedConfig("STU_DB742151".into()));
    assert_eq!(
        evaluate(&mut first, &controller, Value::Entity(spawn.entity)),
        Ok(Value::Entity(spawn.controller))
    );
    assert_eq!(
        evaluate(&mut first, &possessor, Value::Entity(spawn.entity)),
        Ok(Value::Entity(spawn.controller))
    );
    assert_eq!(
        evaluate(&mut first, &body, Value::Entity(spawn.controller)),
        Ok(Value::Entity(spawn.entity))
    );
    assert_eq!(
        evaluate(&mut second, &body, Value::Entity(spawn.controller)),
        Ok(Value::Entity(replacement.entity))
    );
    for entity in [replacement.entity, spawn.controller] {
        assert_eq!(
            evaluate(&mut second, &controller, Value::Entity(entity)),
            Ok(Value::Entity(spawn.controller))
        );
        assert_eq!(
            evaluate(&mut second, &owner, Value::Entity(entity)),
            Ok(Value::Entity(0))
        );
    }
    assert_eq!(
        evaluate(&mut second, &possessor, Value::Entity(replacement.entity)),
        Ok(Value::Entity(spawn.controller))
    );
    // An entity this world doesn't know is refused; no entity relates to
    // none.
    assert_eq!(
        evaluate(&mut second, &owner, Value::Entity(spawn.entity)),
        unsupported_owner()
    );
    assert_eq!(
        evaluate(&mut second, &controller, Value::Entity(spawn.entity)),
        unsupported_controller()
    );
    for config in [&owner, &controller] {
        assert_eq!(
            evaluate(&mut second, config, Value::Entity(0)),
            Ok(Value::Entity(0))
        );
    }
    // A body has no component 44: it possesses none.
    assert_eq!(
        evaluate(&mut second, &body, Value::Entity(replacement.entity)),
        Ok(Value::Entity(0))
    );
    assert_eq!(
        evaluate(&mut second, &possessor, Value::Entity(spawn.entity)),
        Err(EvalError::UnsupportedConfig("STU_F7262B36".into()))
    );
    // An integer is no entity: `ScriptValue_GetEntity` (0x7FF789E74C20)
    // gives the invalid id for it, which relates to none.
    assert_eq!(
        evaluate(
            &mut second,
            &body,
            Value::Integer(i64::from(spawn.controller))
        ),
        Ok(Value::Entity(0))
    );
    assert_eq!(
        evaluate(
            &mut second,
            &invalid_owner,
            Value::Entity(replacement.entity)
        ),
        unsupported_owner()
    );
}

#[test]
fn verified_body_starts_fresh_instances_and_advances_only_its_own_retail_clock() {
    let (factory, spawn) = fixture_body_factory();
    assert!(
        factory
            .start(OwnerBodySpawn {
                quanta: TOURNAMENT_QUANTA,
                ..spawn
            })
            .is_err()
    );
    let mut first = factory.start(spawn).unwrap();
    let second = factory
        .start(OwnerBodySpawn {
            entity: spawn.entity + 1,
            ..spawn
        })
        .unwrap();
    let snapshot = first.snapshot().unwrap();
    assert_eq!(
        snapshot.instances.keys().copied().collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(snapshot.instances[&3].variables[&28], Value::Integer(1));
    assert_eq!(snapshot.variables[&1732], Value::Float(200.0));
    assert_eq!(
        first.movement_modifiers().map(MovementModifiers::is_empty),
        Some(true)
    );
    assert_eq!(first.world.position(spawn.entity), spawn.pose.position);
    assert_eq!(first.world.movement, spawn.pose);
    let [x, y, z] = spawn.pose.position;
    assert_eq!(
        first.eye_position(),
        Some([x, y + factory.combat.eyes.standing, z])
    );
    assert_eq!(second.snapshot().unwrap().entity, spawn.entity + 1);

    let site = Site {
        entity: spawn.entity,
        instance: 1,
        graph: 42,
        node: None,
    };
    assert_eq!(first.world.movement_sample(site), Some(2));
    assert_eq!(second.world.movement_sample(site), None);
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let command = Command {
        frame: 101,
        right: -63,
        forward: 64,
        ..Command::default()
    };
    mover
        .step(
            &TriangleIndex::new([]).unwrap(),
            command,
            0.016,
            |mover, command| first.advance(command, mover, BodyStep::Posed).unwrap(),
        )
        .unwrap();
    assert_eq!(first.world.position(spawn.entity), mover.pose().position);
    let posed = mover.pose();
    let sample = sample_movement_flags(&posed).expect("a regular posed movement record");
    assert_eq!(first.world.movement, posed);
    assert_eq!(first.world.movement_sample(site), Some(sample));
    let [x, y, z] = posed.position;
    assert_eq!(
        first.eye_position(),
        Some([x, y + factory.combat.eyes.height(mover.crouched()), z])
    );
    assert_eq!(first.component.now_ms(), 102 * FRAME_MS - 1);
    assert_eq!(second.component.now_ms(), 101 * FRAME_MS - 1);
    let gap = Command {
        frame: 104,
        ..command
    };
    assert!(first.advance(gap, &mover, BodyStep::Posed).is_err());
    assert_eq!(first.component.now_ms(), 102 * FRAME_MS - 1);
    let unposed_mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [4.0, 5.0, 6.0],
        0,
        0x18,
    )
    .unwrap();
    first
        .advance(
            Command {
                frame: 102,
                ..Command::default()
            },
            &unposed_mover,
            BodyStep::UnposedBoundary,
        )
        .unwrap();
    assert_eq!(first.world.movement, posed);
    // Timer-only advances retain the pose sample, not a stale native parent.
    first.world.movement.parent = Some(lucy_wire::entity::MovementParent {
        entity: 0x8000_0001,
        node: 0,
    });
    first
        .advance(
            Command {
                frame: 200,
                ..Command::default()
            },
            &unposed_mover,
            BodyStep::UnposedTimer,
        )
        .unwrap();
    assert_eq!(first.world.movement, posed);
    first
        .advance(
            Command {
                frame: 201,
                ..Command::default()
            },
            &mover,
            BodyStep::UnposedBoundary,
        )
        .unwrap();
    assert_eq!(first.world.throttles, [0, 0]);
    assert_eq!(first.component.now_ms(), 202 * FRAME_MS - 1);
    first.world.eye_height = None;
    assert_eq!(first.eye_position(), None);
}

/// Possession changes native services, not the identity or initialization
/// of the running component. The pilot's separate mode root stays alive.
#[test]
fn adopting_an_actor_retains_its_live_instances_variables_and_health() {
    use crate::spawned::SpawnedEntities;
    use lucy_script::{player::EntityChange, vm::EntityCreation};
    use serde_json::json;

    const PILOT: u64 = 0x0400_0000_0000_040a;
    const NATIVE: u64 = 0x0400_0000_0000_0407;
    const COPIED: u64 = 0x0400_0000_0000_0408;
    const COPIED_HERO: u64 = 0x02e0_0000_0000_0003;
    let (mut pilot_factory, spawn) = fixture_body_factory();
    let hero = Hero {
        guid: SOLDIER,
        name: "Transfer fixture".into(),
        role: "Tank".into(),
        body: PILOT,
    };
    let graph = json!({
        "index":42,"items":3,"nodes":[
            {"pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
             "state":null,"client_only":false,"server_only":false,
             "fields":{"m_outPlug":{"$":"Plug","links":[[1,"m_inPlug"]],"m_FF3DAF1E":[]}}},
            {"pos":1,"class":"STUStatescriptActionSetVar","uid":1,"rid":1,"remote":-1,
             "state":null,"client_only":false,"server_only":false,
             "fields":{"m_ADEB6E05":true,"m_2BBEEAB8":false,
                 "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":777,"m_60DB8F99":true},
                 "m_value":123,
                 "m_outPlug":{"$":"Plug","links":[[2,"m_inPlug"]],"m_FF3DAF1E":[]}}},
            {"pos":2,"class":"STU_57692020","uid":2,"rid":2,"remote":-1,
             "state":null,"client_only":false,"server_only":false,
             "fields":{"m_ADEB6E05":true,"m_2BBEEAB8":false,
                 "m_gameMessage":{"m_gameMessage":"0x024000000000000A"}}}
        ],
        "states":[],"entries":[0],"remote":[],"sync_vars":[],"containers":{},
        "unknown_nodes":[],"fields":{},
        "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
            "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}
    });
    let mut mode_graph = graph.clone();
    mode_graph["index"] = json!(43);
    mode_graph["entries"] = json!([]);
    let native = json!({"hero":null,"name":"Native","pet":true,
        "graphs":[{"graph":42,"m_75408640":0}],"manager":42,"weapons":[null,42]});
    let mut copied = native.clone();
    copied["hero"] = json!(format!("0x{COPIED_HERO:016X}"));
    let bundle = json!({
        "version":1,"missing":[],"graphs":[graph,mode_graph],
        "bodies":{format!("0x{PILOT:016X}"): {
            "hero":format!("0x{SOLDIER:016X}"),"name":"Pilot",
            "graphs":[{"graph":42,"m_75408640":0}],"manager":42,"weapons":[null,42]}},
        "entities":{format!("0x{NATIVE:016X}"):native, format!("0x{COPIED:016X}"):copied}
    });
    let graphs = Arc::new(GraphStore::from_json(&serde_json::to_vec(&bundle).unwrap()).unwrap());
    pilot_factory.graphs = Arc::clone(&graphs);
    pilot_factory.definition = PILOT;
    pilot_factory.mode_body.scripts = BTreeMap::from([(0, 43)]);
    let mut pilot = pilot_factory.start(spawn).unwrap();
    let pilot_revision = pilot.snapshot().unwrap().revision();
    let pilot_clock = pilot.component.now_ms();
    assert_eq!(pilot.snapshot().unwrap().instances[&4].graph, 43);

    let entity = spawn.entity + 1;
    let source = Site {
        entity: spawn.entity,
        instance: 2,
        graph: 42,
        node: Some(2),
    };
    let mut actors = SpawnedEntities::new(Arc::clone(&graphs), Arc::default(), 17, 23, 0.75, None);
    actors.change_entities(
        spawn.frame + 7,
        [EntityChange::Create {
            entity,
            source,
            creation: EntityCreation {
                definition: NATIVE,
                position: Some([8.0, 9.0, 10.0]),
                ..EntityCreation::default()
            },
            hero: hero.guid,
            team: 0,
            owner: spawn.controller,
        }],
    );
    // Actor birth drains native outputs to the registry before publishing the actor.
    let (messages, ended) = actors.take_messages();
    assert_eq!(messages.len(), 3, "one entry action per original root");
    assert!(ended.is_empty());
    let mut actor = actors.take_actor(entity).unwrap();
    assert!(
        actors.take_actor(entity).is_none(),
        "an actor can only transfer once"
    );
    assert!(
        actor.world.take_messages().is_empty(),
        "birth messages were already collected"
    );
    actor.world.vitals = Vitals::new(400.0, 200.0, 0.0);
    let damage = actor.world.vitals.damage(
        75.0,
        lucy_script::vitals::Death {
            time: 0.0,
            frame: spawn.frame + 7,
            killer: spawn.entity,
        },
    );
    // Armor reduces incoming 75 to max(75 - 5, 75 / 2) = 70.
    assert_eq!(damage.dealt, 70.0);
    actor.world.eye_offset = -0.25;
    actor.world.speed_scale = Some(0.75);
    actor.world.team_sizes = vec![(0, 6), (1, 6)];
    let factory = PlayerBodyFactory::prepare_definition(
        Arc::clone(&graphs),
        Arc::clone(&pilot_factory.codecs),
        100,
        200,
        &hero,
        NATIVE,
        Some(FALLBACK_POOLS),
        false,
        BodyCombat {
            eyes: lucy_content::heroes::Eyes {
                standing: 2.4,
                crouched: 1.8,
            },
            pose: None,
        },
        Unknowns::Refuse,
        None,
        pilot_factory.mode_body.clone(),
        None,
    )
    .unwrap();
    let pose = Movement {
        position: [8.0, 9.0, 10.0],
        yaw: 12_345,
        flags: 2,
        ..Movement::default()
    };
    let mut runtime = factory
        .adopt_actor(
            OwnerBodySpawn {
                entity,
                pose,
                ..spawn
            },
            actor,
            None,
        )
        .unwrap();
    let snapshot = runtime.snapshot().unwrap();
    assert_eq!(
        snapshot.instances.keys().copied().collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(snapshot.instances[&3].variables[&28], Value::Integer(1));
    assert_eq!(snapshot.variables[&777], Value::Integer(123));
    assert_eq!(
        runtime.component.now_ms(),
        u64::from(spawn.frame + 8) * FRAME_MS - 1
    );
    assert_eq!(
        runtime.frame,
        spawn.frame + 7,
        "use the live clock, not the pilot's spawn"
    );
    assert_eq!(runtime.world.vitals.total(), 600.0 - 70.0);
    assert_eq!(runtime.world.vitals.maximum(), 600.0);
    assert!(
        runtime.take_health_update().is_some(),
        "pending health changes survive"
    );
    assert_eq!(runtime.world.body, Some(NATIVE));
    assert_eq!(runtime.world.eye_height, Some(1.8));
    assert_eq!(runtime.world.eye_offset, -0.25);
    assert_eq!(runtime.world.movement, pose);
    assert_eq!(runtime.world.speed_scale, Some(0.75));
    assert_eq!((runtime.world.mode, runtime.world.ruleset), (17, 23));
    assert_eq!(runtime.world.mode_random, Some(0.75));
    assert_eq!(runtime.world.actor_owner, Some(spawn.controller));
    assert_eq!(runtime.world.team_sizes, [(0, 6), (1, 6)]);
    assert!(
        runtime.world.take_messages().is_empty(),
        "adoption must not repeat entry actions"
    );
    runtime
        .set_entity_variables(&Variables::from([(777, Value::Integer(456))]))
        .unwrap();
    assert_eq!(
        runtime.snapshot().unwrap().variables[&777],
        Value::Integer(456)
    );
    assert_eq!(pilot.snapshot().unwrap().revision(), pilot_revision);
    assert_eq!(pilot.component.now_ms(), pilot_clock);
    assert_eq!(pilot.snapshot().unwrap().instances[&4].graph, 43);
    assert_eq!(pilot.world.vitals.total(), 200.0);
    assert_eq!(pilot.world.take_messages().len(), 3);
    let copied_entity = entity + 1;
    actors.change_entities(
        spawn.frame + 9,
        [EntityChange::Create {
            entity: copied_entity,
            source,
            creation: EntityCreation {
                definition: COPIED,
                ..EntityCreation::default()
            },
            hero: hero.guid,
            team: 0,
            owner: spawn.controller,
        }],
    );
    let (messages, ended) = actors.take_messages();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.sender)
            .collect::<Vec<_>>(),
        vec![copied_entity; 3],
        "the copied body's three birth outputs were already collected"
    );
    assert!(ended.is_empty());
    let copied_actor = actors.take_actor(copied_entity).unwrap();
    let copied_factory = PlayerBodyFactory::prepare_definition(
        graphs,
        Arc::clone(&pilot_factory.codecs),
        100,
        200,
        &hero,
        COPIED,
        None,
        false,
        BodyCombat {
            eyes: lucy_content::heroes::Eyes {
                standing: 1.4,
                crouched: 1.0,
            },
            pose: None,
        },
        Unknowns::Refuse,
        None,
        ModeBody::default(),
        None,
    )
    .unwrap();
    let mut copied_runtime = copied_factory
        .adopt_actor(
            OwnerBodySpawn {
                entity: copied_entity,
                frame: spawn.frame + 12,
                ..spawn
            },
            copied_actor,
            None,
        )
        .unwrap();
    assert_eq!(
        runtime.world.hero, hero.guid,
        "native None inherits its source hero"
    );
    assert_eq!(
        copied_runtime.world.hero, COPIED_HERO,
        "an explicit copied hero wins"
    );
    assert_eq!(copied_runtime.world.body, Some(COPIED));
    assert_eq!(copied_runtime.world.eye_height, Some(1.4));
    assert_eq!(
        copied_runtime.frame,
        spawn.frame + 12,
        "catch up to the owner's clock"
    );
    assert_eq!(
        copied_runtime.component.now_ms(),
        u64::from(spawn.frame + 13) * FRAME_MS - 1
    );
    assert!(
        copied_runtime.world.take_messages().is_empty(),
        "catch-up must not repeat the three birth outputs collected by the registry"
    );
}

#[test]
fn hero_form_adoption_adds_its_mode_root_without_restarting_the_actor() {
    use crate::spawned::SpawnedEntities;
    use lucy_script::{player::EntityChange, vm::EntityCreation};
    use serde_json::json;

    const BODY: u64 = 0x0400_0000_0000_0407;
    let physical = json!({
        "index":42,"items":2,"nodes":[
            {"pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
             "state":null,"client_only":false,"server_only":false,
             "fields":{"m_outPlug":{"$":"Plug","links":[[1,"m_inPlug"]],"m_FF3DAF1E":[]}}},
            {"pos":1,"class":"STUStatescriptActionSetVar","uid":1,"rid":1,"remote":-1,
             "state":null,"client_only":false,"server_only":false,
             "fields":{"m_ADEB6E05":true,"m_2BBEEAB8":false,
                 "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":777,"m_60DB8F99":true},
                 "m_value":123,"m_outPlug":{"$":"Plug","links":[],"m_FF3DAF1E":[]}}}
        ],"states":[],"entries":[0],"remote":[],"sync_vars":[],"containers":{},
        "unknown_nodes":[],"fields":{},"header":{"m_nodesBitCount":4,"m_statesBitCount":4,
            "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}
    });
    let mut mode = physical.clone();
    mode["index"] = json!(43);
    mode["entries"] = json!([]);
    for hero_body in [false, true] {
        let bundle = json!({
            "version":1,"missing":[],"graphs":[physical.clone(),mode.clone()],"bodies":{},
            "entities":{format!("0x{BODY:016X}"): {
                "hero":null,"hero_body":hero_body,"name":"Role fixture",
                "graphs":[{"graph":42,"m_75408640":0}],"manager":null,"weapons":[]}}
        });
        let graphs =
            Arc::new(GraphStore::from_json(&serde_json::to_vec(&bundle).unwrap()).unwrap());
        let (template, spawn) = fixture_body_factory();
        let entity = spawn.entity + 1;
        let actor_frame = spawn.frame + 7;
        let mut actors =
            SpawnedEntities::new(Arc::clone(&graphs), Arc::default(), 17, 23, 0.75, None);
        actors.change_entities(
            actor_frame,
            [EntityChange::Create {
                entity,
                source: Site {
                    entity: spawn.entity,
                    instance: 1,
                    graph: 42,
                    node: Some(1),
                },
                creation: EntityCreation {
                    definition: BODY,
                    ..EntityCreation::default()
                },
                hero: SOLDIER,
                team: 0,
                owner: spawn.controller,
            }],
        );
        let mut actor = actors.take_actor(entity).unwrap();
        actor.world.vitals = Vitals::new(600.0, 0.0, 0.0);
        actor.world.vitals.damage(
            70.0,
            lucy_script::vitals::Death {
                time: 0.0,
                frame: actor_frame,
                killer: spawn.entity,
            },
        );
        let hero = Hero {
            guid: SOLDIER,
            name: "Role fixture".into(),
            role: "Tank".into(),
            body: BODY,
        };
        let factory = PlayerBodyFactory::prepare_definition(
            graphs,
            Arc::clone(&template.codecs),
            17,
            23,
            &hero,
            BODY,
            None,
            false,
            BodyCombat {
                eyes: lucy_content::heroes::Eyes {
                    standing: 2.4,
                    crouched: 1.8,
                },
                pose: None,
            },
            Unknowns::Refuse,
            None,
            ModeBody {
                scripts: BTreeMap::from([(0, 43)]),
                respawn_seconds: Some(3),
                team_sizes: vec![(0, 6), (1, 6)],
            },
            None,
        )
        .unwrap();
        let mut runtime = factory
            .adopt_actor(
                OwnerBodySpawn {
                    entity,
                    frame: actor_frame,
                    ..spawn
                },
                actor,
                None,
            )
            .unwrap();
        for frame in actor_frame..=actor_frame + 2 {
            let snapshot = runtime.snapshot().unwrap();
            assert_eq!(
                snapshot
                    .instances
                    .values()
                    .filter(|instance| instance.graph == 42)
                    .count(),
                1
            );
            assert_eq!(
                snapshot
                    .instances
                    .values()
                    .filter(|instance| instance.graph == 43)
                    .count(),
                if hero_body { 1 } else { 0 }
            );
            assert_eq!(snapshot.variables[&777], Value::Integer(123));
            assert_eq!(runtime.world.vitals.total(), 530.0);
            assert_eq!(runtime.world.vitals.maximum(), 600.0);
            assert!(!runtime.respawn_counter);
            assert!(!runtime.counts_respawn);
            runtime
                .component
                .advance_frame(frame + 1, &mut runtime.world)
                .unwrap();
        }
    }
}

#[test]
#[ignore = "requires an Overwatch 1.74 install"]
fn graph_created_mechs_seed_native_ultimate_inputs_before_their_0b8b_root() {
    use crate::spawned::SpawnedEntities;
    use lucy_script::ultimate::{COMBAT_GENERATION, PASSIVE_GENERATION, ULTIMATE_GENERATION};
    use lucy_script::{player::EntityChange, vm::EntityCreation};

    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    const MECH: u64 = 0x0400_0000_0000_0407;
    const DVA: u64 = 0x02e0_0000_0000_007a;
    const ENTITY: u32 = 0x8f00_0042;
    assert!(graphs.entity_body(MECH).unwrap().hero_body);
    let mut actors = SpawnedEntities::new(
        Arc::clone(&graphs),
        Arc::default(),
        PRACTICE_RANGE_MODE,
        0,
        0.75,
        None,
    );
    actors.change_entities(
        1000,
        [EntityChange::Create {
            entity: ENTITY,
            source: Site {
                entity: 0xa000_0101,
                instance: 1,
                graph: 0x026a,
                node: Some(7),
            },
            creation: EntityCreation {
                definition: MECH,
                ..EntityCreation::default()
            },
            hero: DVA,
            team: 0,
            owner: 0xa000_0100,
        }],
    );
    let actor = actors
        .take_actor(ENTITY)
        .expect("the actual mech roots start");
    let (component, _) = actor.into_parts();
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot
            .instances
            .values()
            .any(|instance| instance.graph == 0x0b8b)
    );
    for key in [ULTIMATE_GENERATION, PASSIVE_GENERATION, COMBAT_GENERATION] {
        let expected = graphs
            .ruleset_value(key, DVA, PRACTICE_RANGE_MODE, 0)
            .expect("the installed hero ruleset defines ultimate generation");
        assert_eq!(
            snapshot.variables.get(&key),
            Some(&expected),
            "native variable{key}"
        );
    }
}

#[test]
fn posed_volley_keeps_the_authored_shot_frame_and_drains_unposed_reports() {
    // Factory variables are entity-scoped; the dynamic ally width must be too.
    let mut factory = fixture_volley_factory(
        20,
        false,
        serde_json::json!({
            "m_A17BE89B":2, "m_numShotsPerSecond":9, "m_FEC435C6":180,
            "m_6396149F": {"m_modifyHealth":{"m_amount":20.0}, "m_A872C70E":2, "m_57DAE1B5":0,
                "m_61CD1F5B":{"$":"STUConfigVarDynamic","m_identifier":10601,"m_60DB8F99":true}}
        }),
    );
    factory
        .variables
        .insert(10601, Value::Float(f64::from(0.4_f32)));
    let (_, spawn) = fixture_body_factory();
    let mut runtime = factory.start(spawn).unwrap();
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let fire = Command {
        frame: 101,
        buttons: lucy_wire::commands::FIRE,
        ..Command::default()
    };
    runtime.advance(fire, &mover, BodyStep::Posed).unwrap();
    let command = Command {
        frame: 102,
        yaw: 12,
        pitch: 30,
        ..Command::default()
    };
    let shots = runtime.take_shots(Some(command), &mover);
    let [PosedShot::Hitscan(shot)] = shots.as_slice() else {
        panic!("expected the opening shot")
    };
    assert_eq!(shot.source, spawn.entity);
    assert_eq!(shot.origin, [1.0, 3.55, 3.0]);
    assert_eq!(shot.shot_frame, 101);
    assert_eq!(shot.command, command);
    assert_eq!(
        shot.actor_radii,
        lucy_script::weapons::ActorRadii {
            enemy: 0.0,
            ally: f64::from(0.4_f32)
        }
    );
    // No spread ramp: the shot leaves along the aim.
    assert_eq!(shot.direction, aim_direction(&command));
    assert_eq!(
        (shot.reach, shot.hit.amount, shot.hit.critical),
        (180.0, 20.0, 2.0)
    );
    assert!(runtime.take_shots(Some(command), &mover).is_empty());

    runtime
        .advance(command, &mover, BodyStep::UnposedBoundary)
        .unwrap();
    assert_eq!(
        runtime.snapshot().unwrap().instances[&1].states[&0].kind,
        lucy_script::vm::StateKind::LogicalButton { down: false }
    );
    let timer = Command {
        frame: 107,
        ..Command::default()
    };
    runtime
        .advance(timer, &mover, BodyStep::UnposedTimer)
        .unwrap();
    assert!(runtime.take_shots(None, &mover).is_empty());
    assert!(runtime.take_shots(Some(timer), &mover).is_empty());
}

#[test]
fn fire_record_aim_overrides_view_for_hitscan_and_projectiles() {
    let (_, mut spawn) = fixture_body_factory();
    spawn.slot = 2;
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    for (button, factory) in [
        (lucy_wire::commands::FIRE, fixture_hitscan_factory(20.0)),
        (
            lucy_wire::commands::SECONDARY,
            fixture_projectile_factory(40.0),
        ),
    ] {
        let mut runtime = factory.start(spawn).unwrap();
        let command = Command {
            frame: spawn.frame + 1,
            buttons: button | lucy_wire::commands::SUBFRAME,
            yaw: 16_384,
            click: Some(lucy_wire::commands::Click {
                subframe: 128,
                yaw: 0,
                pitch: 0,
            }),
            ..Command::default()
        };
        runtime.advance(command, &mover, BodyStep::Posed).unwrap();
        let shots = runtime.take_shots(Some(command), &mover);
        let direction = match shots.as_slice() {
            [PosedShot::Hitscan(shot)] => shot.direction,
            [PosedShot::Projectile(shot)] => shot.direction,
            _ => panic!("expected one volley"),
        };
        // A505A0 uses the real-button fire record's angles, not the command's
        // later view: zero yaw/pitch fires along +Z despite a quarter-turn +X.
        assert_eq!(direction, [0.0, 0.0, 1.0]);
    }
}

#[test]
fn secondary_volley_uses_authored_projectile_and_owner_lease() {
    let mut fields = fixture_projectile_fields(40.0);
    // Factory variables are entity-scoped; the dynamic ally width must be too.
    fields["m_6396149F"]["m_61CD1F5B"] =
        serde_json::json!({"$":"STUConfigVarDynamic","m_identifier":10601,"m_60DB8F99":true});
    let mut factory = fixture_volley_factory(29, true, fields);
    factory
        .variables
        .insert(10601, Value::Float(f64::from(0.3_f32)));
    let (_, mut spawn) = fixture_body_factory();
    spawn.slot = 2;
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let fire = Command {
        frame: spawn.frame + 1,
        buttons: lucy_wire::commands::SECONDARY,
        yaw: 16384,
        ..Command::default()
    };
    let mut runtime = factory.start(spawn).unwrap();
    assert_eq!(
        runtime
            .projectile_leases()
            .unwrap()
            .entity(FIXTURE_PROJECTILE_DEFINITION, fire.frame, 0),
        Some(0xa210_0065)
    );
    runtime.advance(fire, &mover, BodyStep::Posed).unwrap();
    let shots = runtime.take_shots(Some(fire), &mover);
    let [PosedShot::Projectile(rocket)] = shots.as_slice() else {
        panic!("expected a predicted rocket");
    };
    assert_eq!(
        (rocket.shot.entity, rocket.shot.frame),
        (spawn.entity, fire.frame)
    );
    assert_eq!((rocket.shot.instance, rocket.shot.raw_state), (1, 1));
    assert_eq!(rocket.origin, [1.0, 3.55, 3.0]);
    assert_eq!(rocket.direction, aim_direction(&fire));
    assert_eq!(
        rocket.ballistics.definition,
        Some(FIXTURE_PROJECTILE_DEFINITION)
    );
    assert_eq!(
        (rocket.ballistics.speed, rocket.ballistics.lifetime),
        (50.0, 2.0)
    );
    assert_eq!(rocket.ballistics.direct.as_ref().unwrap().amount, 40.0);
    assert_eq!(rocket.ballistics.actor_radii.ally, f64::from(0.3_f32));
    assert_eq!(rocket.ballistics.blast.as_ref().unwrap().hit.amount, 80.0);
    assert!(runtime.take_shots(Some(fire), &mover).is_empty());

    let encoder = runtime.encoder();
    let owner = encoder
        .project(runtime.snapshot().unwrap(), View::Owner)
        .unwrap();
    assert_eq!(
        owner.volley_identity(1, 1),
        Some((rocket.shot.activation, rocket.shot.activation_ms))
    );
}

/// combat.py `_shoot`: a projectile volley the owner's client doesn't shoot
/// under a lease (not predicted) flies as a server projectile, with its
/// damage or without (beyond Python: Moira's healing orb, whose entity's
/// graph does its work); an arc, an aim id and a sticky collision config fly
/// leased with the volley's gravity and authored sticky policy; a motion the flight
/// doesn't model flies as if it weren't there; a volley of several
/// projectiles a shot flies one along the aim, leased with as many ids a
/// frame when predicted (up to 7 a shot), else for its damage alone.
#[test]
fn projectile_volleys_fly_leased_for_damage_alone_or_not_at_all() {
    use serde_json::json;

    let (_, spawn) = fixture_body_factory();
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let fire = Command {
        frame: spawn.frame + 1,
        buttons: lucy_wire::commands::SECONDARY,
        ..Command::default()
    };
    let shoot = |fields: Json| {
        let mut runtime = fixture_volley_factory(29, true, fields)
            .start(spawn)
            .unwrap();
        runtime.advance(fire, &mover, BodyStep::Posed).unwrap();
        let mut shots = runtime.take_shots(Some(fire), &mover);
        assert!(shots.len() <= 1);
        shots.pop().map(|shot| match shot {
            PosedShot::Projectile(projectile) => projectile,
            _ => panic!("a projectile volley became another shot"),
        })
    };

    let mut fields = fixture_projectile_fields(40.0);
    fields["m_45271E8C"] = json!(false);
    let unpredicted = shoot(fields.clone()).expect("the damage flies");
    assert!(!unpredicted.leased && unpredicted.server_shown);
    fields["m_D2D11CE9"]["m_modifyHealth"]["m_amount"] = json!(0.0);
    fields["m_6396149F"]["m_modifyHealth"]["m_amount"] = json!(0.0);
    let harmless = shoot(fields).expect("a server projectile flies without damage");
    assert!(harmless.server_shown && !harmless.ballistics.damaging());

    let mut fields = fixture_projectile_fields(5.0);
    fields["m_projectileMotions"] =
        json!([{"$":"STU_E1A5B579","m_599AB8D7":{"$":"STUConfigVarFloat","m_value":30.0}}]);
    fields["m_aimID"] = json!({"$":"STU_91EFD5B1","m_value":null,
        "m_default":{"$":"STUConfigVarInt","m_value":1}});
    fields["m_55E8761C"] = json!({"$":"STU_3A858EF7",
        "m_FAEB0057":true,"m_BE271EB6":true,"m_1A15C84F":true,"m_283B8D7D":true,
        "m_24EAC676":false,"m_F969FA7A":1,"m_BCC78F70":999,
        "m_47999E82":{"$":"STUConfigVarBool","m_value":1}});
    fields["m_5EC1EB38"] = json!({"$":"STU_239B571E",
        "m_22CE7F30":{"$":"STUConfigVarFloat","m_value":0.1}});
    let bomb = shoot(fields).expect("the arc flies");
    assert!(bomb.leased);
    assert_eq!(bomb.ballistics.gravity, 30.0);
    let stick = bomb.ballistics.stick.unwrap();
    assert_eq!((stick.surfaces, stick.body), ([true; 3], true));
    assert!(!stick.pause_lifetime && stick.release_on_dead);
    assert_eq!((stick.lifetime_cap, stick.hold), (1.0, 999.0));
    // C88B50 caps the remaining original age; it does not add a 1s fuse.
    assert_eq!(bomb.ballistics.bound(), 2.0);
    // Its launch lifts the flight, not the direction the record names.
    assert_eq!(bomb.lift, f64::from(0.1f32));
    assert_eq!(bomb.direction, aim_direction(&fire));

    // m_47999E82 alone is a target-death release flag. It enables no
    // body or surface attachment and adds no fixed post-impact lifetime.
    let mut release_only = fixture_projectile_fields(5.0);
    release_only["m_55E8761C"] = json!({"m_47999E82":true});
    let release_only = shoot(release_only).unwrap();
    let stick = release_only.ballistics.stick.unwrap();
    assert_eq!((stick.surfaces, stick.body), ([false; 3], false));
    assert!(stick.release_on_dead);
    assert_eq!(stick.lifetime_cap, 0.0);
    assert_eq!(release_only.ballistics.bound(), 2.0);

    let mut shell = fixture_projectile_fields(50.0);
    let mut child = fixture_projectile_fields(6.6);
    child["m_projectileSpeed"] = json!(80.0);
    child["m_projectileLifetime"] = json!(5.0);
    child["m_numProjectilesPerShot"] = json!(25);
    shell["m_projectileSpeed"] = json!(60.0);
    shell["m_projectileLifetime"] = json!(0.15);
    shell["m_747ECB51"] = json!({
        "$":"STU_DB5FDC79", "m_756187FA":1,
        "m_0E10C877":180.0, "m_774BACB7":180.0, "m_volley":child
    });
    let runtime = fixture_volley_factory(29, true, shell.clone())
        .start(spawn)
        .unwrap();
    let native_entity = runtime
        .projectile_leases()
        .unwrap()
        .entity(FIXTURE_PROJECTILE_DEFINITION, fire.frame, 0)
        .unwrap();
    let shell = shoot(shell).unwrap();
    assert!(shell.leased);
    let (entity, burst) = shell.expiry_volley.unwrap();
    assert_eq!(entity, native_entity);
    assert_eq!(burst.count, 25);
    assert_eq!(burst.ballistics.direct.unwrap().amount, 6.6);
    assert_eq!(burst.ballistics.speed, 80.0);

    let mut fields = fixture_projectile_fields(40.0);
    fields["m_projectileMotions"] = json!([{"$":"STU_7A5DFFF8"}]);
    let wobble = shoot(fields).expect("an unmodelled motion flies");
    assert!(wobble.leased);
    assert_eq!(
        (wobble.ballistics.gravity, wobble.ballistics.stick),
        (0.0, None)
    );
    assert_eq!(wobble.ballistics.unmodelled, ["STU_7A5DFFF8"]);

    let mut fields = fixture_projectile_fields(40.0);
    fields["m_numProjectilesPerShot"] = json!(3);
    let runtime = fixture_volley_factory(29, true, fields.clone())
        .start(spawn)
        .unwrap();
    let leases = runtime.projectile_leases().unwrap();
    assert!(
        leases
            .entity(FIXTURE_PROJECTILE_DEFINITION, fire.frame, 2)
            .is_some()
    );
    assert_eq!(
        leases.entity(FIXTURE_PROJECTILE_DEFINITION, fire.frame, 3),
        None
    );
    let trio = shoot(fields.clone()).expect("a predicted volley of three flies");
    assert!(trio.leased);
    assert_eq!(trio.projectiles, 3);
    assert_eq!(trio.direction, aim_direction(&fire));
    // Without a layout, all three physical indices fly along the aim.
    assert_eq!(trio.pellets, [aim_direction(&fire); 3]);
    // Echo's Tri-Shot layout (one ring of 3 at 0.6 of the spread, here 5°):
    // the grouped launch names the aim, while its three real projectiles
    // fly 3° around it along their own trajectories, as the client does
    // (`weapon_spread::ring_directions`).
    fields["m_5EC1EB38"] = json!({"$":"STU_613BDDB0","m_spread":5,"m_0D30E40C":[
        {"$":"STU_B101467F","m_6425FFB9":0.6,"m_B19BD35D":3}]});
    let ringed = shoot(fields.clone()).expect("a ringed volley of three flies");
    assert!(ringed.leased);
    assert_eq!(ringed.direction, aim_direction(&fire));
    let angle = |pellet: &[f64; 3]| {
        let aim = aim_direction(&fire);
        let across = [
            aim[1] * pellet[2] - aim[2] * pellet[1],
            aim[2] * pellet[0] - aim[0] * pellet[2],
            aim[0] * pellet[1] - aim[1] * pellet[0],
        ];
        let sin = across.iter().map(|part| part * part).sum::<f64>().sqrt();
        let cos: f64 = aim.iter().zip(pellet).map(|(a, b)| a * b).sum();
        sin.atan2(cos).to_degrees()
    };
    assert_eq!(ringed.pellets.len(), 3);
    assert!(
        ringed
            .pellets
            .iter()
            .all(|pellet| (angle(pellet) - 3.0).abs() < 1e-4)
    );
    // Genji's fan (`STU_1145C42E`, 9° wide, turned 90°): along the aim and
    // 4.5° to either side (`weapon_spread::fan_directions`).
    let mut fan = fields.clone();
    fan["m_5EC1EB38"] = json!({"$":"STU_1145C42E","m_spread":9.0,"m_A2A9890A":90});
    let fanned = shoot(fan).expect("a fan of three flies");
    let angles: Vec<_> = fanned
        .pellets
        .iter()
        .map(|pellet| (angle(pellet) * 1e3).round() / 1e3)
        .collect();
    assert_eq!(angles, [4.5, 0.0, 4.5]);
    // More than 7 a shot resolve to shots only (projectiles.py `_sync`);
    // Roadhog's rings lay out 25 pellets around the aim.
    fields["m_numProjectilesPerShot"] = json!(25);
    fields["m_5EC1EB38"]["m_0D30E40C"] = json!([
        {"$":"STU_B101467F","m_6425FFB9":0,"m_B19BD35D":1},
        {"$":"STU_B101467F","m_6425FFB9":0.3,"m_B19BD35D":5},
        {"$":"STU_B101467F","m_6425FFB9":0.6,"m_B19BD35D":10},
        {"$":"STU_B101467F","m_6425FFB9":1,"m_B19BD35D":9}]);
    let pellets = shoot(fields.clone()).expect("the pellets' damage flies");
    assert!(!pellets.leased);
    assert_eq!(pellets.projectiles, 25);
    assert_eq!(pellets.ballistics.direct.unwrap().amount, 40.0);
    let mut angles: Vec<_> = pellets
        .pellets
        .iter()
        .map(|pellet| (angle(pellet) * 1e3).round() / 1e3)
        .collect();
    angles.dedup();
    assert_eq!(angles, [0.0, 1.5, 3.0, 5.0]);
    // Rows that don't add up to the count: the client lays out the
    // count's pellets all the same, the last ring one short.
    fields["m_numProjectilesPerShot"] = json!(24);
    let uneven = shoot(fields).expect("the damage flies");
    assert_eq!(uneven.pellets.len(), 24);
    assert_eq!(uneven.pellets[..24], pellets.pellets[..24]);
}

/// leafall903/ORPHEUS (MIT) c239a84 `weapon_spread.py` and e5463e3: a
/// volley whose launch spread grows (`STU_239B571E`, ramp 4, 1° to 3°)
/// turns each hitscan shot by the client's circular spread at the shot's
/// normalized spread (a rested gun's first shot: 0, so the low 1°), seeded
/// from the instance, state index and activation counter. A volley of two
/// pellets a shot without rings (Tracer's Pulse Pistols, `0016` rid12) fires
/// a ray for each, pellet 1 seeded apart from pellet 0 (upstream `b26caa8b`).
#[test]
fn a_growing_spread_turns_each_shot_inside_its_cone() {
    use crate::weapon_spread::{direction, seed_base};
    use serde_json::json;

    let factory = fixture_volley_factory(
        20,
        false,
        json!({
            "m_A17BE89B":2,"m_numShotsPerSecond":9,"m_FEC435C6":180,
            "m_numProjectilesPerShot":2,
            "m_6396149F":{"m_modifyHealth":{"m_amount":20.0}},
            "m_5EC1EB38":{"$":"STU_239B571E","m_AC20B1C1":4,"m_23C72C36":null,
                "m_7F0FED02":1,"m_429A6C85":3}
        }),
    );
    let (_, spawn) = fixture_body_factory();
    let mut runtime = factory.start(spawn).unwrap();
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let fire = Command {
        frame: 101,
        buttons: lucy_wire::commands::FIRE,
        yaw: 12,
        pitch: 30,
        ..Command::default()
    };
    runtime.advance(fire, &mover, BodyStep::Posed).unwrap();
    let shots = runtime.take_shots(Some(fire), &mover);
    let [PosedShot::Hitscan(first), PosedShot::Hitscan(second)] = shots.as_slice() else {
        panic!("expected the opening shot's two pellets")
    };
    let aim = aim_direction(&fire);
    let cone = 1f64.to_radians() as f32;
    // The volley is node 2, state 1: the seed takes the state index
    // (upstream main `9ed63eed`).
    let base = seed_base(0, 1, 1, 1);
    assert_eq!(first.direction, direction(aim, cone, base, 0, 0, false));
    assert_eq!(second.direction, direction(aim, cone, base, 0, 1, false));
    assert_ne!(first.direction, aim);
    assert_ne!(first.direction, second.direction);
    for shot in [first, second] {
        let dot: f64 = aim.iter().zip(shot.direction).map(|(a, b)| a * b).sum();
        assert!(dot >= f64::from(cone).cos() - 1e-7);
    }
}

/// projectiles.py `fired`: a volley whose projectile leaves an entity names
/// it as the shot's spawn, and the Biotic Field canister flies its arc. The
/// shot carries the volley state's count of volleys for the other clients'
/// shot record.
#[test]
fn a_spawning_canister_flies_its_arc_and_names_its_field() {
    use crate::projectiles::FIELD_ENTITY;
    use serde_json::json;

    let (_, spawn) = fixture_body_factory();
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let fire = Command {
        frame: spawn.frame + 1,
        buttons: lucy_wire::commands::SECONDARY,
        ..Command::default()
    };
    let mut fields = fixture_projectile_fields(0.0);
    fields["m_projectileMotions"] = json!([{"$":"STU_E1A5B579"}]);
    fields["m_49CBA3BC"] = json!({"$":"STU_78BF9026","m_entityDefinition":{
        "$":"STU_8556841E","m_resourceKey":null,
        "m_entityDef":format!("0x{FIELD_ENTITY:016X}")}});
    let mut runtime = fixture_volley_factory(29, true, fields)
        .start(spawn)
        .unwrap();
    runtime.advance(fire, &mover, BodyStep::Posed).unwrap();
    let shots = runtime.take_shots(Some(fire), &mover);
    let [PosedShot::Projectile(canister)] = shots.as_slice() else {
        panic!("expected the canister");
    };
    assert_eq!(
        canister.spawn.as_ref().map(|spawn| spawn.definition),
        Some(FIELD_ENTITY)
    );
    assert!(canister.leased);
    assert_eq!(canister.feet, spawn.pose.position);
    assert_eq!(canister.volleys, 1);
}

#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn prepared_soldier_starts_the_reference_body_and_weapon_tree() {
    use lucy_content::maps::GameMap;
    use lucy_core::tick::FIRST_TICK;
    use lucy_script::{codecs::PayloadMode, vm::StateKind};

    let root = lucy_testkit::runtime_dir();
    let graphs =
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap());
    let pools = crate::pools::PoolCatalog::from_graphs(&graphs)
        .unwrap()
        .hero_pools(SOLDIER)
        .unwrap();
    let body = &graphs.bodies()[&0x0400_0000_0000_03cf];
    let roots = lucy_script::vm::player_roots(body, &graphs).unwrap();
    let health = pools.total();
    let variables = lucy_script::vm::player_entity_variables(body, health, health);
    let mut world = {
        let mut world = PlayerWorld::new(
            Arc::clone(&graphs),
            0xa000_0100,
            0xa000_0101,
            crate::scene::team_bit(0).unwrap(),
            PRACTICE_RANGE_MODE,
            SOLDIER,
        );
        world.position = GameMap::practice_range().spawn_point(0, 0).unwrap().0;
        world.movement = Movement::default();
        world.throttles = [0; 2];
        world.vitals = Vitals::empty();
        world.pool_types_known = true;
        world.target_tags = body.target_tags.clone();
        world.controller_on_fire = false;
        world
    };
    let mut component = Component::start(
        graphs,
        world.entity,
        variables,
        roots,
        FIRST_TICK,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(FIRST_TICK, &mut world).unwrap();
    let snapshot = component.snapshot().unwrap();
    // The server refuses a body whose startup has any gap.
    assert!(
        snapshot.diagnostics.is_empty(),
        "{:?}",
        snapshot.diagnostics
    );
    // The frozen BodyScript replay allocates the same IDs with the team
    // mask, plus 01CB (18) under 004B st2: 004B st14 holds for a body
    // without tag 0069 (the filter's none-of list, client 0x7FF789CC2FD0;
    // the Python replay read it as required). The exit retires 08B6 (9)
    // and its unstarted child 0BF8 (26).
    let expected = [
        (1, 0x0033, None),
        (2, 0x004b, None),
        (3, 0x0043, None),
        (4, 0x0251, None),
        (5, 0x0255, None),
        (6, 0x0257, None),
        (7, 0x0259, None),
        (8, 0x091b, None),
        (10, 0x0015, None),
        (11, 0x0254, None),
        (12, 0x01c7, Some((2, 0))),
        (13, 0x01cf, Some((2, 3))),
        (14, 0x02c5, Some((2, 5))),
        (15, 0x0b8b, Some((2, 10))),
        (16, 0x0c7d, Some((2, 18))),
        (17, 0x01ca, Some((2, 1))),
        (18, 0x01cb, Some((2, 2))),
        (19, 0x0ba4, Some((2, 11))),
        (20, 0x05ac, Some((2, 8))),
        (21, 0x02cf, Some((2, 6))),
        (22, 0x0b3b, Some((2, 9))),
        (23, 0x01d8, Some((2, 4))),
        (24, 0x0f82, Some((2, 21))),
        (25, 0x05ad, Some((2, 7))),
        (27, 0x0e8f, Some((13, 32))),
    ];
    let instances: Vec<_> = snapshot
        .instances
        .iter()
        .map(|(&id, instance)| (id, instance.graph, instance.parent))
        .collect();
    assert_eq!(instances, expected);
    let movement_graph = &snapshot.instances[&12];
    let movement = &movement_graph.states[&4];
    assert!(movement.active);
    assert_eq!(movement.kind, StateKind::MovementSample(2));
    assert_eq!(snapshot.variables[&545], Value::Bool(true));
    let body_pools = &snapshot.instances[&1];
    assert!(body_pools.states[&0].active);
    assert_eq!(
        body_pools.states[&0].kind,
        StateKind::HealthPool { pool: Some(1) }
    );
    assert_eq!(body_pools.variables[&520], Value::Float(200.0));
    assert_eq!(world.vitals.component(), pools.vitals().component());
    let target_tag = &snapshot.instances[&12].states[&31];
    let effect = TargetTagEffect {
        entity: world.entity,
        tag: 0x0d60_0000_0000_0422,
        present: true,
    };
    assert!(target_tag.active);
    assert_eq!(
        target_tag.kind,
        StateKind::TargetTag {
            effect: Some(effect)
        }
    );
    let site = Site {
        entity: world.entity,
        instance: 12,
        graph: 0x01c7,
        node: Some(96),
    };
    assert_eq!(
        world.has_target_tag(site, world.entity, effect.tag),
        Some(true)
    );
    assert!(
        !snapshot
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.site == site)
    );
    let Value::Pairs(messages) = &snapshot.instances[&25].variables[&29859] else {
        panic!("the authored message table must be typed pairs");
    };
    assert_eq!(messages.len(), 20);
    assert_eq!(
        messages[0],
        (
            Value::Asset(0x0a90_0000_0000_0171),
            Value::Asset(0x0240_0000_0000_05ad)
        )
    );
    assert_eq!(
        snapshot.instances[&1].variables[&9737],
        Value::Entity(world.entity)
    );
    assert!(
        !snapshot
            .diagnostics
            .iter()
            .any(|item| item.site.graph == 0x0033 && item.site.node == Some(51))
    );
    let watch = &snapshot.instances[&13].states[&21];
    assert!(watch.active);
    assert_eq!(watch.kind, lucy_script::vm::StateKind::Watch);
    assert!(
        !snapshot
            .diagnostics
            .iter()
            .any(|item| item.site.graph == 0x01cf && item.site.node == Some(41))
    );
    assert_eq!(snapshot.instances[&11].variables[&28], Value::Integer(1));
    for (instance, state) in [(10, 42), (10, 43), (11, 83), (13, 138), (13, 139), (14, 30)] {
        let controller = &snapshot.instances[&instance].states[&state];
        assert!(controller.active);
        assert_eq!(controller.kind, lucy_script::vm::StateKind::Plain);
    }
    let tips = &snapshot.instances[&4].states[&0];
    assert!(tips.active);
    assert_eq!(tips.kind, StateKind::Plain);
    let codecs = CodecTable::client();
    for mode in [
        PayloadMode::Remote { full: true },
        PayloadMode::Owner {
            full: true,
            frame_time: i64::from(FIRST_TICK) * FRAME_MS as i64,
            frame_ms: FRAME_MS as u32,
        },
    ] {
        for class in [
            "STU_CD46AF93",
            "STU_F5A99B2A",
            "STU_D9843704",
            "STU_E56BA8D8",
        ] {
            let codec = codecs.codec(class).unwrap();
            assert_eq!(codec.payload(&BTreeMap::new(), mode).unwrap().bit_len(), 0);
        }
    }
    for (instance, raw, position) in [(1, 13, 39), (2, 22, 32), (2, 23, 33), (10, 39, 73)] {
        let instance = &snapshot.instances[&instance];
        let node = world
            .graphs
            .graph(instance.graph)
            .unwrap()
            .state(usize::from(raw))
            .unwrap();
        assert_eq!((node.pos, node.class.as_str()), (position, "STU_CD46AF93"));
        let state = &instance.states[&raw];
        assert!(state.active);
        assert_eq!(state.kind, StateKind::Plain);
    }
    for (instance, raw) in [(1, 4), (10, 41)] {
        let child = &snapshot.instances[&instance].states[&raw];
        assert!(child.active);
        assert_eq!(child.kind, StateKind::BooleanSwitch(false));
    }
    let selection = &snapshot.instances[&19].states[&0];
    assert!(selection.active);
    assert_eq!(selection.kind, StateKind::BooleanSwitch(false));
    assert!(!snapshot.instances[&19].states.contains_key(&1));
    let on_fire = &snapshot.instances[&13].states[&17];
    assert!(on_fire.active);
    assert_eq!(on_fire.kind, StateKind::BooleanSwitch(false));
    assert!(
        !snapshot.diagnostics.iter().any(|diagnostic| {
            diagnostic.site.graph == 0x01cf && diagnostic.site.node == Some(31)
        })
    );
    for (graph, node) in [
        (0x0033, 1),
        (0x0033, 66),
        (0x004b, 19),
        (0x004b, 20),
        (0x08b6, 3),
        (0x08b6, 11),
        (0x0ba4, 10),
    ] {
        assert!(!snapshot.diagnostics.iter().any(|diagnostic| {
            diagnostic.site.graph == graph && diagnostic.site.node == Some(node)
        }));
    }
    let filter_diagnostic = snapshot
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.site.graph == 0x004b && diagnostic.site.node == Some(21));
    assert_eq!(filter_diagnostic, world.target_tags.is_none());
    for raw in [12, 13] {
        let filter = &snapshot.instances[&2].states[&raw];
        assert!(filter.active);
        assert_eq!(filter.kind, StateKind::BooleanSwitch(true));
    }
    if world.target_tags.is_some() {
        // st14 starts 01CB (the death layer) on a body without tag 0069.
        let filter = &snapshot.instances[&2].states[&14];
        assert!(filter.active);
        assert_eq!(filter.kind, StateKind::BooleanSwitch(true));
    }

    let authored_graphs = Arc::clone(&world.graphs);
    let authored_field = |graph, position, field: &str| {
        authored_graphs
            .graph(graph)
            .unwrap()
            .node(position)
            .unwrap()
            .field(field)
            .unwrap()
            .clone()
    };
    let sprint_condition = authored_field(0x0255, 6, "m_condition");
    let watch_possessor = authored_field(0x01cf, 41, "m_B7A3CF78");
    let shield_refill = authored_field(0x0033, 66, "m_BD83C8E6");
    let health_present = authored_field(0x08b6, 2, "m_condition");
    let filter = authored_field(0x004b, 20, "m_condition");
    let mask = world.body_filter;
    for (flags, passes) in [(mask, true), (mask | 2, false)] {
        world.body_filter = flags;
        assert_eq!(
            component.evaluate_state_config(2, 13, &filter, &mut world),
            Ok(Value::Bool(passes))
        );
    }
    world.body_filter = mask;
    let on_fire = authored_field(0x01cf, 31, "m_condition");
    for value in [false, true] {
        world.controller_on_fire = value;
        assert_eq!(
            component.evaluate_state_config(13, 17, &on_fire, &mut world),
            Ok(Value::Bool(value))
        );
    }
    world.controller_on_fire = false;
    let entries = authored_field(0x05ad, 240, "m_value");
    let mut message = authored_field(0x05ad, 183, "m_gameMessage");
    // Supply one authored key as a literal rather than simulating its UI input.
    message["m_configVars"] = serde_json::json!([entries["m_configVars"][0]["m_key"].clone()]);
    message["m_expression"]["m_opcodes"] = serde_json::json!([8, 0, 14, 0, 17, 0]);
    assert_eq!(
        component.evaluate_state_config(25, 0, &message, &mut world),
        Ok(Value::Asset(0x0240_0000_0000_05ad))
    );
    if let Some(original_tags) = world.target_tags.clone() {
        let filter = authored_field(0x004b, 21, "m_condition");
        let tag_query = authored_field(0x0043, 45, "m_condition");
        let required = lucy_script::graph::target_tag_guid(&tag_query["m_88B0050A"]).unwrap();
        assert!(!original_tags.contains(&required));
        for present in [false, true] {
            if present {
                world.target_tags.as_mut().unwrap().insert(required);
            }
            // 004B st14 lists tag 0069 under none-of (m_8B2A4DF3): it holds
            // only while the body lacks the tag (client 0x7FF789CC2FD0).
            assert_eq!(
                component.evaluate_state_config(2, 14, &filter, &mut world),
                Ok(Value::Bool(!present))
            );
            assert_eq!(
                component.evaluate_state_config(3, 0, &tag_query, &mut world),
                Ok(Value::Bool(present))
            );
        }
        world.target_tags = Some(original_tags);
    }
    let rifle_conditions = [81, 83].map(|position| authored_field(0x0254, position, "m_condition"));
    // 01C7 st48 reads the same current and maximum health as the
    // health-ratio branches in 01CF st7/st9.
    let full_health = authored_field(0x01c7, 145, "m_condition");
    assert_eq!(
        component.evaluate_state_config(13, 21, &watch_possessor, &mut world),
        Ok(Value::Entity(world.controller))
    );
    assert_eq!(
        component.evaluate_state_config(1, 27, &shield_refill, &mut world),
        Ok(Value::Bool(false))
    );
    assert_eq!(
        component.evaluate_state_config(12, 48, &health_present, &mut world),
        Ok(Value::Bool(true))
    );
    assert_eq!(
        component.evaluate_state_config(12, 48, &full_health, &mut world),
        Ok(Value::Bool(true))
    );
    // 0255 st2 follows the throttle comparison for a human player.
    for (forward, enabled) in [(63, false), (64, true)] {
        world.throttles = [0, forward];
        assert_eq!(
            component.evaluate_state_config(5, 2, &sprint_condition, &mut world),
            Ok(Value::Bool(enabled))
        );
    }
    // Both 0254 rifle branches ask IsTutorial (`STU_A77AC2AC`), false outside
    // the Tutorial (leafall903/ORPHEUS, commit c239a84; Python answered null).
    for condition in rifle_conditions {
        assert_eq!(
            component.evaluate_state_config(11, 10, &condition, &mut world),
            Ok(Value::Bool(false))
        );
    }
    world.vitals.damage(
        75.0,
        lucy_script::vitals::Death {
            time: 0.0,
            frame: FIRST_TICK + 1,
            killer: world.entity + 1,
        },
    );
    component.advance_frame(FIRST_TICK + 1, &mut world).unwrap();
    let damaged = component.snapshot().unwrap();
    assert_eq!(damaged.variables[&253], Value::Float(125.0));
    assert_eq!(damaged.variables[&1732], Value::Float(125.0));
    assert_eq!(damaged.variables[&1737], Value::Float(200.0));
    assert_eq!(damaged.instances[&1].variables[&520], Value::Float(125.0));
    assert_eq!(
        component.evaluate_state_config(12, 48, &full_health, &mut world),
        Ok(Value::Bool(false))
    );
}

#[test]
#[ignore = "requires the derived 104319 hero and graph catalogs"]
fn authored_armour_and_shield_roots_reproduce_the_reference_body_pools() {
    use lucy_core::tick::FIRST_TICK;

    let root = lucy_testkit::runtime_dir();
    let heroes =
        lucy_content::heroes::HeroCatalog::load(root.join("data/game_heroes_174.json")).unwrap();
    let graphs =
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap());
    let catalog = crate::pools::PoolCatalog::from_graphs(&graphs).unwrap();
    for (hero, secondary_state) in [(0x02e0_0000_0000_0007, 3), (0x02e0_0000_0000_0068, 1)] {
        let body = &graphs.bodies()[&heroes.get(hero).unwrap().body];
        let pools = catalog.hero_pools(hero).unwrap();
        let roots = lucy_script::vm::player_roots(body, &graphs)
            .unwrap()
            .into_iter()
            .filter(|root| root.graph == BODY_GRAPH)
            .collect();
        let health = pools.total();
        let mut world = PlayerWorld::new(
            Arc::clone(&graphs),
            0xa000_0100,
            0xa000_0101,
            crate::scene::team_bit(0).unwrap(),
            PRACTICE_RANGE_MODE,
            hero,
        );
        world.pool_types_known = true;
        world.target_tags = body.target_tags.clone();
        let component = Component::start(
            Arc::clone(&graphs),
            world.entity,
            lucy_script::vm::player_entity_variables(body, health, health),
            roots,
            FIRST_TICK,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        let snapshot = component.snapshot().unwrap();
        assert!(!snapshot.diagnostics.iter().any(|item| {
                matches!(item.issue, lucy_script::vm::Issue::UnsupportedField(field) if field.starts_with("health pool"))
            }));
        let states = &snapshot.instances[&1].states;
        assert_eq!(
            states[&secondary_state].kind,
            lucy_script::vm::StateKind::HealthPool { pool: Some(1) }
        );
        assert_eq!(
            states[&0].kind,
            lucy_script::vm::StateKind::HealthPool { pool: Some(2) }
        );
        assert_eq!(world.vitals.component(), pools.vitals().component());
    }
}

/// A body whose pools run out raises its dead flag (#478), which the
/// graphs that show it to others read; while it lives the flag isn't set.
#[test]
fn a_body_that_dies_raises_its_dead_flag() {
    use lucy_script::vitals::Death;

    let spawn = fixture_body_factory().1;
    let mut runtime = fixture_hitscan_factory(20.0).start(spawn).unwrap();
    let flag = |runtime: &PlayerBodyRuntime| {
        runtime
            .snapshot()
            .unwrap()
            .variables
            .get(&DEAD_FLAG)
            .cloned()
    };
    let source = Death {
        time: 1.0,
        frame: spawn.frame,
        killer: 0xa000_0201,
    };
    let total = runtime.vitals().unwrap().total();
    runtime.vitals_mut().unwrap().damage(total / 2.0, source);
    runtime.health_changed().unwrap();
    assert_eq!(flag(&runtime), None);
    assert!(!runtime.component.owner_dead());
    runtime.vitals_mut().unwrap().damage(total, source);
    runtime.health_changed().unwrap();
    assert_eq!(flag(&runtime), Some(Value::Bool(true)));
    assert!(runtime.component.owner_dead());
    runtime.vitals_mut().unwrap().revive();
    let revived_pose = Movement {
        position: [9.0, 1.0, -3.0],
        yaw: 16384,
        ..spawn.pose
    };
    runtime.placed(revived_pose).unwrap();
    runtime.health_changed().unwrap();
    assert_eq!(runtime.vitals().unwrap().total(), total);
    assert_eq!(flag(&runtime), Some(Value::Bool(false)));
    assert!(!runtime.component.owner_dead());
    assert_eq!(runtime.world.position, revived_pose.position);
    assert_eq!(runtime.world.movement.yaw, revived_pose.yaw);
    // The same component can enter its death path again.
    assert!(runtime.vitals_mut().unwrap().damage(total, source).killed);
    runtime.health_changed().unwrap();
    assert_eq!(flag(&runtime), Some(Value::Bool(true)));
    assert!(runtime.component.owner_dead());
}

/// Death ends Moira's Coalescence (`1007` rid2) and not Lúcio's Sound
/// Barrier (`073A` rid22, `m_E9420655` true) once he has landed: the only
/// one of the game's 115 abilities that goes on. In his leap (st3, 0.66 s)
/// his graph ends it itself: the death takes `#33`, and st3 stops the
/// ability when it is no longer the top there (rid5 -> rid3).
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn death_stops_a_running_ability_but_not_sound_barrier() {
    use lucy_script::{
        ultimate::{ULT_CHARGE, ULT_COST},
        vitals::Death,
        vm::StateKind,
    };

    const LUCIO: u64 = 0x02e0_0000_0000_0079;
    for (hero, graph, dies_after, goes_on) in [
        (0x02e0_0000_0000_01a2, 0x1007, 2, false),
        (LUCIO, 0x073a, 2, false),
        (LUCIO, 0x073a, 45, true),
    ] {
        let (mut runtime, spawn) = hero_body(hero, None, None);
        run_frames(&mut runtime, spawn, 60);
        let cost = runtime.snapshot().unwrap().variables[&ULT_COST].clone();
        runtime
            .component
            .set_entity_variable(ULT_CHARGE, cost, &mut runtime.world)
            .unwrap();
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            spawn.pose.position,
            0,
            0x18,
        )
        .unwrap();
        let mut frame = spawn.frame + 60;
        let mut run = |runtime: &mut PlayerBodyRuntime, frames| {
            for _ in 0..frames {
                frame += 1;
                let command = Command {
                    frame,
                    buttons: 0x20,
                    ..Command::default()
                };
                runtime.advance(command, &mover, BodyStep::Posed).unwrap();
            }
        };
        let running = |runtime: &PlayerBodyRuntime| {
            let snapshot = runtime.snapshot().unwrap();
            snapshot.instances.values().any(|instance| {
                instance.graph == graph
                    && instance.states.values().any(|state| {
                        matches!(state.kind, StateKind::Ability { flags } if flags & 1 != 0)
                    })
            })
        };
        run(&mut runtime, dies_after);
        assert!(running(&runtime), "{graph:04X} runs");
        let source = Death {
            time: 1.0,
            frame: spawn.frame + 60 + dies_after,
            killer: 0xa000_0201,
        };
        let total = runtime.vitals().unwrap().total();
        assert!(runtime.vitals_mut().unwrap().damage(total, source).killed);
        runtime.health_changed().unwrap();
        run(&mut runtime, 2);
        assert_eq!(
            running(&runtime),
            goes_on,
            "{graph:04X} dead after {dies_after} frames"
        );
    }
}

/// The communication wheel on Soldier: 76's own graphs
/// ([`crate::wheel`]): a choice reaches `05AD` as `02A3`, which plays
/// `0686`. Need Healing sends effect 40 (remote 8), Hello its callout 27
/// (remote 6), a configurable choice (`01EC`) callout 59 (remote 11), the
/// Voice Line slot pulses 0686's voice state 13; each a frame action or
/// state the clients get. Each choice raises its voice criteria on the
/// body, which its voice set answers with a line
/// ([`lucy_script::voice_lines`]):
/// Hello `0AEB` 0.3 s later, `01EC` the `0721` its map gives, both for every
/// player to hear. Need Healing's line hangs on the `0307` that `0686`'s
/// `STU_57692020` sends to every entity, which `05AD` rid15 takes with the
/// sender in #40 (the body's own here; the match gives it to every other
/// body): the sender is its own ally (rid16 `STU_AC829876`), so it raises
/// `0724` on itself for itself to hear (rid48/rid56, BotVoice.md). Nothing
/// in the path is unsupported. The Voice Line's pulse comes in the frame
/// `05AD` plays `0686`, so it is that state's first read on every client:
/// the frame after the one a client acknowledged carries it fresh (the
/// line plays), and once the client holds it, it is old (it doesn't play
/// again): one pulse, one line.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn wheel_choices_run_the_callout_graph() {
    use lucy_content::maps::GameMap;
    use lucy_core::tick::FIRST_TICK;
    use lucy_script::{snapshot::Seen, vm::StateKind};
    use lucy_wire::{
        jam::codec::{Fields, Value as Field},
        messages::Message,
    };

    let root = lucy_testkit::runtime_dir();
    let graphs =
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap());
    let pools = crate::pools::PoolCatalog::from_graphs(&graphs)
        .unwrap()
        .hero_pools(SOLDIER)
        .unwrap();
    let body = &graphs.bodies()[&0x0400_0000_0000_03cf];
    let entity = 0xa000_0101;
    for (action, expected_node, criteria) in [
        (
            0x16c,
            Some(40),
            Some((0x0d80_0000_0000_0724, Some(vec![entity]))),
        ),
        (0x16b, Some(27), Some((0x0d80_0000_0000_0aeb, None))),
        (0x1ec, Some(59), Some((0x0d80_0000_0000_0721, None))),
        (0x16f, None, None),
    ] {
        let roots = lucy_script::vm::player_roots(body, &graphs).unwrap();
        let health = pools.total();
        let variables = lucy_script::vm::player_entity_variables(body, health, health);
        let mut world = PlayerWorld::new(
            Arc::clone(&graphs),
            0xa000_0100,
            entity,
            crate::scene::team_bit(0).unwrap(),
            PRACTICE_RANGE_MODE,
            SOLDIER,
        );
        world.position = GameMap::practice_range().spawn_point(0, 0).unwrap().0;
        world.vitals = Vitals::empty();
        world.pool_types_known = true;
        world.target_tags = body.target_tags.clone();
        let mut component = Component::start(
            Arc::clone(&graphs),
            world.entity,
            variables,
            roots,
            FIRST_TICK,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.advance_frame(FIRST_TICK, &mut world).unwrap();
        let codecs = lucy_script::codecs::CodecTable::client();
        let encoder = lucy_script::snapshot::SnapshotEncoder::new(&graphs, &codecs)
            .with_unknowns(lucy_script::vm::Unknowns::Tolerate);
        let observer = |component: &Component| {
            encoder
                .project(
                    component.snapshot().unwrap(),
                    lucy_script::snapshot::View::Observer,
                )
                .unwrap()
        };
        let acknowledged = observer(&component);
        let mut choice = Fields::new();
        choice.insert(0x78, Field::Unsigned(0x0a90_0000_0000_0000 | action));
        choice.insert(0x80, Field::Bool(false));
        let (message, parameters) = crate::wheel::selection(&Message {
            id: crate::wheel::COMMUNICATION_ACTION,
            fields: choice,
        })
        .unwrap();
        assert_ne!(
            component
                .receive_message(0, message, parameters, &mut world)
                .unwrap(),
            0
        );
        for frame in 1..30 {
            component
                .advance_frame(FIRST_TICK + frame, &mut world)
                .unwrap();
        }
        // Every player hears the wheel's own lines (`0686` names all
        // players, `STU_BD2D717B`, as their audience); `0724` names #40.
        assert_eq!(
            world.take_criteria(),
            Vec::from_iter(criteria.map(|(identifier, audience)| RaisedCriteria {
                identifier,
                target: entity,
                audience,
            })),
            "{action:X}'s voice criteria"
        );
        let snapshot = component.snapshot().unwrap();
        if action == 0x16c {
            const NEED_HEALING: u64 = 0x0240_0000_0000_0307;
            assert!(
                world
                    .take_messages()
                    .iter()
                    .any(|message| message.message == NEED_HEALING
                        && message.target == lucy_script::mode::EVERY_ENTITY),
                "0307 to every entity"
            );
            let wheel = snapshot
                .instances
                .values()
                .find(|instance| instance.graph == 0x05ad)
                .expect("05AD runs");
            assert_eq!(
                wheel.variables.get(&40),
                Some(&lucy_script::wire::Value::Entity(world.entity)),
                "05AD rid15's sender"
            );
        }
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        let (&callouts, instance) = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x0686)
            .expect("05AD plays 0686");
        assert_eq!(instance.parent, None);
        let ran: Vec<_> = snapshot
            .frame_actions
            .iter()
            .filter(|action| action.instance == callouts)
            .map(|action| action.node)
            .collect();
        match expected_node {
            Some(node) => assert_eq!(ran, [node], "{action:X}"),
            None => {
                assert!(ran.is_empty());
                let StateKind::Pulser { pulses, pulsed_ms } = instance.states[&13].kind else {
                    panic!("0686 st13 is no pulser");
                };
                assert_eq!(pulses, 1);
                assert_eq!(
                    pulsed_ms / lucy_script::timeline::FRAME_MS,
                    instance.start_ms / lucy_script::timeline::FRAME_MS,
                    "the pulse comes in 0686's first frame"
                );
                let later = observer(&component);
                let on_wire = |fresh| {
                    Some(lucy_script::codecs::StatePayload::from([
                        ("count".into(), Value::Integer(1)),
                        ("fresh".into(), Value::Bool(fresh)),
                    ]))
                };
                assert_eq!(
                    later.state_payload_on_wire(callouts, 13, Seen::Base(&acknowledged)),
                    on_wire(true)
                );
                assert_eq!(
                    later.state_payload_on_wire(callouts, 13, Seen::Base(&later)),
                    on_wire(false)
                );
            }
        }
    }
}

/// An emote from the wheel on Soldier: 76's own graphs: the choice (slot
/// 1, action `01A1`; slot 0's `0172` is a main-wheel action too) reaches
/// `05AD`, which plays `069A` with the equipped
/// graph `023A` as its SubScript. With the player's equipped emote
/// ([`GraphStore::wheel_cosmetics`], from the install's unlock), every
/// state of the path runs (`STU_ABEDF4B8`, `STU_A875CA49`,
/// `STU_58E77FC5`, `STU_D040C3EF`, `STU_06AB2ECE`): nothing is unsupported.
/// 0.25 s in, `023A` st0 plays the emote's alias, which Soldier: 76's own
/// blend tree set lacks; its length comes from the emote's set, which
/// `023A` st60 (`STU_A875CA49`) layers on the body, so the emote runs that
/// long (it ended at st0's begin, 0 s, when the server read the body's set
/// alone), and then ends with its graphs.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn an_emote_choice_runs_the_emote_graphs() {
    use lucy_content::{catalog::ItemDb, maps::GameMap};
    use lucy_core::tick::FIRST_TICK;
    use lucy_wire::{
        entity::WheelLoadout,
        jam::codec::{Fields, Value as Field},
        messages::Message,
    };

    let root = lucy_testkit::runtime_dir();
    let graphs =
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap());
    let items = ItemDb::load(&root.join("data")).unwrap();
    let pool_catalog = crate::pools::PoolCatalog::from_graphs(&graphs).unwrap();
    // The VM's `0033` roots now include its zero armour/shield defaults.
    // They must agree with the same schema plus hero bindings read by the
    // native pool catalog, for every playable hero.
    for body in graphs.bodies().values() {
        let Some(hero) = body.hero.as_deref().and_then(lucy_core::guid::parse_guid) else {
            continue;
        };
        let roots = lucy_script::vm::player_roots(body, &graphs).unwrap();
        let Some(root) = roots.iter().find(|root| root.graph == 0x0033) else {
            continue;
        };
        let pools = pool_catalog.hero_pools(hero).unwrap();
        for (variable, amount) in [
            (199, pools.health),
            (1736, pools.armour),
            (221, pools.shields),
        ] {
            assert_eq!(
                lucy_script::expr::to_float(&root.variables[&variable]),
                amount
            );
        }
    }
    for (name, body_id, camera_distance, camera_height, camera_bone) in [
        (
            "Soldier: 76",
            0x0400_0000_0000_03cf,
            Value::Float(3.0),
            0.25,
            0x0003,
        ),
        (
            "Pharah",
            0x0400_0000_0000_0032,
            Value::Integer(3),
            f64::from(0.3_f32),
            0x0003,
        ),
        (
            "Junkrat",
            0x0400_0000_0000_0380,
            Value::Float(2.5),
            f64::from(0.2_f32),
            0x0109,
        ),
    ] {
        let body = &graphs.bodies()[&body_id];
        let hero = lucy_core::guid::parse_guid(body.hero.as_deref().unwrap()).unwrap();
        let emote = items
            .unlocks
            .values()
            .find(|unlock| {
                unlock.item_type == "Emote"
                    && unlock.hero.as_deref() == Some(name)
                    && unlock.level == Some(0)
            })
            .expect("the hero's default emote")
            .guid;
        let equipped = WheelLoadout {
            emotes: [emote; 4],
            ..WheelLoadout::default()
        };
        let cosmetics = graphs.wheel_cosmetics(&equipped);
        assert_ne!(cosmetics.emote_aliases[0], 0, "the emote's animation alias");
        assert_ne!(cosmetics.emote_blend_trees[0], 0, "the emote's blend trees");
        let pools = pool_catalog.hero_pools(hero).unwrap();
        let roots = lucy_script::vm::player_roots(body, &graphs).unwrap();
        let health = pools.total();
        let variables = lucy_script::vm::player_entity_variables(body, health, health);
        let mut world = PlayerWorld::new(
            Arc::clone(&graphs),
            0xa000_0100,
            0xa000_0101,
            crate::scene::team_bit(0).unwrap(),
            PRACTICE_RANGE_MODE,
            hero,
        );
        world.position = GameMap::practice_range().spawn_point(0, 0).unwrap().0;
        world.vitals = Vitals::empty();
        world.pool_types_known = true;
        world.target_tags = body.target_tags.clone();
        let (emote_alias, emote_tree) =
            (cosmetics.emote_aliases[0], cosmetics.emote_blend_trees[0]);
        world.cosmetics = cosmetics;
        let mut component = Component::start(
            Arc::clone(&graphs),
            world.entity,
            variables,
            roots,
            FIRST_TICK,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.advance_frame(FIRST_TICK, &mut world).unwrap();
        let mut choice = Fields::new();
        choice.insert(0x78, Field::Unsigned(0x0a90_0000_0000_01a1));
        choice.insert(0x80, Field::Bool(false));
        let (message, parameters) = crate::wheel::selection(&Message {
            id: crate::wheel::COMMUNICATION_ACTION,
            fields: choice,
        })
        .unwrap();
        assert_ne!(
            component
                .receive_message(0, message, parameters, &mut world)
                .unwrap(),
            0
        );
        for frame in 1..10 {
            component
                .advance_frame(FIRST_TICK + frame, &mut world)
                .unwrap();
        }
        let snapshot = component.snapshot().unwrap();
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        for graph in [0x069a, 0x1040, 0x023a] {
            assert!(
                snapshot
                    .instances
                    .values()
                    .any(|instance| instance.graph == graph),
                "{graph:04X} runs"
            );
        }
        // `023A` st1 multiplies throttles 17, 18, 19 and 21 by the unset
        // #2101 (client value type 0xFF -> 0.0), and sets 20 to 0.
        let emote_instance = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x023a)
            .map(|(&id, _)| id)
            .unwrap();
        let assert_locked = |component: &mut Component, world: &mut PlayerWorld| {
            let mut locks = component
                .movement_modifiers(world)
                .unwrap()
                .unwrap()
                .scalars
                .into_iter()
                .filter(|(key, _)| key.instance == emote_instance)
                .map(|(_, modifier)| (modifier.index, modifier.operation, modifier.value))
                .collect::<Vec<_>>();
            locks.sort_by_key(|lock| lock.0);
            assert_eq!(
                locks,
                [
                    (17, Operation::Multiply, 0.0),
                    (18, Operation::Multiply, 0.0),
                    (19, Operation::Multiply, 0.0),
                    (20, Operation::Set, 0.0),
                    (21, Operation::Multiply, 0.0),
                ],
                "{name}"
            );
        };
        assert_locked(&mut component, &mut world);
        // Camera st3 (`STU_28839E23`) reads `004B`'s public schema defaults
        // under the hero's overrides (Emotes.md §1).
        let body_root = component
            .snapshot()
            .unwrap()
            .instances
            .values()
            .find(|instance| instance.graph == 0x004b)
            .unwrap();
        assert_eq!(body_root.variables[&2286], camera_distance);
        assert_eq!(body_root.variables[&2287], Value::Float(camera_height));
        assert_eq!(
            body_root.variables[&2296],
            Value::Asset(0x0880_0000_0000_0000 | camera_bone)
        );
        if hero != SOLDIER {
            // Pharah and Junkrat are windowed heroes: a movement record
            // cannot hide a wrong server-side throttle. Hold forward through
            // two seconds of their emote and check its lock still runs.
            for frame in 10..135 {
                component
                    .advance_command(
                        Command {
                            frame: FIRST_TICK + frame,
                            forward: 127,
                            ..Command::default()
                        },
                        &mut world,
                    )
                    .unwrap();
                assert_locked(&mut component, &mut world);
            }
            continue;
        }
        let lengths = graphs.anim_lengths();
        let body_alone = lengths.length(0x0400_0000_0000_03cf, &[], emote_alias, 0);
        assert_eq!(
            body_alone,
            Some(0.0),
            "Soldier: 76's own set lacks the emote"
        );
        let layered = lengths.length(0x0400_0000_0000_03cf, &[emote_tree], emote_alias, 0);
        assert_eq!(layered, Some(f64::from(5.000_000_5_f32)), "the emote's set");
        let emote = |component: &Component| {
            let snapshot = component.snapshot().unwrap();
            snapshot
                .instances
                .iter()
                .find(|(_, instance)| instance.graph == 0x023a)
                .map(|(&id, instance)| {
                    let st0 = instance.states.get(&0).filter(|state| state.active);
                    let finish = snapshot.pending_timers.get(&id).and_then(|timers| {
                        timers
                            .iter()
                            .find(|timer| timer.raw_state == 0 && timer.finish)
                            .map(|timer| timer.due_ms)
                    });
                    (st0.map(|state| state.start_ms), finish)
                })
        };
        let mut frame = 10;
        let begun_ms = loop {
            component
                .advance_frame(FIRST_TICK + frame, &mut world)
                .unwrap();
            frame += 1;
            if let Some((Some(begun_ms), finish)) = emote(&component) {
                assert_eq!(finish, Some(begun_ms + 5000), "st0 finishes after 5 s");
                break begun_ms;
            }
            assert!(frame < 40, "023A st0 begins 0.25 s in");
        };
        // The frame whose 16 ms hold st0's finish ends the emote.
        let mut ended_ms = None;
        while ended_ms.is_none() {
            let frame_ms = u64::from(FIRST_TICK + frame) * 16;
            component
                .advance_frame(FIRST_TICK + frame, &mut world)
                .unwrap();
            frame += 1;
            match emote(&component) {
                Some((Some(start), _)) => assert_eq!(start, begun_ms),
                None => ended_ms = Some(frame_ms),
                Some((None, _)) => panic!("023A runs on without st0"),
            }
        }
        assert_eq!(
            ended_ms,
            Some((begun_ms + 5000) / 16 * 16),
            "the emote ends with st0, begun at {begun_ms} ms"
        );
        let snapshot = component.snapshot().unwrap();
        assert!(
            !snapshot
                .instances
                .values()
                .any(|instance| matches!(instance.graph, 0x069a | 0x1040)),
            "069A and 1040 end with it"
        );
    }
}

/// The wheel's spam limit runs on the server as `05AD` has it: each Hello
/// counts (`#4052e`), at three `#7416` holds and a fourth choice only shows
/// the refusal; one count goes every 4 s, after which a choice speaks
/// again. Choices 0.64 s apart (past `05AD` st6's 0.5 s).
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn the_wheel_refuses_a_fourth_choice_until_a_count_expires() {
    use lucy_content::maps::GameMap;
    use lucy_core::tick::FIRST_TICK;
    use lucy_wire::{
        jam::codec::{Fields, Value as Field},
        messages::Message,
    };

    const HELLO: u64 = 0x0d80_0000_0000_0aeb;
    let root = lucy_testkit::runtime_dir();
    let graphs =
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap());
    let health = crate::pools::PoolCatalog::from_graphs(&graphs)
        .unwrap()
        .hero_pools(SOLDIER)
        .unwrap()
        .total();
    let body = &graphs.bodies()[&0x0400_0000_0000_03cf];
    let mut world = PlayerWorld::new(
        Arc::clone(&graphs),
        0xa000_0100,
        0xa000_0101,
        crate::scene::team_bit(0).unwrap(),
        PRACTICE_RANGE_MODE,
        SOLDIER,
    );
    world.position = GameMap::practice_range().spawn_point(0, 0).unwrap().0;
    world.vitals = Vitals::empty();
    world.pool_types_known = true;
    world.target_tags = body.target_tags.clone();
    let mut component = Component::start(
        Arc::clone(&graphs),
        world.entity,
        lucy_script::vm::player_entity_variables(body, health, health),
        lucy_script::vm::player_roots(body, &graphs).unwrap(),
        FIRST_TICK,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.advance_frame(FIRST_TICK, &mut world).unwrap();
    let mut frame = FIRST_TICK;
    let mut hello = |component: &mut Component, world: &mut PlayerWorld, frames: u32| {
        let mut choice = Fields::new();
        choice.insert(0x78, Field::Unsigned(0x0a90_0000_0000_016b));
        choice.insert(0x80, Field::Bool(false));
        let (message, parameters) = crate::wheel::selection(&Message {
            id: crate::wheel::COMMUNICATION_ACTION,
            fields: choice,
        })
        .unwrap();
        component
            .receive_message(0, message, parameters, world)
            .unwrap();
        for _ in 0..frames {
            frame += 1;
            component.advance_frame(frame, world).unwrap();
        }
        world
            .take_criteria()
            .into_iter()
            .map(|raised| raised.identifier)
            .collect::<Vec<_>>()
    };
    for _ in 0..3 {
        assert_eq!(hello(&mut component, &mut world, 40), [HELLO]);
    }
    assert!(hello(&mut component, &mut world, 40).is_empty(), "refused");
    // The first count goes 4 s after the first choice (250 frames).
    assert!(
        hello(&mut component, &mut world, 160).is_empty(),
        "still refused"
    );
    assert_eq!(hello(&mut component, &mut world, 40), [HELLO]);
    let snapshot = component.snapshot().unwrap();
    assert!(
        snapshot.diagnostics.is_empty(),
        "{:?}",
        snapshot.diagnostics
    );
}

/// The mode body script `0C8E` (the Practice Range's and PvP teams'
/// `m_bodyScript`, [`ModeBody`]) on Soldier: 76: it is the body's last root
/// instance, takes the mode's `06FD` (3 s in the Range) and, once the body
/// dies, counts the respawn down in #384 (ChaseVar st1) with the HUD stacks
/// #6034 (st32) and #6036 (st33), all in the owner frames; the observers get
/// the countdown's remote state. On death it tells the mode its time (`08BB`,
/// st41) and, when the count ends, that it can respawn (`0685`). The body
/// has the game's filter bits and refuses unknown content, as debug builds
/// do: the hero's death path (`004B` st14 → the death layer `01CB`, whose
/// kill cam test reads the server-only `STU_68F68CD7`) runs to the end,
/// with the death message's camera parameters (`07A9`: the killer's
/// controller, whose body `01CB` rid224 tells of the kill).
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn a_dead_body_counts_its_respawn_down_in_the_mode_body_script() {
    use lucy_content::{heroes::HeroCatalog, maps::GameMap};
    use lucy_core::tick::FIRST_TICK;
    use lucy_script::vitals::Death;
    use lucy_wire::entity::GAME_MODE_ENTITY;

    const MODE_BODY: u32 = 0x0c8e;
    let root = lucy_testkit::runtime_dir();
    let graphs =
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap());
    let pools = crate::pools::PoolCatalog::from_graphs(&graphs)
        .unwrap()
        .hero_pools(SOLDIER)
        .unwrap();
    let heroes = HeroCatalog::load(root.join("data/game_heroes_174.json")).unwrap();
    let spawn = OwnerBodySpawn {
        controller: 0xa000_0100,
        entity: 0xa000_0101,
        body_filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            crate::scene::team_bit(0).unwrap(),
            false,
        ),
        slot: 0,
        frame: FIRST_TICK,
        pose: Movement {
            position: GameMap::practice_range().spawn_point(0, 0).unwrap().0,
            ..Movement::default()
        },
        quanta: RETAIL_QUANTA,
        mode_random: 0.5,
        ai: None,
        respawn_held: false,
    };
    let factory = PlayerBodyFactory::prepare(
        Arc::clone(&graphs),
        Arc::new(CodecTable::client()),
        PRACTICE_RANGE_MODE,
        lucy_content::maps::PRACTICE_RANGE_RULESET,
        heroes.get(SOLDIER).unwrap(),
        Some(pools),
        false,
        BodyCombat {
            eyes: lucy_content::heroes::Eyes {
                standing: 1.55,
                crouched: 1.085,
            },
            pose: None,
        },
        Unknowns::Refuse,
        None,
        ModeBody {
            scripts: BTreeMap::from([(0, MODE_BODY)]),
            respawn_seconds: Some(3),
            team_sizes: Vec::new(),
        },
        spawn,
    )
    .unwrap();
    let mut runtime = factory.start(spawn).unwrap();
    let snapshot = runtime.snapshot().unwrap();
    let last_root = factory.roots.last().unwrap().id;
    let id = last_root + 1;
    assert_eq!(
        (
            snapshot.instances[&id].graph,
            snapshot.instances[&id].parent
        ),
        (MODE_BODY, None)
    );
    let projected = |runtime: &PlayerBodyRuntime, view| {
        let encoder = runtime.encoder();
        let projected = encoder.project(runtime.snapshot().unwrap(), view).unwrap();
        encoder.full(&projected).unwrap();
        projected
    };
    // `06FD` arrived (#2153 = 3 s): st2 runs st0, the switch on #478.
    let alive = projected(&runtime, View::Owner);
    assert_eq!(alive.instance_variable(id, 2153), Some(&Value::Integer(3)));
    assert!(alive.state(id, 2).is_some() && alive.state(id, 0).is_some());
    assert!(alive.state(id, 1).is_none());

    // The killer is an enemy body the match lists (as the Training Bots
    // are), with its controller: the death layer asks whether he still
    // exists (`01CB` rid43, `STU_E72F6348(#40)`) and tells his
    // controller's body of the kill (rid224).
    let killer = 0xa000_0201;
    let killer_controller = 0xa000_0200;
    runtime.set_target_candidates(&[TargetCandidate {
        published_hero: None,
        entity: killer,
        velocity: None,
        possession: BodyPossession::same(Some(killer)),
        team: Some(1),
        dead: false,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x100_0000, false),
        controller: Some(killer_controller),
        player: None,
        ai: true,
        ai_control: None,
        feet: [0.0, 0.0, 6.0],
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: Some(Arc::new(BTreeSet::new())),
        health: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
        spawned: Vec::new(),
        movement_parent: None,
    }]);
    let total = runtime.vitals().unwrap().total();
    runtime.vitals_mut().unwrap().damage(
        total,
        Death {
            time: 1.0,
            frame: FIRST_TICK,
            killer,
        },
    );
    runtime.health_changed().unwrap();
    let camera = runtime.death_camera(killer);
    assert_eq!(
        camera,
        Some(crate::combat::DeathCamera {
            killer_controller,
            position: spawn.pose.position,
        })
    );
    let (message, parameters) =
        crate::combat::death_message(killer, false, None, Default::default(), &[], camera);
    runtime.receive_message(0, message, parameters).unwrap();
    let mut to_killer = Vec::new();
    let mut to_mode = |runtime: &mut PlayerBodyRuntime, frame: u32| -> Vec<(u64, Variables)> {
        let (mode, others): (Vec<_>, Vec<_>) = runtime
            .take_messages()
            .into_iter()
            .partition(|message| message.target == GAME_MODE_ENTITY);
        to_killer.extend(
            others
                .into_iter()
                .filter(|message| message.target == killer)
                .map(|message| (frame, message.message, message.parameters)),
        );
        mode.into_iter()
            .map(|message| (message.message, message.parameters))
            .collect()
    };
    // Its time to the mode (08BB, st41 on team 0).
    assert_eq!(
        to_mode(&mut runtime, 0),
        [(
            0x0240_0000_0000_08bb,
            Variables::from([(0xb7, Value::Float(3.0))])
        )]
    );
    let dead = projected(&runtime, View::Owner);
    assert_eq!(dead.entity_variable(DEAD_FLAG), Some(&Value::Bool(true)));
    // #384 starts at the 3 s (#9575 = 06FD's seconds, no overtime, scale 1).
    assert_eq!(dead.instance_variable(id, 384), Some(&Value::Float(3.0)));
    for state in [0, 3, 1, 32, 33] {
        assert!(dead.state(id, state).is_some(), "owner st{state}");
    }
    // The countdown is remote state 0: the others see it too.
    assert!(projected(&runtime, View::Observer).state(id, 1).is_some());
    // The death layer passed its kill cam test (rid64:
    // `!valueOr(mode.id(9541), true) || STU_68F68CD7(owner) || #11485`):
    // no graph writes the mode's #9541, `STU_68F68CD7` has no value (as on
    // the client) and #11485 is unset, so it takes the kill cam switch
    // (st21), not the plain 3 s wait (st33). With the game's body filter
    // (`{any 1, all 1}`) st21 is true: it times the kill cam (#2441 =
    // min(10.5, 0.7 · 3) = 2.1 s). It shares the killer's controller (sync
    // var #21709).
    let snapshot = runtime.snapshot().unwrap();
    let (&layer_id, layer) = snapshot
        .instances
        .iter()
        .find(|(_, instance)| instance.graph == 0x01cb)
        .expect("the death layer");
    let active = |raw: u16| layer.states.get(&raw).is_some_and(|state| state.active);
    assert!(active(21) && !active(33));
    assert_eq!(
        dead.instance_variable(layer_id, 21709),
        Some(&Value::Entity(killer_controller))
    );
    assert!(
        matches!(layer.variables.get(&2441), Some(&Value::Float(seconds)) if (seconds - 2.1).abs() < 1e-6),
        "{:?}",
        layer.variables.get(&2441)
    );

    // The count runs at 1 a second from the death's frame: 3000 ms is past
    // after 188 frames of 16 ms (187 make 2992 ms), when it sends `0685`
    // (`0221` the body's controller, `STU_DB742151`: the client's possessor
    // of the body, KillFeed.md "Client tools pass (2026-11-16)"; `03D9`
    // #22241 = 0, no respawn camera).
    for frame in 1..188 {
        runtime
            .component
            .advance_frame(FIRST_TICK + frame, &mut runtime.world)
            .unwrap();
        assert!(to_mode(&mut runtime, frame).is_empty(), "frame {frame}");
    }
    let counting = projected(&runtime, View::Owner);
    assert!(counting.state(id, 1).is_some());
    runtime
        .component
        .advance_frame(FIRST_TICK + 188, &mut runtime.world)
        .unwrap();
    assert_eq!(
        to_mode(&mut runtime, 188),
        [(
            0x0240_0000_0000_0685,
            Variables::from([
                (0x221, Value::Entity(spawn.controller)),
                (0x3d9, Value::Float(0.0))
            ])
        )]
    );
    let done = projected(&runtime, View::Owner);
    // Activated countdowns remain explicit off rows so the client ends them.
    for raw in [1, 32] {
        let state = done.state(id, raw).expect("the countdown's stopped row");
        assert!(!state.is_active(), "owner st{raw} is stopped");
    }
    assert_eq!(done.instance_variable(id, 384), Some(&Value::Float(0.0)));
    // Two frames after st21 began (st125), rid224 tells the killer's
    // controller's body (`STU_0AC15F78(#21709)`) of the kill: `17D9` with
    // the death's tags (#1605) and the credited body (#40).
    assert_eq!(
        to_killer,
        [(
            2,
            0x0240_0000_0000_17d9,
            Variables::from([
                (0x3d, Value::Array(Vec::new())),
                (0xbd, Value::Entity(killer))
            ])
        )]
    );
    // The kill cam stays off in the Range: 0.4 s after the death the layer
    // aborts it (rid62: 2.6 s left < 5.4), so st2 never begins.
    let snapshot = runtime.snapshot().unwrap();
    let layer = &snapshot.instances[&layer_id];
    assert!(layer.states.get(&2).is_none_or(|state| !state.active));
    // The death layer ran its kill cam test and kept the body's script.
    assert!(
        snapshot.diagnostics.is_empty(),
        "{:?}",
        snapshot.diagnostics
    );
}

/// A hero body as the match starts it, with the game identifier the
/// server sends every new body (`002D.025` {`0029` 0}, which turns on
/// `01C7`'s #2426e) and the ultimate generation variables `generation`.
fn charge_body(hero: u64, generation: Option<Variables>) -> (PlayerBodyRuntime, OwnerBodySpawn) {
    hero_body(hero, generation, None)
}

/// [`charge_body`], possessed by an AI entity of the hero's AI definition
/// playing at `difficulty` when one is given.
fn hero_body(
    hero: u64,
    generation: Option<Variables>,
    difficulty: Option<u64>,
) -> (PlayerBodyRuntime, OwnerBodySpawn) {
    hero_body_posed(hero, generation, difficulty, false)
}

/// [`hero_body`], with the body's live pose from the derived pose pack when
/// `posed` (as `SceneAssets` gives it in a match).
fn hero_body_posed(
    hero: u64,
    generation: Option<Variables>,
    difficulty: Option<u64>,
    posed: bool,
) -> (PlayerBodyRuntime, OwnerBodySpawn) {
    use lucy_content::{heroes::HeroCatalog, maps::GameMap};
    use lucy_core::tick::FIRST_TICK;

    let root = lucy_testkit::runtime_dir();
    let graphs =
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap());
    let heroes = HeroCatalog::load(root.join("data/game_heroes_174.json")).unwrap();
    let pools = crate::pools::PoolCatalog::from_graphs(&graphs)
        .unwrap()
        .hero_pools(hero)
        .unwrap();
    let ai = difficulty.map(|difficulty| AiControl {
        entity: 0x8000_7001,
        definition: graphs.ai_definitions().definition(hero).unwrap(),
        difficulty,
    });
    let spawn = OwnerBodySpawn {
        controller: 0xa000_0100,
        entity: 0xa000_0101,
        body_filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            crate::scene::team_bit(0).unwrap(),
            false,
        ),
        slot: 0,
        frame: FIRST_TICK,
        pose: Movement {
            position: GameMap::practice_range().spawn_point(0, 0).unwrap().0,
            ..Movement::default()
        },
        quanta: RETAIL_QUANTA,
        mode_random: 0.5,
        ai,
        respawn_held: false,
    };
    let factory = PlayerBodyFactory::prepare(
        graphs,
        Arc::new(CodecTable::client()),
        PRACTICE_RANGE_MODE,
        lucy_content::maps::PRACTICE_RANGE_RULESET,
        heroes.get(hero).unwrap(),
        Some(pools),
        false,
        BodyCombat {
            eyes: lucy_content::heroes::Eyes {
                standing: 1.55,
                crouched: 1.085,
            },
            pose: posed.then(|| {
                use crate::model_pose::body::{NATIVE_SWITCHES, PACK, PoseCatalog, PoseSource};
                let body = heroes.get(hero).unwrap().body;
                let catalog = Arc::new(PoseCatalog::load(root.join("data").join(PACK)).unwrap());
                Arc::new(PoseSource {
                    pose: catalog.body(body).unwrap(),
                    rest: crate::hitboxes::HitboxCatalog::load(
                        root.join("data/game_hitboxes_174.json"),
                    )
                    .unwrap()
                    .model_frames(body)
                    .unwrap(),
                    catalog,
                    switches: NATIVE_SWITCHES,
                    hit: None,
                })
            }),
        },
        Unknowns::Tolerate,
        generation,
        ModeBody::default(),
        spawn,
    )
    .unwrap();
    let mut runtime = factory.start(spawn).unwrap();
    runtime
        .receive_message(
            0,
            0x0240_0000_0000_002d,
            Variables::from([(0x29, Value::Asset(0))]),
        )
        .unwrap();
    (runtime, spawn)
}

fn charge_of(runtime: &PlayerBodyRuntime) -> f64 {
    use lucy_script::ultimate::ULT_CHARGE;
    match runtime.snapshot().unwrap().variables.get(&ULT_CHARGE) {
        Some(Value::Float(charge)) => *charge,
        other => panic!("charge {other:?}"),
    }
}

/// Run the body's first command frames after its spawn, `frames` × 16 ms.
fn run_frames(runtime: &mut PlayerBodyRuntime, spawn: OwnerBodySpawn, frames: u32) {
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    for frame in spawn.frame + 1..=spawn.frame + frames {
        runtime
            .advance(
                Command {
                    frame,
                    ..Command::default()
                },
                &mover,
                BodyStep::Posed,
            )
            .unwrap();
    }
}

/// Run the real `010A` landing native directly, below mover integration:
/// st3's onBegin emits `030:0208` even with no nearby enemies, then the
/// native attempt must retire so a later landing can emit it again.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn winstons_jump_landing_effect_repeats_without_a_damage_target() {
    const WINSTON: u64 = 0x02e0_0000_0000_0009;

    let (mut runtime, _) = hero_body(WINSTON, None, None);
    let instance = runtime
        .snapshot()
        .unwrap()
        .instances
        .iter()
        .find_map(|(&id, instance)| (instance.graph == 0x010a).then_some(id))
        .expect("Winston's Jump Pack root");
    let mut serials = Vec::new();
    for _ in 0..2 {
        assert!(
            runtime
                .component
                .begin_state(instance, 3, &mut runtime.world)
                .unwrap()
        );
        runtime.component.run_now(&mut runtime.world).unwrap();
        assert!(runtime.world.take_health_changes().is_empty());
        let snapshot = runtime.snapshot().unwrap();
        assert!(!snapshot.instances[&instance].states[&3].active);
        for action in &snapshot.frame_actions {
            if action.instance == instance && action.node == 17 && !serials.contains(&action.serial)
            {
                serials.push(action.serial);
            }
        }
    }
    assert_eq!(
        serials.len(),
        2,
        "one authored landing effect per activation"
    );
}

/// Slam's real search st60 carries slot55's custom seconds. Its empty
/// output still admits transition st62, aborting the search and beginning
/// the authored ground shockwave st44 without any invented timeout.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn doomfists_slam_ground_state_follows_an_empty_supported_search() {
    const DOOMFIST: u64 = 0x02e0_0000_0000_012f;
    let (mut runtime, spawn) = hero_body(DOOMFIST, None, None);
    // No enemy is nearby, but the native relation filter still needs its
    // searcher's body in the world to determine the owning team.
    runtime.set_target_candidates(&[standing(
        spawn.entity,
        0,
        spawn.entity & !0xff,
        spawn.pose.position,
    )]);
    runtime.world.take_health_changes();
    let instance = runtime
        .snapshot()
        .unwrap()
        .instances
        .iter()
        .find_map(|(&id, instance)| (instance.graph == 0x0b27).then_some(id))
        .expect("Doomfist's Slam root");
    assert!(
        runtime
            .component
            .begin_state(instance, 60, &mut runtime.world)
            .unwrap()
    );
    let targets = runtime.component.resolved_variable(
        instance,
        lucy_script::expr::Variable {
            scope: lucy_script::expr::Scope::Instance,
            id: 1182,
        },
    );
    assert_eq!(
        targets,
        Some(Value::Array(Vec::new())),
        "{:#?}",
        runtime.snapshot().unwrap().instances[&instance]
    );
    runtime.component.run_now(&mut runtime.world).unwrap();
    let snapshot = runtime.snapshot().unwrap();
    let slam = &snapshot.instances[&instance];
    assert!(!slam.states[&60].active);
    assert_eq!(slam.states[&62].activation, 1);
    assert_eq!(slam.states[&44].activation, 1);
    assert!(runtime.world.take_health_changes().is_empty());
}

#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn charge_requests_owner_records_from_its_first_ability_frame_without_a_collision_scene() {
    const REINHARDT: u64 = 0x02e0_0000_0000_0007;
    const ABILITY_1: u32 = 0x08;
    let (mut runtime, spawn) = charge_body(REINHARDT, None);
    run_frames(&mut runtime, spawn, 60);
    assert!(!runtime.owner_needs_records());
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    runtime
        .advance(
            Command {
                frame: spawn.frame + 61,
                buttons: ABILITY_1,
                ..Command::default()
            },
            &mover,
            BodyStep::Posed,
        )
        .unwrap();
    assert!(
        runtime.owner_needs_records(),
        "the first authored input override"
    );
    for offset in 1..=36 {
        runtime
            .advance(
                Command {
                    frame: spawn.frame + 61 + offset,
                    ..Command::default()
                },
                &mover,
                BodyStep::Posed,
            )
            .unwrap();
        assert!(runtime.owner_needs_records(), "wind-up frame {offset}");
    }
}

/// Wrecking Ball's Roll `1203` takes a whole mover component
/// (`STU_ED2B22BD`), not a speed scale, and gives the body's own back.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn wrecking_balls_roll_selects_and_releases_its_authored_mover_profile() {
    const BALL: u64 = 0x02e0_0000_0000_01ca;
    let (mut runtime, spawn) = charge_body(BALL, None);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    // Shift (command bit 8) toggles Roll on its press.
    let press = |runtime: &mut PlayerBodyRuntime, frames: std::ops::RangeInclusive<u32>| {
        for offset in frames.clone() {
            runtime
                .advance(
                    Command {
                        frame: spawn.frame + offset,
                        buttons: if offset == *frames.start() { 8 } else { 0 },
                        ..Command::default()
                    },
                    &mover,
                    BodyStep::Posed,
                )
                .unwrap();
        }
    };
    run_frames(&mut runtime, spawn, 64);
    assert!(runtime.movement_modifiers().unwrap().profiles.is_empty());
    press(&mut runtime, 65..=160);
    let profiles = &runtime.movement_modifiers().unwrap().profiles;
    assert_eq!(profiles.len(), 1, "Roll must hold exactly one profile");
    let settings = profiles.values().next().unwrap().profile.settings();
    assert_eq!(settings.run_forward, 10.0);
    assert_eq!(settings.run_backward, 10.0);
    assert_eq!(settings.run_strafe, 10.0);
    assert_eq!(settings.stand_radius, 0.5);
    // 0x7FF789ACF400 raises the authored 2.0 to radius * 2.1 + pogo in
    // float32.
    assert_eq!(settings.stand_height, f64::from(0.5_f32 * 2.1_f32 + 1.0));
    assert_eq!(settings.stand_pogo, 1.0);
    assert_eq!(settings.accel_ground, 4.0);
    assert_eq!(settings.accel_air, 2.0);
    assert_eq!(settings.decel_air_base, 0.0);
    press(&mut runtime, 161..=256);
    assert!(runtime.movement_modifiers().unwrap().profiles.is_empty());
}

/// 012F st93 writes #1165 into mover eye offset; the graph chases it
/// from0 to-.5 in Sentry and back to0 in Recon.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn bastions_configuration_graph_drives_and_restores_its_eye_offset() {
    const BASTION: u64 = 0x02e0_0000_0000_0015;
    let (mut runtime, spawn) = charge_body(BASTION, None);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    run_frames(&mut runtime, spawn, 64);
    assert_eq!(runtime.world.eye_offset, 0.0);
    for (start, end, offset) in [(65, 160, -0.5), (161, 256, 0.0)] {
        for frame in start..=end {
            runtime
                .advance(
                    Command {
                        frame: spawn.frame + frame,
                        buttons: if frame == start { 8 } else { 0 },
                        ..Command::default()
                    },
                    &mover,
                    BodyStep::Posed,
                )
                .unwrap();
        }
        assert_eq!(runtime.world.eye_offset, offset);
        let snapshot = runtime.component.snapshot().unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        runtime.encoder().project(snapshot, View::Owner).unwrap();
        runtime.encoder().project(snapshot, View::Observer).unwrap();
    }
}

/// Storm Bow `00B9` st7 chases #677 toward 1 at 1.375/s; release captures
/// it in #18954 before st4 fires at 25 + 85 * charge metres per second.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn hanzos_storm_bow_arrow_speed_follows_the_authored_draw_charge() {
    const HANZO: u64 = 0x02e0_0000_0000_0005;
    let (mut runtime, spawn) = charge_body(HANZO, None);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let mut last_frame = spawn.frame;
    for held_frames in [13, 38, 63] {
        // Let the initial raise or the preceding shot recover. Reuse the
        // same body so a previous draw cannot silently seed the next one.
        run_frames(
            &mut runtime,
            OwnerBodySpawn {
                frame: last_frame,
                ..spawn
            },
            64,
        );
        let first = last_frame + 65;
        last_frame = first + held_frames;
        for frame in first..first + held_frames {
            let command = Command {
                frame,
                buttons: lucy_wire::commands::FIRE,
                ..Command::default()
            };
            runtime.advance(command, &mover, BodyStep::Posed).unwrap();
            assert!(runtime.take_shots(Some(command), &mover).is_empty());
        }
        let release = Command {
            frame: last_frame,
            ..Command::default()
        };
        runtime.advance(release, &mover, BodyStep::Posed).unwrap();
        let snapshot = runtime.snapshot().unwrap();
        let (&bow_id, bow) = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x00b9)
            .expect("Storm Bow");
        let charge = ((held_frames * FRAME_MS as u32) as f32 * 0.001 * 1.375).min(1.0);
        assert_eq!(
            bow.variables.get(&677),
            Some(&Value::Float(f64::from(charge)))
        );
        assert_eq!(
            bow.variables.get(&18954),
            Some(&Value::Float(f64::from(charge)))
        );
        let owner = runtime.encoder().project(snapshot, View::Owner).unwrap();
        // The owner must retain the controller that starts its local reticle.
        assert!(owner.state(bow_id, 78).is_some());
        assert_eq!(owner.entity_variable(253), Some(&Value::Float(200.0)));
        let shots = runtime.take_shots(Some(release), &mover);
        let [PosedShot::Projectile(arrow)] = shots.as_slice() else {
            panic!(
                "hold={held_frames}: expected one arrow, got {} shots",
                shots.len()
            );
        };
        assert_eq!(
            arrow.ballistics.speed,
            f64::from(25.0_f32 + 85.0_f32 * charge),
            "hold={held_frames}"
        );
    }
}

/// Graph `0B8B` charges the ultimate: its server-only loop adds 5 points
/// after each 1 s Wait once `01C7` turned #2426e on (from `002D.025`); the
/// damage the body dealt (`0012.025`) to a hostile body adds its amount,
/// to an ally or to itself nothing (rid28, `STU_A58C1E63`); healing done
/// (`0044.025`) adds its amount; a direct grant (`00EB.025`, Mercy's staff
/// `006B` rid189 among eight senders) adds its amount. Nothing in Rust adds
/// to it.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn the_charge_graph_charges_soldier_s_ultimate() {
    use lucy_script::{
        ultimate::{Dealt, dealt_message},
        weapons::DamageTags,
    };

    const ENEMY: u32 = 0xa000_0301;
    const ALLY: u32 = 0xa000_0401;
    /// Training Bot (`02ED.06C`), which `0B8B` rid45 admits.
    const TRAINING_BOT_TAG: u64 = 0x06c0_0000_0000_02ed;
    /// Pool names: Adaptive Shield's (`1566` st6) and The Best Defense's
    /// (`0DF3` st0, `249D`).
    const ADAPTIVE_SHIELD: u64 = 0x0d80_0000_0000_3ebb;
    const BEST_DEFENSE: u64 = 0x0d80_0000_0000_249d;
    let (mut runtime, spawn) = charge_body(SOLDIER, None);
    assert_eq!(
        runtime.snapshot().unwrap().variables.get(&2426),
        Some(&Value::Bool(true))
    );
    assert_eq!(charge_of(&runtime), 0.0);
    // 130 frames are 2.08 s: two of the loop's Waits.
    run_frames(&mut runtime, spawn, 130);
    assert_eq!(charge_of(&runtime), 10.0);

    let body = |entity, team| TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: BodyPossession::same(Some(entity)),
        team: Some(team),
        dead: false,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            0x80_0000 << team,
            false,
        ),
        controller: None,
        player: None,
        ai: true,
        ai_control: None,
        feet: [0.0; 3],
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
    };
    runtime.set_target_candidates(&[body(ENEMY, 1), body(ALLY, 0)]);
    let deal = |runtime: &mut PlayerBodyRuntime, target, amount, heal, drained: &[(u64, f64)]| {
        runtime.set_victim_tags(target, BTreeSet::from([TRAINING_BOT_TAG]));
        let dealt = if heal {
            Dealt::Healing
        } else {
            Dealt::Damage { critical: false }
        };
        let (message, parameters) =
            dealt_message(target, amount, &DamageTags::NONE, dealt, drained);
        runtime
            .receive_message(spawn.entity, message, parameters)
            .unwrap();
    };
    deal(&mut runtime, ENEMY, 100.0, false, &[]);
    assert_eq!(charge_of(&runtime), 110.0, "damage to an enemy");
    // What Wrecking Ball's Adaptive Shield (`3EBB.01C`) soaked charges
    // nothing (rid72, rid73); another named pool's loss counts.
    deal(
        &mut runtime,
        ENEMY,
        100.0,
        false,
        &[(ADAPTIVE_SHIELD, 40.0)],
    );
    assert_eq!(charge_of(&runtime), 170.0, "damage less the shield's");
    deal(&mut runtime, ENEMY, 100.0, false, &[(BEST_DEFENSE, 40.0)]);
    assert_eq!(charge_of(&runtime), 270.0, "another pool's loss");
    deal(&mut runtime, ALLY, 100.0, false, &[]);
    deal(&mut runtime, spawn.entity, 100.0, false, &[]);
    assert_eq!(charge_of(&runtime), 270.0, "damage to an ally or himself");
    deal(&mut runtime, ALLY, 50.0, true, &[]);
    assert_eq!(charge_of(&runtime), 320.0, "healing done");
    runtime
        .receive_message(
            spawn.entity,
            0x0240_0000_0000_00eb,
            Variables::from([(0x2a, Value::Float(120.0))]),
        )
        .unwrap();
    assert_eq!(charge_of(&runtime), 440.0, "a direct grant");
    // The meter stops at the cost.
    deal(&mut runtime, ENEMY, 5000.0, false, &[]);
    assert_eq!(charge_of(&runtime), 2310.0);
}

/// Doomfist's passive The Best Defense (`0DDD`, `vm/play.rs`
/// `BEST_DEFENSE`): each damage his abilities deal to an enemy hero
/// (`0012.025` with the slam's tag `245A`) plays `0DF3` on him, whose st0
/// is a temporary shields pool of 30 named `249D` (component 51 shields
/// slot, byte 16 set); grants stop at the 150 cap (`0DDD` rid8, `0DF3`
/// rid3, with the named pool read as the shields' sum). A second after the
/// last grant `0DDD` st1 drains the named pools 3 a second; a pool that runs
/// out goes, its `0DF3` instance exiting. Damage takes the temporary pool
/// first, and heals never refill it.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn doomfists_passive_grants_temporary_shields_that_drain() {
    use lucy_script::{
        ultimate::{Dealt, dealt_message},
        vitals::{Death, PoolKind},
        weapons::DamageTags,
    };
    use lucy_wire::entity::{ComponentValue, POOLS, SHIELDS_POOL};

    const DOOMFIST: u64 = 0x02e0_0000_0000_012f;
    const ENEMY: u32 = 0xa000_0301;
    /// Seismic Slam's damage tag (`0B27` st42's first).
    const SLAM: u64 = 0x0d80_0000_0000_245a;
    const BEST_DEFENSE: u32 = 0x0ddd;
    let (mut runtime, spawn) = charge_body(DOOMFIST, None);
    runtime.set_target_candidates(&[TargetCandidate {
        published_hero: None,
        entity: ENEMY,
        velocity: None,
        possession: BodyPossession::same(Some(ENEMY)),
        team: Some(1),
        dead: false,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x100_0000, false),
        controller: None,
        player: None,
        ai: false,
        ai_control: None,
        feet: [0.0; 3],
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        spawned: Vec::new(),
        movement_parent: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
    }]);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let mut frame = spawn.frame;
    let mut run = |runtime: &mut PlayerBodyRuntime, frames: u32| {
        for _ in 0..frames {
            frame += 1;
            runtime
                .advance(
                    Command {
                        frame,
                        ..Command::default()
                    },
                    &mover,
                    BodyStep::Posed,
                )
                .unwrap();
        }
    };
    let deal = |runtime: &mut PlayerBodyRuntime| {
        let tags: DamageTags = [SLAM].into_iter().collect();
        let (message, parameters) =
            dealt_message(ENEMY, 50.0, &tags, Dealt::Damage { critical: false }, &[]);
        runtime
            .receive_message(spawn.entity, message, parameters)
            .unwrap();
    };
    let shields =
        |runtime: &PlayerBodyRuntime| runtime.world.vitals.amount(Some(PoolKind::Shields), false);
    let grants = |runtime: &PlayerBodyRuntime| {
        let snapshot = runtime.snapshot().unwrap();
        snapshot
            .instances
            .values()
            .filter(|instance| instance.graph == 0x0df3)
            .count()
    };
    run(&mut runtime, 10);
    assert_eq!(shields(&runtime), 0.0);
    deal(&mut runtime);
    run(&mut runtime, 1);
    assert_eq!(shields(&runtime), 30.0);
    assert_eq!(grants(&runtime), 1);
    let record = match &runtime.world.vitals.component().fields[SHIELDS_POOL * POOLS] {
        Some(ComponentValue::Blob20(record)) => *record,
        other => panic!("{other:?}"),
    };
    assert_eq!(record[8..12], 30f32.to_le_bytes());
    assert_eq!(record[16..], [1, 1, 0, 1]);
    // Five more grants reach the cap; a seventh grants nothing.
    for _ in 0..6 {
        deal(&mut runtime);
        run(&mut runtime, 1);
    }
    assert_eq!(shields(&runtime), 150.0);
    assert_eq!(grants(&runtime), 5);
    // Damage takes them first; a heal doesn't refill them.
    let hit = Death {
        time: 0.0,
        frame: spawn.frame,
        killer: ENEMY,
    };
    runtime.world.vitals.damage(40.0, hit);
    assert_eq!(shields(&runtime), 110.0);
    assert_eq!(
        runtime.world.vitals.amount(Some(PoolKind::Health), false),
        250.0
    );
    runtime.world.vitals.heal(100.0);
    assert_eq!(shields(&runtime), 110.0);
    // No drain within a second of the last grant (`0DDD` st0, 1 s).
    run(&mut runtime, 40);
    assert_eq!(shields(&runtime), 110.0);
    run(&mut runtime, 63);
    let draining = shields(&runtime);
    assert!(draining < 110.0, "{draining}");
    // Then 3 a second: 125 frames are 2 s.
    run(&mut runtime, 125);
    let left = shields(&runtime);
    assert!((draining - left - 6.0).abs() < 1e-6, "{draining} {left}");
    assert!(
        runtime
            .snapshot()
            .unwrap()
            .instances
            .values()
            .any(|instance| instance.graph == BEST_DEFENSE)
    );
    // All of it drains away, and the grants' instances exit.
    run(&mut runtime, 63 * 40);
    assert_eq!(shields(&runtime), 0.0);
    assert_eq!(grants(&runtime), 0);
}

/// D.Va's pilot (`040A`, a cost of 319.2) charges by `0B8B`'s loop as
/// every hero does: kjs saw this loop start on her bodies only, and the
/// server's own passive stood down for it; here it is the only passive.
/// The ruleset key `32E0` (#13024e, `0B8B` rid66 from the Entry rid69)
/// fills the meter at spawn.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn the_charge_graph_charges_d_va_and_fills_on_its_ruleset_key() {
    const DVA: u64 = 0x02e0_0000_0000_007a;
    let (mut runtime, spawn) = charge_body(DVA, None);
    run_frames(&mut runtime, spawn, 130);
    assert_eq!(charge_of(&runtime), 10.0);

    let full = Variables::from([(13024, Value::Bool(true))]);
    let (runtime, _) = charge_body(SOLDIER, Some(full));
    assert_eq!(charge_of(&runtime), 2310.0);
}

/// Exercise the installed rifle's real firing instance, not a synthetic
/// predicate node. Ana's direct predicate admits enemies and wounded allies.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn anas_real_rifle_shot_retains_its_live_target_predicate() {
    use lucy_content::heroes::ANA;
    use lucy_script::weapons::HitFilterPath;

    let (mut runtime, spawn) = charge_body(ANA, None);
    let ally = spawn.entity + 0x100;
    let enemy = spawn.entity + 0x200;
    let mut patient = standing(ally, 0, ally & !0xff, spawn.pose.position);
    let mut vitals = lucy_script::vitals::Vitals::empty();
    vitals
        .add_pool(lucy_script::vitals::PoolKind::Health, 200.0, 100.0)
        .unwrap();
    patient.health = Some(vitals.health_snapshot());
    let enemy = standing(enemy, 1, enemy & !0xff, spawn.pose.position);
    runtime.set_target_candidates(&[
        standing(spawn.entity, 0, spawn.controller, spawn.pose.position),
        patient,
        enemy,
    ]);
    // Reuse the existing real-weapon fixture's 64-frame raise allowance.
    run_frames(&mut runtime, spawn, 64);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let command = Command {
        frame: spawn.frame + 65,
        buttons: lucy_wire::commands::FIRE,
        ..Command::default()
    };
    runtime.advance(command, &mover, BodyStep::Posed).unwrap();
    let shots = runtime.take_shots(Some(command), &mover);
    let [PosedShot::Projectile(projectile)] = shots.as_slice() else {
        panic!("Ana's actual unscoped volley: {} shots", shots.len())
    };
    let shot = projectile.shot;
    for (candidate, expected) in [(ally, true), (spawn.entity + 0x200, true)] {
        assert_eq!(
            runtime.component.passes_weapon_filter(
                &shot,
                HitFilterPath::Direct,
                candidate,
                &mut runtime.world,
            ),
            Ok(expected),
            "{shot:?}, candidate {candidate:08X}"
        );
    }
    // The original server fixture's 8 m dart flight at authored 125 m/s
    // takes ceil(8 / 125 / 0.016) = 4 frames. Test the delayed callback too.
    assert_eq!(projectile.ballistics.speed, 125.0);
    run_frames(
        &mut runtime,
        OwnerBodySpawn {
            frame: command.frame,
            ..spawn
        },
        4,
    );
    for candidate in [ally, spawn.entity + 0x200] {
        assert!(
            runtime.passes_weapon_filter(&shot, HitFilterPath::Direct, candidate),
            "{shot:?}, delayed candidate {candidate:08X}"
        );
    }
    // Keep the contact kernel and descriptor in the check; a predicate
    // accepted in isolation must also survive actual dart admission.
    for (candidate, relation) in [
        (ally, crate::hitscan::TargetRelation::Ally),
        (spawn.entity + 0x200, crate::hitscan::TargetRelation::Enemy),
    ] {
        let target = crate::hitscan::ActorTarget {
            entity: candidate,
            relation,
            pose: crate::hitscan::TargetPose {
                feet: std::array::from_fn(|axis| {
                    projectile.origin[axis] + projectile.direction[axis] * 8.0
                        - if axis == 1 { 1.2 } else { 0.0 }
                }),
                height: 1.8,
                radius: 0.4,
                eye: 1.6,
                yaw: 0.0,
                shapes: None,
            },
        };
        let mut flight = crate::projectile_flight::ProjectileFlight::new(
            projectile.ballistics.clone(),
            projectile.origin,
            crate::weapon_spread::lifted(projectile.direction, projectile.lift),
            Some(shot.frame),
        )
        .unwrap();
        flight.set_source(shot);
        let step = flight
            .advance(
                shot.frame + 4,
                &[target],
                |hit, entity| {
                    hit.and_then(|hit| hit.filter)
                        .is_none_or(|path| runtime.passes_weapon_filter(&shot, path, entity))
                },
                |_, _, _, _, _| Ok(None),
            )
            .unwrap();
        let [impact] = step.impacts.as_slice() else {
            panic!("{relation:?}: {:?}", step.impacts)
        };
        assert_eq!(impact.entity, candidate);
        assert_eq!(impact.damage, 70.0);
    }
}

/// Ana's Nano Boost through her own graph `0B9E`, as the user presses it:
/// with a full meter (the ruleset key `32E0`), ABILITY_3 (command bit 0x20,
/// logical button 37) begins st0's ability; st6 searches a 10° cone
/// (`10 × #9602e`, the hero setting NANO BOOST SENSITIVITY at its default
/// 1, which her body starts with: `lucy_content::hero_settings`) 40 m
/// along her aim from her eye for the ally nearest her crosshair; rid80
/// takes him into `#8070`, and after st11's 0.13 s st12 puts the aura
/// `0269` on him (its graph `0B9F` is
/// `nano_boost_halves_the_damage_a_bot_takes_and_boosts_what_it_deals`).
/// The cone holds two allies: the one 0.3 m beside her aim at 20 m covers
/// her crosshair and wins over the nearer one 0.6 m aside at 10 m (the
/// scoring `m_84E5DE4E`: the screen distance to the crosshair, then 1 % of
/// the distance over 40 m; the limit `m_C39691D9` 1); a third 2 m aside at
/// 10 m (11°) is out of the 5° half-angle, and an enemy straight ahead never
/// counts. The caster criteria `1FDD` must survive the world's admission
/// gate with the graph's audience, and resolve to Ana's authored line.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn anas_ultimate_puts_nano_boost_on_the_ally_in_her_sights() {
    use lucy_content::heroes::ANA;
    use lucy_script::vm::AuraChange;

    const NANO_BOOST: u64 = 0x04a0_0000_0000_0269;
    const ABILITY_3: u32 = 0x20;
    const FAR_ALLY: u32 = 0xa000_0201;
    const NEAR_ALLY: u32 = 0xa000_0301;
    const WIDE_ALLY: u32 = 0xa000_0501;
    const ENEMY: u32 = 0xa000_0401;
    let full = Variables::from([(13024, Value::Bool(true))]);
    let (mut runtime, spawn) = hero_body(ANA, Some(full), None);
    let [x, y, z] = spawn.pose.position;
    // She looks along +z (yaw 0, level).
    runtime.set_target_candidates(&[
        standing(spawn.entity, 0, spawn.controller, spawn.pose.position),
        standing(ENEMY, 1, 0xa000_0400, [x, y, z + 5.0]),
        standing(WIDE_ALLY, 0, 0xa000_0500, [x + 2.0, y, z + 10.0]),
        standing(NEAR_ALLY, 0, 0xa000_0300, [x + 0.6, y, z + 10.0]),
        standing(FAR_ALLY, 0, 0xa000_0200, [x + 0.3, y, z + 20.0]),
    ]);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let mut auras = Vec::new();
    let mut criteria = Vec::new();
    // One press at frame 30, then 60 frames (0.96 s) for st11's 0.13 s.
    for frame in spawn.frame + 1..=spawn.frame + 90 {
        let buttons = if frame == spawn.frame + 30 {
            ABILITY_3
        } else {
            0
        };
        runtime
            .advance(
                Command {
                    frame,
                    buttons,
                    ..Command::default()
                },
                &mover,
                BodyStep::Posed,
            )
            .unwrap();
        auras.extend(runtime.take_aura_changes());
        criteria.extend(
            runtime
                .take_criteria()
                .into_iter()
                .map(|raised| (frame, raised)),
        );
    }
    let applied: Vec<_> = auras
        .iter()
        .filter_map(|change| match change {
            AuraChange::Apply { target, aura, .. } => Some((*target, *aura)),
            AuraChange::Renew { .. } | AuraChange::Remove { .. } => None,
        })
        .collect();
    assert_eq!(
        applied,
        [(FAR_ALLY, NANO_BOOST)],
        "assumptions: {:#?}",
        runtime.snapshot().unwrap().assumptions
    );
    let [(frame, raised)]: [_; 1] = criteria
        .into_iter()
        .filter(|(_, raised)| raised.identifier == 0x0d80_0000_0000_1fdd)
        .collect::<Vec<_>>()
        .try_into()
        .expect("one caster line for one Nano Boost application");
    assert_eq!(raised.target, spawn.entity);
    assert_eq!(raised.audience, Some(vec![spawn.entity, FAR_ALLY]));
    let voice = runtime
        .answer_criteria(raised, frame)
        .expect("the caster's retail voice set answers the graph's criterion");
    assert_eq!(
        (voice.speaker, voice.stimulus, voice.line, voice.audience),
        (
            spawn.entity,
            0x0ee0_0000_0000_0678,
            0x0760_0000_0000_8596,
            Some(vec![spawn.entity, FAR_ALLY]),
        )
    );
}

/// Infra-Sight (`0067` st1) holds aura `0015` on an enemy for its 15 s;
/// the aura's own limit is 5 s, which ends it on a body that never hears
/// from the state again.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn infra_sight_holds_its_aura_past_the_auras_own_limit() {
    use lucy_content::heroes::WIDOWMAKER;

    const ULTIMATE: u32 = 0x20;
    const ENEMY: u32 = 0xa000_0201;
    const INFRA_SIGHT: u64 = 0x04a0_0000_0000_0015;
    let full = Variables::from([(13024, Value::Bool(true))]);
    let (mut widow, spawn) = hero_body(WIDOWMAKER, Some(full), None);
    let (mut held, _) = hero_body(SOLDIER, None, None);
    let (mut forgotten, _) = hero_body(SOLDIER, None, None);
    let [x, y, z] = spawn.pose.position;
    let mut enemy = standing(ENEMY, 1, 0xa000_0200, [x, y, z + 20.0]);
    // The search leaves out bodies with some tags.
    enemy.tags = Some(Arc::new(BTreeSet::new()));
    widow.set_target_candidates(&[
        standing(spawn.entity, 0, spawn.controller, spawn.pose.position),
        enemy,
    ]);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let marked = |runtime: &PlayerBodyRuntime| {
        runtime
            .snapshot()
            .unwrap()
            .instances
            .values()
            .any(|instance| instance.graph == 0x006a)
    };
    // The frames each body wore the aura.
    let mut worn = [0, 0];
    let mut applied = 0;
    for frame in spawn.frame + 1..=spawn.frame + 1100 {
        for (runtime, buttons) in [
            (
                &mut widow,
                if frame == spawn.frame + 30 {
                    ULTIMATE
                } else {
                    0
                },
            ),
            (&mut held, 0),
            (&mut forgotten, 0),
        ] {
            runtime
                .advance(
                    Command {
                        frame,
                        buttons,
                        ..Command::default()
                    },
                    &mover,
                    BodyStep::Posed,
                )
                .unwrap();
        }
        for change in widow.take_aura_changes() {
            assert_eq!(change.host(), ENEMY);
            if let AuraChange::Apply { aura, .. } = change {
                assert_eq!(aura, INFRA_SIGHT);
                applied += 1;
                forgotten.change_aura(&change).unwrap();
            }
            held.change_aura(&change).unwrap();
        }
        worn[0] += u32::from(marked(&held));
        worn[1] += u32::from(marked(&forgotten));
    }
    assert_eq!(
        applied,
        1,
        "assumptions: {:#?}",
        widow.snapshot().unwrap().assumptions
    );
    // 15 s and 5 s in 16 ms frames.
    assert!((937..=940).contains(&worn[0]), "{worn:?}");
    assert!((312..=314).contains(&worn[1]), "{worn:?}");
}

/// The other auras with a 5 s limit that a state may hold for longer
/// (Mercy's beams, Sonic Arrow) run the same way on the body that has them.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn held_auras_with_a_limit_end_only_without_renewal() {
    use lucy_script::vm::AuraSource;

    const HOLDER: u32 = 0xa000_0201;
    let source = AuraSource {
        entity: HOLDER,
        instance: 1,
        state: 1,
        activation: 1,
    };
    for (aura, graph) in [
        (0x04a0_0000_0000_0016, 0x006c),
        (0x04a0_0000_0000_0019, 0x0079),
        (0x04a0_0000_0000_003e, 0x010e),
    ] {
        for renews in [false, true] {
            let (mut runtime, spawn) = hero_body(SOLDIER, None, None);
            let target = spawn.entity;
            runtime
                .change_aura(&AuraChange::Apply {
                    source: Some(source),
                    host: target,
                    target,
                    aura,
                    instigator: HOLDER,
                    creator: HOLDER,
                    parameters: Vec::new(),
                })
                .unwrap();
            let runs = |runtime: &PlayerBodyRuntime| {
                runtime
                    .snapshot()
                    .unwrap()
                    .instances
                    .values()
                    .any(|instance| instance.graph == graph)
            };
            assert!(runs(&runtime), "{aura:#x}");
            // 3.2 s, then as much again.
            run_frames(&mut runtime, spawn, 200);
            assert!(runs(&runtime), "{aura:#x}");
            if renews {
                runtime
                    .change_aura(&AuraChange::Renew {
                        source,
                        host: target,
                        target,
                        aura,
                    })
                    .unwrap();
            }
            run_frames(
                &mut runtime,
                OwnerBodySpawn {
                    frame: spawn.frame + 200,
                    ..spawn
                },
                200,
            );
            assert_eq!(runs(&runtime), renews, "{aura:#x}");
        }
    }
}

/// A standing body in a body's target search.
fn standing(entity: u32, team: u8, controller: u32, feet: [f64; 3]) -> TargetCandidate {
    TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: BodyPossession::same(Some(entity)),
        team: Some(team),
        dead: false,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            0x80_0000 << team,
            false,
        ),
        controller: Some(controller),
        player: Some(controller),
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

/// Reinhardt's hammer (`0048`) and Brigitte's flail (`1248`) hit an enemy
/// 3 m ahead once a swing: their moving searches find him after their
/// ModifyHealth began. The attack button goes down once the weapon draw
/// (`0015` st18, 0.5 s) gave the action priority back.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn hammer_and_flail_hurt_an_enemy_ahead() {
    const ENEMY: u32 = 0xa000_0401;
    const DRAW: u32 = 500_u32.div_ceil(FRAME_MS as u32);
    for (hero, damage) in [(0x02e0_0000_0000_0007, 85.0), (0x02e0_0000_0000_0195, 35.0)] {
        let (mut runtime, spawn) = hero_body(hero, None, None);
        let [x, y, z] = spawn.pose.position;
        runtime.set_target_candidates(&[
            standing(spawn.entity, 0, spawn.controller, spawn.pose.position),
            standing(ENEMY, 1, 0xa000_0400, [x, y, z + 3.0]),
        ]);
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            spawn.pose.position,
            0,
            0x18,
        )
        .unwrap();
        let hits = (spawn.frame + 1..=spawn.frame + 120).find_map(|frame| {
            let command = Command {
                frame,
                buttons: if frame > spawn.frame + DRAW {
                    lucy_wire::commands::FIRE
                } else {
                    0
                },
                ..Command::default()
            };
            runtime.advance(command, &mover, BodyStep::Posed).unwrap();
            let hits: Vec<_> = runtime
                .take_shots(Some(command), &mover)
                .into_iter()
                .filter_map(|shot| match shot {
                    PosedShot::Health(change) => Some((change.target, change.amount)),
                    _ => None,
                })
                .collect();
            (!hits.is_empty()).then_some(hits)
        });
        assert_eq!(hits, Some(vec![(ENEMY, damage)]), "hero {hero:016X}");
    }
}

#[test]
fn published_hero_metadata_reaches_the_existing_body_world_snapshot() {
    const CASTER: u32 = 0xa000_0201;
    let (factory, spawn) = fixture_body_factory();
    let mut runtime = factory.start(spawn).unwrap();
    for published_hero in [None, Some(None), Some(Some(SOLDIER))] {
        let mut candidate = standing(CASTER, 0, 0xa000_0200, [0.0; 3]);
        candidate.published_hero = published_hero;
        runtime.set_target_candidates(&[candidate]);
        let published = runtime.world.targets.as_deref().unwrap();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].entity, CASTER);
        assert_eq!(published[0].published_hero, published_hero);
    }
}

/// Zenyatta's Orb of Harmony through his own graph `02F3`, as Ana's Nano
/// Boost: ABILITY_1 (command bit 0x08, logical button 35, as
/// `STU_D3685C04` is false) goes down in st1, st14 searches a 10° cone
/// (`10 × #9596e`, ORB OF HARMONY SENSITIVITY at its default 1, which his
/// body starts with) for the ally nearest his crosshair, and rid23 makes
/// him the orb's target `#1606`, which st9's chase flies the orb to. With
/// the setting null the cone was `10 × null` and found nobody, so the
/// server's orb stayed home while the client's flew.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn zenyattas_harmony_orb_goes_to_the_ally_in_his_sights() {
    const ZENYATTA: u64 = 0x02e0_0000_0000_0020;
    const ABILITY_1: u32 = 0x08;
    const ALLY: u32 = 0xa000_0201;
    const WIDE_ALLY: u32 = 0xa000_0301;
    let (mut runtime, spawn) = charge_body(ZENYATTA, None);
    let [x, y, z] = spawn.pose.position;
    // He looks along +z; the wide ally is 11° off his aim, out of the 5°
    // half-angle.
    runtime.set_target_candidates(&[
        standing(spawn.entity, 0, spawn.controller, spawn.pose.position),
        standing(WIDE_ALLY, 0, 0xa000_0300, [x + 2.0, y, z + 10.0]),
        standing(ALLY, 0, 0xa000_0200, [x + 0.3, y, z + 15.0]),
    ]);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    for frame in spawn.frame + 1..=spawn.frame + 60 {
        let buttons = if frame == spawn.frame + 30 {
            ABILITY_1
        } else {
            0
        };
        runtime
            .advance(
                Command {
                    frame,
                    buttons,
                    ..Command::default()
                },
                &mover,
                BodyStep::Posed,
            )
            .unwrap();
    }
    let snapshot = runtime.snapshot().unwrap();
    let harmony = snapshot
        .instances
        .values()
        .find(|instance| instance.graph == 0x02f3)
        .unwrap();
    assert_eq!(
        harmony.variables.get(&1606),
        Some(&Value::Entity(ALLY)),
        "assumptions: {:#?}",
        snapshot.assumptions
    );
}

#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn mercys_staff_acquires_and_beams_a_human_players_ally() {
    const MERCY: u64 = 0x02e0_0000_0000_0004;
    const ALLY: u32 = 0xa000_0201;
    const ENEMY: u32 = 0xa000_0301;
    const WIDE: u32 = 0xa000_0401;
    let (mut runtime, spawn) = charge_body(MERCY, None);
    let [x, y, z] = spawn.pose.position;
    runtime.set_target_candidates(&[
        standing(spawn.entity, 0, spawn.controller, spawn.pose.position),
        standing(ENEMY, 1, 0xa000_0300, [x, y, z + 5.0]),
        standing(WIDE, 0, 0xa000_0400, [x + 10.0, y, z + 5.0]),
        standing(ALLY, 0, 0xa000_0200, [x, y, z + 10.0]),
    ]);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let mut applied = Vec::new();
    for frame in spawn.frame + 1..=spawn.frame + 90 {
        runtime
            .advance(
                Command {
                    frame,
                    buttons: if frame >= spawn.frame + 30 { 1 } else { 0 },
                    ..Command::default()
                },
                &mover,
                BodyStep::Posed,
            )
            .unwrap();
        applied.extend(
            runtime
                .take_aura_changes()
                .into_iter()
                .filter_map(|change| match change {
                    AuraChange::Apply { target, aura, .. } => Some((target, aura)),
                    AuraChange::Renew { .. } | AuraChange::Remove { .. } => None,
                }),
        );
    }
    let snapshot = runtime.snapshot().unwrap();
    let (&id, _) = snapshot
        .instances
        .iter()
        .find(|(_, instance)| instance.graph == 0x006b)
        .unwrap();
    let targets = |variable| {
        runtime.component.resolved_variable(
            id,
            lucy_script::expr::Variable {
                scope: lucy_script::expr::Scope::Instance,
                id: variable,
            },
        )
    };
    assert_eq!(
        targets(375),
        Some(Value::Array(vec![Value::Entity(ALLY)])),
        "acquisition; assumptions: {:#?}",
        snapshot.assumptions
    );
    assert_eq!(
        targets(468),
        Some(Value::Array(vec![Value::Entity(ALLY)])),
        "retention; assumptions: {:#?}",
        snapshot.assumptions
    );
    assert_eq!(
        applied,
        [(ALLY, 0x04a0_0000_0000_0019)],
        "beam; assumptions: {:#?}",
        snapshot.assumptions
    );
}

/// Both authored orb graphs clear #1606 from the foreign kind0 health guard.
/// Keep the target present (and its dead flag false) to isolate that guard
/// from destruction, existence and alternate death-status predicates.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn zenyattas_orbs_clear_a_present_target_when_its_health_reaches_zero() {
    use lucy_script::vitals::{Death, Vitals};

    const ZENYATTA: u64 = 0x02e0_0000_0000_0020;
    const TARGET: u32 = 0xa000_0201;
    for (graph, button, team) in [(0x02f3, 0x08, 0), (0x0176, 0x10, 1)] {
        let (mut runtime, spawn) = charge_body(ZENYATTA, None);
        let [x, y, z] = spawn.pose.position;
        let mut vitals = Vitals::new(200.0, 0.0, 0.0);
        let target = |health| {
            let mut target = standing(TARGET, team, 0xa000_0200, [x + 0.3, y, z + 15.0]);
            target.health = Some(health);
            target.tags = Some(Arc::new(BTreeSet::new()));
            target
        };
        let owner = standing(spawn.entity, 0, spawn.controller, spawn.pose.position);
        runtime.set_target_candidates(&[owner.clone(), target(vitals.health_snapshot())]);
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            spawn.pose.position,
            0,
            0x18,
        )
        .unwrap();
        for frame in spawn.frame + 1..=spawn.frame + 60 {
            runtime
                .advance(
                    Command {
                        frame,
                        buttons: if frame == spawn.frame + 30 { button } else { 0 },
                        ..Command::default()
                    },
                    &mover,
                    BodyStep::Posed,
                )
                .unwrap();
        }
        let orb_target = |runtime: &PlayerBodyRuntime| {
            runtime
                .snapshot()
                .unwrap()
                .instances
                .values()
                .find(|instance| instance.graph == graph)
                .unwrap()
                .variables
                .get(&1606)
                .cloned()
        };
        assert_eq!(
            orb_target(&runtime),
            Some(Value::Entity(TARGET)),
            "{graph:04X}"
        );
        assert!(
            vitals
                .damage(
                    200.0,
                    Death {
                        time: f64::from(spawn.frame + 61) * 0.016,
                        frame: spawn.frame + 61,
                        killer: spawn.entity,
                    },
                )
                .killed
        );
        runtime.set_target_candidates(&[owner, target(vitals.health_snapshot())]);
        runtime
            .advance(
                Command {
                    frame: spawn.frame + 61,
                    ..Command::default()
                },
                &mover,
                BodyStep::Posed,
            )
            .unwrap();
        assert_eq!(orb_target(&runtime), Some(Value::Integer(0)), "{graph:04X}");
    }
}

/// Mercy's TOGGLE GUARDIAN ANGEL (`#7780e`, default on) picks her Guardian
/// Angel ability as her graph `006E` starts: st23 (`#7780e ||` an AI
/// possessor) takes its true branch, st22, the ability a press of
/// ABILITY_1 toggles (`m_A5F1A77B`), as her client does at the default.
/// With the setting off (or null, as the server had it before) st23 takes
/// st19, the ability held by the button (`m_A368407D`; Soldier: 76's `0255`
/// st1 puts the sprint button there when HOLD TO SPRINT is on). A player who
/// sent it off (21604) gets it as his body starts, as `WorldDelivery` gives
/// it to a new body: st19, as his client.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn mercys_guardian_angel_toggles_or_holds_by_her_setting() {
    use lucy_content::hero_settings::HeroSetting;

    const MERCY: u64 = 0x02e0_0000_0000_0004;
    const TOGGLE_GUARDIAN_ANGEL: u64 = 0x0d80_0000_0000_1e64;
    let guardian_angel = |runtime: &PlayerBodyRuntime| {
        let snapshot = runtime.snapshot().unwrap();
        let instance = snapshot
            .instances
            .values()
            .find(|instance| instance.graph == 0x006e)
            .unwrap();
        let active = |raw| instance.states.get(&raw).is_some_and(|state| state.active);
        let switch = instance
            .states
            .get(&23)
            .filter(|state| state.active)
            .map(|state| state.kind);
        (switch, active(22), active(19))
    };
    let (mut runtime, spawn) = charge_body(MERCY, None);
    run_frames(&mut runtime, spawn, 2);
    assert_eq!(
        guardian_angel(&runtime),
        (
            Some(lucy_script::vm::StateKind::BooleanSwitch(true)),
            true,
            false
        )
    );

    let mut settings = HeroSettings::default();
    settings.replace(&[HeroSetting {
        hero: MERCY,
        setting: TOGGLE_GUARDIAN_ANGEL,
        value: 0,
    }]);
    let (mut runtime, spawn) = charge_body(MERCY, None);
    runtime
        .set_entity_variables(&hero_setting_variables(&settings, MERCY).collect())
        .unwrap();
    run_frames(&mut runtime, spawn, 2);
    assert_eq!(
        guardian_angel(&runtime),
        (
            Some(lucy_script::vm::StateKind::BooleanSwitch(false)),
            false,
            true
        )
    );
}

/// The Biotic Field's aura `025F` heals the body it is on through the
/// body's own graph `0B3C`: st0 ModifyHealth changes health over time,
/// `m_amount` `#420 * #567` (35 × 5 = 175) every `m_95F1FB0B`
/// `#567 - 0.050000004` seconds (4.95), each tick its share of the time
/// since the last (`vm/health.rs`), dealt by the body the field's owner
/// possesses (`STU_0AC15F78(STU_F76C486C(#40))`). The field keeps the aura
/// on for 312 ticks (`spawned.rs` `the_field_runs_its_graph_from_aura_to_removal`):
/// 312 × 16 ms = 4.992 s, so 175 × 4.992 / 4.95 is credited.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn the_biotic_field_aura_heals_the_body_through_its_own_graph() {
    use lucy_script::vm::{AuraChange, AuraSource};

    const FIELD: u32 = 0xa008_0000;
    let (mut runtime, spawn) = charge_body(SOLDIER, None);
    runtime.set_target_candidates(&[TargetCandidate {
        published_hero: None,
        entity: spawn.entity,
        velocity: None,
        possession: BodyPossession::same(Some(spawn.entity)),
        team: Some(0),
        dead: false,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
        controller: Some(spawn.controller),
        player: Some(spawn.controller),
        ai: false,
        ai_control: None,
        feet: [0.0; 3],
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
        movement_parent: None,
        spawned: vec![lucy_script::vm::OwnedEntity {
            entity: FIELD,
            projectile: false,
            position: [0.0; 3],
            health: None,
        }],
    }]);
    let source = AuraSource {
        entity: FIELD,
        instance: 1,
        state: 7,
        activation: 1,
    };
    runtime
        .change_aura(&AuraChange::Apply {
            source: Some(source),
            host: spawn.entity,
            target: spawn.entity,
            aura: 0x04a0_0000_0000_025f,
            instigator: FIELD,
            creator: FIELD,
            parameters: vec![
                (0x0a40_0000_0000_002a, Value::Float(35.0)),
                (0x0a40_0000_0000_002b, Value::Integer(5)),
            ],
        })
        .unwrap();
    run_frames(&mut runtime, spawn, 312);
    runtime
        .change_aura(&AuraChange::Remove {
            source,
            host: spawn.entity,
            target: spawn.entity,
        })
        .unwrap();
    let changes = runtime.world.take_health_changes();
    assert!(!changes.is_empty());
    for change in &changes {
        assert!(change.heal && change.target == spawn.entity, "{change:?}");
        assert_eq!(change.instigator, spawn.entity, "the owner's body heals");
    }
    let healed: f64 = changes.iter().map(|change| change.amount).sum();
    // The expression's float arithmetic is f32's.
    let period = f64::from(5.0_f32 - 0.050_000_004_f32);
    let expected = 175.0 * 4.992 / period;
    assert!(
        (healed - expected).abs() < 1e-6,
        "healed {healed}, not {expected}"
    );
}

/// Moira's healing Biotic Orb puts `02A1.053` (`002A` = 65) on a hurt ally,
/// the orb its instigator; the ally's body runs the aura's graph `1102`,
/// whose ModifyHealth heals it by `#499` = 65 a second, dealt by Moira
/// (`STU_2B2E2F6D(#40, 0)`, the orb's shooter, read from her listed orb)
/// with the orb as its source (`m_7B93233C` = `#40`), which counts it
/// against its pool. 125 frames (2 s) heal 130.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn the_healing_orbs_aura_heals_an_ally_for_its_thrower() {
    use lucy_script::vm::{AuraChange, AuraSource, OwnedEntity};

    const MOIRA: u32 = 0xa000_0201;
    const ORB: u32 = 0xa00f_0000;
    let (mut runtime, spawn) = charge_body(SOLDIER, None);
    let body = |entity: u32, controller: u32, spawned| TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: BodyPossession::same(Some(entity)),
        team: Some(0),
        dead: false,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
        controller: Some(controller),
        player: Some(controller),
        ai: false,
        ai_control: None,
        feet: [0.0; 3],
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
        spawned,
        movement_parent: None,
    };
    runtime.set_target_candidates(&[
        body(spawn.entity, spawn.controller, Vec::new()),
        body(
            MOIRA,
            MOIRA & !0xff,
            vec![OwnedEntity {
                entity: ORB,
                projectile: true,
                position: [0.0; 3],
                health: None,
            }],
        ),
    ]);
    let source = AuraSource {
        entity: ORB,
        instance: 1,
        state: 1,
        activation: 1,
    };
    runtime
        .change_aura(&AuraChange::Apply {
            source: Some(source),
            host: spawn.entity,
            target: spawn.entity,
            aura: 0x04a0_0000_0000_02a1,
            instigator: ORB,
            creator: ORB,
            parameters: vec![(0x0a40_0000_0000_002a, Value::Integer(65))],
        })
        .unwrap();
    run_frames(&mut runtime, spawn, 125);
    runtime
        .change_aura(&AuraChange::Remove {
            source,
            host: spawn.entity,
            target: spawn.entity,
        })
        .unwrap();
    let changes = runtime.world.take_health_changes();
    assert!(!changes.is_empty());
    for change in &changes {
        assert_eq!(
            (change.heal, change.target, change.instigator, change.source),
            (true, spawn.entity, MOIRA, Some(ORB)),
            "{change:?}"
        );
    }
    let healed: f64 = changes.iter().map(|change| change.amount).sum();
    assert!((healed - 130.0).abs() < 1e-9, "healed {healed}");
}

/// The actual Crossfade aura watches its creator's song/amp variables:
/// speed does not heal, healing gives 16/s, Amp gives 52/s, then song
/// switching removes healing without replacing the patient's aura.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn crossfade_follows_foreign_song_and_amp_changes() {
    use lucy_script::vm::{AuraChange, AuraSource};
    const LUCIO: u32 = 0xa000_0201;
    let (mut runtime, spawn) = charge_body(SOLDIER, None);
    runtime.set_target_candidates(&[TargetCandidate {
        velocity: None,
        published_hero: None,
        entity: LUCIO,
        possession: BodyPossession::same(Some(LUCIO)),
        team: Some(0),
        dead: false,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
        controller: Some(LUCIO & !0xff),
        player: Some(LUCIO & !0xff),
        ai: false,
        ai_control: None,
        feet: [0.0; 3],
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: Some(lucy_script::vitals::Vitals::new(200.0, 0.0, 0.0).health_snapshot()),
        hardpoints: None,
        transform: None,
        model_frames: None,
        spawned: vec![],
        movement_parent: None,
    }]);
    let source = AuraSource {
        entity: LUCIO,
        instance: 1,
        state: 4,
        activation: 1,
    };
    let song = |song, amp| {
        Arc::from(vec![(
            LUCIO,
            Variables::from([(1735, Value::Integer(song)), (2381, Value::Integer(amp))]),
        )])
    };
    runtime.set_map_variables(&song(0, 0)).unwrap();
    runtime
        .change_aura(&AuraChange::Apply {
            source: Some(source),
            host: spawn.entity,
            target: spawn.entity,
            aura: 0x04a0_0000_0000_00a4,
            instigator: LUCIO,
            creator: LUCIO,
            parameters: vec![],
        })
        .unwrap();
    let rate = |runtime: &PlayerBodyRuntime| {
        let snapshot = runtime.snapshot().unwrap();
        let (&id, _) = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x0267)
            .unwrap();
        runtime
            .component
            .resolved_variable(
                id,
                lucy_script::expr::Variable {
                    scope: lucy_script::expr::Scope::Instance,
                    id: 420,
                },
            )
            .unwrap()
    };
    assert_eq!(rate(&runtime), Value::Integer(0));
    runtime.set_map_variables(&song(1, 0)).unwrap();
    assert_eq!(rate(&runtime), Value::Float(16.0));
    runtime.set_map_variables(&song(1, 1)).unwrap();
    assert_eq!(rate(&runtime), Value::Float(52.0));
    runtime.set_map_variables(&song(0, 1)).unwrap();
    assert_eq!(rate(&runtime), Value::Integer(0));
    let speed = |runtime: &mut PlayerBodyRuntime| {
        let id = runtime
            .snapshot()
            .unwrap()
            .instances
            .iter()
            .find_map(|(&id, instance)| (instance.graph == 0x07c7).then_some(id))
            .unwrap();
        runtime
            .component
            .movement_modifiers(&mut runtime.world)
            .unwrap()
            .unwrap()
            .scalars
            .into_iter()
            .filter(|(key, _)| key.instance == id)
            .map(|(_, modifier)| (modifier.index, modifier.operation, modifier.value))
            .collect::<Vec<_>>()
    };
    // 07C7 deliberately waits 0.2 s before changing its speed scalar.
    runtime
        .component
        .advance_frame(spawn.frame + 14, &mut runtime.world)
        .unwrap();
    assert_eq!(
        speed(&mut runtime),
        [(0, Operation::Add, f64::from(0.6_f32))]
    );
    runtime.set_map_variables(&song(0, 0)).unwrap();
    runtime
        .component
        .advance_frame(spawn.frame + 28, &mut runtime.world)
        .unwrap();
    assert_eq!(speed(&mut runtime), [(0, Operation::Add, 0.25)]);
}

/// An AI hero's weapons deal his AI profile's damage, as their graphs are
/// written: Soldier: 76's volleys (`0254`) amount to
/// `STU_D3EB8D87(STU_DB742151(owner)) ? STU_4049CF77(parameter, fallback) :
/// player damage`. His AI entity (`11F4`, which declares component 92)
/// possesses an AI's body, so the parameter is read from the profile of
/// the room's difficulty (`game_ai_definitions_174.json`: `11F4`'s `195E`,
/// `195F` and `1960` profiles): the rifle (st10) `1961` 4, 10 and 20 for the
/// player's 20 (#476); the Helix Rocket (st16) `1995` 8, 20 and 40 direct
/// for the player's 40, and `1996` 16, 40 and 80 in its blast for the
/// player's 80. A human's body (no AI entity) deals the player's.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn an_ai_hero_deals_his_difficulty_profile_s_damage() {
    use lucy_script::{
        ai_definitions::{EASY, HARD, MEDIUM},
        expr::EntityRelation,
    };

    const WEAPON: u32 = 0x0254;
    const RIFLE: u16 = 10;
    const HELIX: u16 = 16;
    let damage = |difficulty: Option<u64>| {
        let (mut runtime, spawn) = hero_body(SOLDIER, None, difficulty);
        let snapshot = runtime.snapshot().unwrap();
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        let instance = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == WEAPON)
            .map(|(&id, _)| id)
            .unwrap();
        let graphs = Arc::clone(&runtime.world.graphs);
        let state = |raw: u16, field: &str| {
            graphs
                .graph(WEAPON)
                .unwrap()
                .state(usize::from(raw))
                .unwrap()
                .field(field)
                .unwrap()
                .clone()
        };
        let mut hit = |raw: u16, config: &Json| {
            let PlayerBodyRuntime {
                component, world, ..
            } = &mut runtime;
            HitDefinition::from_authored(config, |value| {
                component.evaluate_state_config(instance, raw, value, world)
            })
            .unwrap()
            .unwrap()
            .amount
        };
        let rifle = hit(RIFLE, &state(RIFLE, "m_6396149F"));
        let direct = hit(HELIX, &state(HELIX, "m_6396149F"));
        let blast = hit(HELIX, &state(HELIX, "m_D2D11CE9"));
        // The body's primary possessor: the AI entity, else the controller.
        let site = Site {
            entity: spawn.entity,
            instance,
            graph: WEAPON,
            node: None,
        };
        assert_eq!(
            runtime
                .world
                .related_entity(site, EntityRelation::Controller, spawn.entity),
            Some(spawn.ai.map_or(spawn.controller, |ai| ai.entity))
        );
        [rifle, direct, blast]
    };
    assert_eq!(damage(None), [20.0, 40.0, 80.0]);
    assert_eq!(damage(Some(EASY)), [4.0, 8.0, 16.0]);
    assert_eq!(damage(Some(MEDIUM)), [10.0, 20.0, 40.0]);
    assert_eq!(damage(Some(HARD)), [20.0, 40.0, 80.0]);
}

/// An AI Cassidy fires his Peacekeeper with his AI profile's damage
/// (`15F0`: `1961` 17.5, 35 and 70 for the player's 70).
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn an_ai_cassidy_fires_his_own_revolver() {
    use lucy_script::ai_definitions::{EASY, HARD, MEDIUM};

    let cassidy = crate::ai::ROSTER
        .iter()
        .find(|hero| hero.name == "Cassidy")
        .unwrap()
        .guid;
    let shot = |difficulty| {
        let (mut runtime, spawn) = hero_body(cassidy, None, Some(difficulty));
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            spawn.pose.position,
            0,
            0x18,
        )
        .unwrap();
        (1..=240)
            .find_map(|frame| {
                let command = Command {
                    frame: spawn.frame + frame,
                    buttons: if frame > 120 {
                        lucy_wire::commands::FIRE
                    } else {
                        0
                    },
                    ..Command::default()
                };
                runtime.advance(command, &mover, BodyStep::Posed).unwrap();
                match runtime.take_shots(Some(command), &mover).pop()? {
                    PosedShot::Hitscan(shot) => Some(shot.hit.amount),
                    _ => panic!("not a revolver's shot"),
                }
            })
            .expect("a shot")
    };
    assert_eq!([EASY, MEDIUM, HARD].map(shot), [17.5, 35.0, 70.0]);
}

/// The Workshop's Press Button plays `1381` on the target's body
/// (`1380` rid1, `STU_00707E1E`): its `STU_D3CDCF04` holds the button for
/// one server frame (st1 `WaitForServerFrames`), and the body's own
/// weapon graph takes it as his input's: Soldier: 76's rifle (`0254`
/// st10) fires one volley with no button in his commands, along his
/// view. Press Button(Jump) hands the mover `1381`'s jump intent
/// (MovementMod st2, `m_A9561CA0` 20 set to 1) at once, between two
/// commands, for its next frame (`WorldDelivery::play_on_body`).
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn workshop_press_button_fires_the_weapon_and_hands_over_the_jump_intent() {
    use lucy_script::vm::PlayRequest;

    const PRESS: u32 = 0x1381;
    const BUTTON: u64 = 0x0a40_0000_0000_071e;
    const PRIMARY_FIRE: u64 = 0x0d80_0000_0000_4a3a;
    const JUMP: u64 = 0x0d80_0000_0000_4a3f;
    let (mut runtime, spawn) = hero_body(SOLDIER, None, None);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let mut frame = spawn.frame;
    // His rifle's volleys over `frames` neutral commands.
    let mut run = |runtime: &mut PlayerBodyRuntime, frames: u32| {
        let mut volleys = Vec::new();
        for _ in 0..frames {
            frame += 1;
            let command = Command {
                frame,
                ..Command::default()
            };
            runtime.advance(command, &mover, BodyStep::Posed).unwrap();
            for shot in runtime.take_shots(Some(command), &mover) {
                let PosedShot::Hitscan(shot) = shot else {
                    panic!("a rifle volley");
                };
                volleys.push((frame, shot.direction));
            }
        }
        volleys
    };
    // Drawn and ready.
    assert_eq!(run(&mut runtime, 120), []);
    let press = |button| PlayRequest {
        target: spawn.entity,
        graph: PRESS,
        variables: Variables::new(),
        creator: GAME_MODE_ENTITY,
        parameters: vec![(BUTTON, Value::Asset(button))],
        policy: 1,
        caller: GAME_MODE_ENTITY,
        site: Site {
            entity: GAME_MODE_ENTITY,
            instance: 1,
            graph: 0x1380,
            node: Some(1),
        },
    };
    assert!(runtime.play_script(&press(PRIMARY_FIRE)).unwrap());
    // Pressed after the 120 frames above: the volley on the next command.
    let pressed = spawn.frame + 120;
    assert_eq!(run(&mut runtime, 60), [(pressed + 1, [0.0, 0.0, 1.0])]);
    let snapshot = runtime.snapshot().unwrap();
    assert!(
        snapshot.diagnostics.is_empty() && !snapshot.instances.values().any(|i| i.graph == PRESS),
        "{:?}",
        snapshot.diagnostics
    );
    assert!(runtime.play_script(&press(JUMP)).unwrap());
    let jump = |runtime: &PlayerBodyRuntime| {
        runtime
            .movement_modifiers()
            .unwrap()
            .scalars
            .values()
            .filter(|modifier| modifier.index == JUMP_INTENT)
            .map(|modifier| (modifier.operation, modifier.value))
            .collect::<Vec<_>>()
    };
    assert_eq!(jump(&runtime), [(Operation::Set, 1.0)]);
    // Gone with `1381` after its server frame.
    assert_eq!(run(&mut runtime, 1), []);
    assert_eq!(jump(&runtime), []);
}

/// Every hero's `0033` asks a health pack for its heal: while the body is
/// alive and hurt (st10), st11 (`STU_87621906`) finds the pickup whose
/// sphere touches it (`lucy_script` `vm/pickups.rs`) and rid23 sends it
/// `0643.025`, again every 0.5 s (st12) while it still touches one. A body
/// at full health, or one the sphere doesn't reach, asks nothing.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn a_hurt_body_on_a_health_pack_asks_it_for_its_heal() {
    use lucy_content::heroes::SOLDIER;
    use lucy_script::{vitals::Death, vm::Pickup};

    const PACK: u32 = 0x8000_00b9;
    const TOUCH: u64 = 0x0240_0000_0000_0643;
    let (mut runtime, spawn) = hero_body(SOLDIER, None, None);
    let [x, y, z] = spawn.pose.position;
    runtime.set_target_candidates(&[standing(
        spawn.entity,
        0,
        spawn.controller,
        spawn.pose.position,
    )]);
    let pack = |dx: f64| Pickup {
        entity: PACK,
        kind: 0,
        centre: [x + dx, y + 0.5, z],
        radius: 0.7,
        team: -1,
    };
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let mut frame = spawn.frame;
    // The frames on which the body asked the pack.
    let mut run = |runtime: &mut PlayerBodyRuntime, frames: u32| {
        let mut asked = Vec::new();
        for _ in 0..frames {
            frame += 1;
            runtime
                .advance(
                    Command {
                        frame,
                        ..Command::default()
                    },
                    &mover,
                    BodyStep::Posed,
                )
                .unwrap();
            if runtime
                .take_messages()
                .iter()
                .any(|message| message.target == PACK && message.message == TOUCH)
            {
                asked.push(frame - spawn.frame);
            }
        }
        asked
    };
    runtime.set_pickups(&[pack(0.0)]);
    assert_eq!(run(&mut runtime, 10), [] as [u32; 0], "at full health");
    runtime.vitals_mut().unwrap().damage(
        50.0,
        Death {
            time: 1.0,
            frame: spawn.frame,
            killer: spawn.entity,
        },
    );
    runtime.health_changed().unwrap();
    runtime.set_pickups(&[pack(1.5)]);
    assert_eq!(run(&mut runtime, 10), [] as [u32; 0], "out of reach");
    runtime.set_pickups(&[pack(0.5)]);
    // The first ask at once, the next 0.5 s (32 frames: the first after
    // 500 ms) later.
    let asked = run(&mut runtime, 40);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[1] - asked[0], 32, "{asked:?}");
    let snapshot = runtime.snapshot().unwrap();
    assert!(
        !snapshot
            .assumptions
            .iter()
            .any(|item| item.class == "STU_87621906"),
        "{:?}",
        snapshot.assumptions
    );
}

/// Death Blossom and Deadeye put an aura on each enemy in reach whose graph
/// runs on the shooter (ApplyAura's `m_3273B2AB`): one instance of `0045` or
/// `01EE` for each enemy, in the shooter's own component, whose shots leave
/// from him toward that enemy. An enemy who leaves the match takes his
/// instance along. So does one who dies in Death Blossom; Deadeye's search
/// keeps whom it locked (`m_32AFE9AA` 0), and its graph skips the dead. The
/// ability's end takes the rest, and so do Deadeye's cancel and the
/// shooter's death.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn death_blossom_and_deadeye_run_an_instance_for_each_enemy_on_the_shooter() {
    use lucy_script::vitals::Death;
    use lucy_wire::commands::{FIRE, SECONDARY};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Event {
        EnemyDies,
        EnemyLeaves,
        Cancel,
        ShooterDies,
    }
    const ABILITY_3: u32 = 0x20;
    const REAPER: u64 = 0x02e0_0000_0000_0002;
    const CASSIDY: u64 = 0x02e0_0000_0000_0042;
    const NEAR: u32 = 0xa000_0401;
    const SIDE: u32 = 0xa000_0501;
    const TRAINING_BOT: u64 = 0x0400_0000_0000_1403;
    const CHEST: u64 = 0x0dc0_0000_0000_0001;
    let hitboxes = crate::hitboxes::HitboxCatalog::load(
        lucy_testkit::runtime_dir().join("data/game_hitboxes_174.json"),
    )
    .unwrap();
    let hardpoints = hitboxes.hardpoints(TRAINING_BOT).unwrap();
    // The aura's graph, when the shooter fires (Deadeye locks on first), what
    // happens when, whose instances stay after it, and who is shot in all.
    let both = &[NEAR, SIDE][..];
    let side = &[SIDE][..];
    for (hero, graph, fire_at, (event, at), stay, shot) in [
        (REAPER, 0x0045, None, (Event::EnemyDies, 80), side, both),
        (REAPER, 0x0045, None, (Event::EnemyLeaves, 80), side, both),
        (REAPER, 0x0045, None, (Event::ShooterDies, 80), &[], both),
        (
            CASSIDY,
            0x01ee,
            Some(150),
            (Event::EnemyDies, 130),
            both,
            side,
        ),
        (
            CASSIDY,
            0x01ee,
            Some(150),
            (Event::EnemyLeaves, 130),
            side,
            side,
        ),
        (CASSIDY, 0x01ee, None, (Event::Cancel, 130), &[], &[]),
        (CASSIDY, 0x01ee, None, (Event::ShooterDies, 130), &[], &[]),
    ] {
        let full = Variables::from([(13024, Value::Bool(true))]);
        let (mut runtime, spawn) = hero_body(hero, Some(full), None);
        let [x, y, z] = spawn.pose.position;
        let enemies = [(NEAR, [x + 1.0, y, z + 5.0]), (SIDE, [x - 2.0, y, z + 4.0])];
        let bodies = |near_gone: bool| {
            let mut bodies = vec![standing(
                spawn.entity,
                0,
                spawn.controller,
                spawn.pose.position,
            )];
            bodies.extend(enemies.map(|(entity, feet)| TargetCandidate {
                dead: near_gone && entity == NEAR,
                filter: crate::scene::body_filter(
                    lucy_script::vm::BodyRole::Hero,
                    0x100_0000,
                    near_gone && entity == NEAR,
                ),
                health: Some(lucy_script::vitals::Vitals::new(600.0, 0.0, 0.0).health_snapshot()),
                hardpoints: Some(Arc::clone(&hardpoints)),
                tags: Some(Arc::new(BTreeSet::new())),
                ..standing(entity, 1, entity & !0xff, feet)
            }));
            if near_gone && event == Event::EnemyLeaves {
                bodies.retain(|body| body.entity != NEAR);
            }
            bodies
        };
        runtime.set_target_candidates(&bodies(false));
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            spawn.pose.position,
            0,
            0x18,
        )
        .unwrap();
        let running = |runtime: &PlayerBodyRuntime| {
            let snapshot = runtime.snapshot().unwrap();
            let mut targets: Vec<_> = snapshot
                .instances
                .values()
                .filter(|instance| instance.graph == graph)
                .map(|instance| instance.variables.get(&536).cloned())
                .collect();
            targets.sort_by_key(|target| format!("{target:?}"));
            targets
        };
        let mut struck = BTreeSet::new();
        for step in 1..=300 {
            if step == at {
                assert_eq!(
                    running(&runtime),
                    [NEAR, SIDE].map(|enemy| Some(Value::Entity(enemy))),
                    "{graph:04X}"
                );
                match event {
                    Event::EnemyDies | Event::EnemyLeaves => {
                        runtime.set_target_candidates(&bodies(true));
                    }
                    Event::ShooterDies => {
                        let source = Death {
                            time: 1.0,
                            frame: spawn.frame + step,
                            killer: NEAR,
                        };
                        let total = runtime.vitals().unwrap().total();
                        assert!(runtime.vitals_mut().unwrap().damage(total, source).killed);
                        runtime.health_changed().unwrap();
                    }
                    Event::Cancel => {}
                }
            }
            if step == at + 15 {
                let stay: Vec<_> = stay
                    .iter()
                    .map(|&enemy| Some(Value::Entity(enemy)))
                    .collect();
                assert_eq!(running(&runtime), stay, "{graph:04X} {event:?}");
            }
            let buttons = if step == 30 {
                ABILITY_3
            } else if Some(step) == fire_at {
                FIRE
            } else if event == Event::Cancel && (at..at + 12).contains(&step) {
                SECONDARY
            } else {
                0
            };
            let command = Command {
                frame: spawn.frame + step,
                buttons,
                ..Command::default()
            };
            runtime.advance(command, &mover, BodyStep::Posed).unwrap();
            for change in runtime.take_aura_changes() {
                if change.host() == spawn.entity {
                    runtime.change_aura(&change).unwrap();
                } else {
                    let AuraChange::Apply { aura, .. } = change else {
                        continue;
                    };
                    assert_ne!(runtime.world.graphs.aura(aura).unwrap().graph, Some(graph));
                }
            }
            for posed in runtime.take_shots(Some(command), &mover) {
                let PosedShot::Hitscan(shot) = posed else {
                    continue;
                };
                // The shot's line passes through an enemy's chest.
                let enemy = enemies.iter().find(|(_, feet)| {
                    let to: [f64; 3] =
                        std::array::from_fn(|k| feet[k] + hardpoints[&CHEST][k] - shot.origin[k]);
                    let length = to.iter().map(|part| part * part).sum::<f64>().sqrt();
                    (0..3).all(|k| (shot.direction[k] - to[k] / length).abs() < 1e-5)
                });
                struck.extend(enemy.map(|&(entity, _)| entity));
            }
        }
        assert_eq!(
            struck.into_iter().collect::<Vec<_>>(),
            shot,
            "{graph:04X} {event:?}"
        );
        assert_eq!(running(&runtime), [], "{graph:04X} {event:?}");
    }
}

/// `0033` regenerates shields 3 s after the last hit, not the first: each
/// damage message (`0011.025`) passes rid6 (`#1764e > 0`) and ends the
/// delayed switch rid52, whose end begins it, and its wait, again. That
/// holds with the shields already empty. Then st2 fills the shields alone,
/// 30 a second; health stays hurt. Temporary shields (Sound Barrier's) are
/// not refilled, and don't turn it into a heal of the health under them.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn shields_regenerate_three_seconds_after_the_last_hit() {
    use lucy_content::heroes::SOLDIER;
    use lucy_script::{
        vitals::{Death, PoolKind},
        weapons::DamageTags,
    };

    const ZARYA: u64 = 0x02e0_0000_0000_0068;
    const ENEMY: u32 = 0xa000_0301;
    let mover = |spawn: &OwnerBodySpawn| {
        Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            spawn.pose.position,
            0,
            0x18,
        )
        .unwrap()
    };
    // The match's part of a hit: the pools, their variables, the message.
    let hit = |runtime: &mut PlayerBodyRuntime, amount: f64| {
        let source = Death {
            time: 0.0,
            frame: 0,
            killer: ENEMY,
        };
        let damage = runtime.vitals_mut().unwrap().damage(amount, source);
        assert_eq!(damage.dealt, amount);
        runtime.health_changed().unwrap();
        let (message, parameters) =
            crate::combat::damage_message(ENEMY, damage.dealt, DamageTags::NONE, None);
        runtime.receive_message(0, message, parameters).unwrap();
    };
    // Runs `frames` frames, applying the body's heals as the match does:
    // the frames (from 1) that filled a pool, and by how much in all.
    let run = |runtime: &mut PlayerBodyRuntime, mover: &Mover, frame: &mut u32, frames: u32| {
        let mut healed = Vec::new();
        for step in 1..=frames {
            let mut filled = 0.0;
            *frame += 1;
            runtime
                .advance(
                    Command {
                        frame: *frame,
                        ..Command::default()
                    },
                    mover,
                    BodyStep::Posed,
                )
                .unwrap();
            for change in runtime.world.take_health_changes() {
                assert!(change.heal, "{change:?}");
                let vitals = runtime.vitals_mut().unwrap();
                let given = vitals.heal_pools(change.amount, change.pools);
                if given > 0.0 {
                    filled += given;
                    runtime.health_changed().unwrap();
                }
            }
            if filled > 0.0 {
                healed.push((step, filled));
            }
        }
        healed
    };
    let pools = |runtime: &PlayerBodyRuntime| {
        [PoolKind::Health, PoolKind::Shields]
            .map(|kind| runtime.vitals().unwrap().amount(Some(kind), false))
    };

    let (mut runtime, spawn) = hero_body(ZARYA, None, None);
    let zarya = mover(&spawn);
    let mut frame = spawn.frame;
    run(&mut runtime, &zarya, &mut frame, 10);
    hit(&mut runtime, 250.0);
    assert_eq!(pools(&runtime), [150.0, 0.0]);
    // 125 frames of 16 ms: 2 s.
    assert_eq!(run(&mut runtime, &zarya, &mut frame, 125), []);
    hit(&mut runtime, 10.0);
    // 3 s are 187.5 frames: the wait ends halfway through the 188th, whose
    // last 8 ms give 30 × 0.008, and each later frame gives 30 × 0.016.
    let healed = run(&mut runtime, &zarya, &mut frame, 190);
    let frames: Vec<_> = healed.iter().map(|&(step, _)| step).collect();
    assert_eq!(frames, [188, 189, 190]);
    for (given, expected) in healed
        .iter()
        .map(|&(_, given)| given)
        .zip([0.24, 0.48, 0.48])
    {
        assert!((given - expected).abs() < 1e-6, "{healed:?}");
    }
    let [health, shields] = pools(&runtime);
    assert_eq!(health, 140.0);
    assert!((shields - 1.2).abs() < 1e-6, "{shields}");

    let (mut runtime, spawn) = hero_body(SOLDIER, None, None);
    let soldier = mover(&spawn);
    let mut frame = spawn.frame;
    hit(&mut runtime, 50.0);
    let vitals = runtime.vitals_mut().unwrap();
    vitals
        .add_temporary_pool(PoolKind::Shields, 750.0, 700.0, None)
        .unwrap();
    runtime.health_changed().unwrap();
    assert_eq!(run(&mut runtime, &soldier, &mut frame, 250), []);
    assert_eq!(pools(&runtime), [150.0, 700.0]);
}

/// Sombra's EMP plays `0B32` on each body it finds. A hero has no target
/// tag `003A`, so its rid8 damages him: 10000, not a kill, with the tag that
/// keeps it to the shields. Zenyatta loses his 150 and keeps his 50 health,
/// Roadhog loses nothing.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn emp_empties_a_bodys_shields_and_leaves_its_health() {
    use lucy_script::vitals::{Death, PoolKind, PoolKinds};

    const ZENYATTA: u64 = 0x02e0_0000_0000_0020;
    const ROADHOG: u64 = 0x02e0_0000_0000_0040;
    const SOMBRA: u32 = 0xa000_0301;
    for (hero, dealt, left) in [(ZENYATTA, 150.0, [50.0, 0.0]), (ROADHOG, 0.0, [600.0, 0.0])] {
        let (mut runtime, spawn) = hero_body(hero, None, None);
        let played = runtime
            .play_script(&PlayRequest {
                target: spawn.entity,
                graph: 0x0b32,
                variables: Variables::new(),
                creator: SOMBRA,
                parameters: vec![(0x0a40_0000_0000_002b, Value::Integer(5))],
                policy: 3,
                caller: SOMBRA,
                site: Site {
                    entity: SOMBRA,
                    instance: 1,
                    graph: 0x0b31,
                    node: Some(8),
                },
            })
            .unwrap();
        assert!(played);
        let changes = runtime.world.take_health_changes();
        let [change] = changes.as_slice() else {
            panic!("{changes:?}");
        };
        assert_eq!((change.target, change.instigator), (spawn.entity, SOMBRA));
        assert_eq!(
            (change.amount, change.heal, change.kill),
            (10_000.0, false, false)
        );
        assert_eq!(change.tags.pools(), PoolKinds::SHIELDS);
        let source = Death {
            time: 0.0,
            frame: spawn.frame,
            killer: SOMBRA,
        };
        let vitals = runtime.vitals_mut().unwrap();
        let damage = vitals.damage_with_floor(change.amount, source, None, change.tags.pools());
        assert_eq!((damage.dealt, damage.killed), (dealt, false));
        let pools =
            [PoolKind::Health, PoolKind::Shields].map(|kind| vitals.amount(Some(kind), false));
        assert_eq!(pools, left);
    }
}

/// Soldier: 76's Tactical Visor aims his rifle on the server as on his
/// client: with a full meter, ABILITY_3 begins `0259`'s ultimate, whose
/// search st7 (a 45° cone, 45 m, hostile heroes and bots) puts the enemy
/// 11° off his aim in #2337e, and the rifle's volley (`0254` st10) leaves
/// along its launch's `m_E2FD6F04`, `norm(STU_FC99C77E(#2337e[0],
/// 0DC.0001) - STU_21A13145(owner()))`: from his eye to the enemy's chest
/// hardpoint (the Training Bot's, 1.32 m up its axis). Before, the server
/// shot along his view, past the enemy, and the visor hit nothing.
#[test]
#[ignore = "requires the derived 104319 statescript catalog"]
fn tactical_visor_shots_leave_toward_the_target_s_chest() {
    const ABILITY_3: u32 = 0x20;
    const ENEMY: u32 = 0xa000_0401;
    const TRAINING_BOT: u64 = 0x0400_0000_0000_1403;
    const CHEST: u64 = 0x0dc0_0000_0000_0001;
    let hitboxes = crate::hitboxes::HitboxCatalog::load(
        lucy_testkit::runtime_dir().join("data/game_hitboxes_174.json"),
    )
    .unwrap();
    let hardpoints = hitboxes.hardpoints(TRAINING_BOT).unwrap();
    let full = Variables::from([(13024, Value::Bool(true))]);
    let (mut runtime, spawn) = hero_body(SOLDIER, Some(full), None);
    let [x, y, z] = spawn.pose.position;
    let feet = [x + 2.0, y, z + 10.0];
    let enemy = TargetCandidate {
        ai: true,
        player: None,
        hardpoints: Some(Arc::clone(&hardpoints)),
        ..standing(ENEMY, 1, 0xa000_0400, feet)
    };
    runtime.set_target_candidates(&[
        standing(spawn.entity, 0, spawn.controller, spawn.pose.position),
        enemy,
    ]);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let mut directions = Vec::new();
    // The ultimate at frame 30, then fire from frame 91 (he looks along
    // +z, level).
    for frame in spawn.frame + 1..=spawn.frame + 120 {
        let buttons = if frame == spawn.frame + 30 {
            ABILITY_3
        } else if frame > spawn.frame + 90 {
            lucy_wire::commands::FIRE
        } else {
            0
        };
        let command = Command {
            frame,
            buttons,
            ..Command::default()
        };
        runtime.advance(command, &mover, BodyStep::Posed).unwrap();
        for shot in runtime.take_shots(Some(command), &mover) {
            if let PosedShot::Hitscan(shot) = shot {
                directions.push((shot.origin, shot.direction));
            }
        }
    }
    let snapshot = runtime.snapshot().unwrap();
    assert_eq!(
        snapshot.variables.get(&2337),
        Some(&Value::Array(vec![Value::Entity(ENEMY)]))
    );
    let [cx, cy, cz] = hardpoints[&CHEST];
    assert!(!directions.is_empty());
    for (origin, direction) in directions {
        let to: [f64; 3] =
            std::array::from_fn(|k| [feet[0] + cx, feet[1] + cy, feet[2] + cz][k] - origin[k]);
        let length = to.iter().map(|part| part * part).sum::<f64>().sqrt();
        for k in 0..3 {
            assert!(
                (direction[k] - to[k] / length).abs() < 1e-5,
                "{direction:?} toward {to:?}"
            );
        }
    }
}

/// Brigitte's barrier: `0EE3` st26 holds `#1273` = `00CA` while the barrier
/// is up and `0EE3` rid36 sets it empty when it goes down. The category is
/// the pose's key 229 (comp39's auxiliary category slot 1, `B26A00`) for as
/// long as the graph holds it, from the frame the state begins, and 0 again
/// once it ends (release check, 2026-12-22: with it her bone 44 holds the
/// shield where the client draws it, within 2-3 cm).
#[test]
#[ignore = "requires the derived 104319 statescript catalog and pose pack"]
fn brigittes_held_barrier_category_stays_in_her_pose_cells() {
    const BRIGITTE: u64 = 0x02e0_0000_0000_0195;
    const BARRIER: u64 = 0x0280_0000_0000_00ca;
    let (mut runtime, spawn) = hero_body_posed(BRIGITTE, None, None, true);
    let mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        spawn.pose.position,
        0,
        0x18,
    )
    .unwrap();
    let key229 = |runtime: &PlayerBodyRuntime| {
        let pose = runtime.pose.as_ref().unwrap();
        let declarations = &pose.set().compiled.as_ref().unwrap().parameters;
        let index = declarations
            .iter()
            .position(|key| key & 0x7fff_ffff == 229)
            .unwrap();
        pose.cells()[index]
    };
    let mut frame = spawn.frame;
    let mut run = |runtime: &mut PlayerBodyRuntime, frames: u32, buttons: u32| {
        let mut cells = Vec::new();
        for _ in 0..frames {
            frame += 1;
            runtime
                .advance(
                    Command {
                        frame,
                        buttons,
                        ..Command::default()
                    },
                    &mover,
                    BodyStep::Posed,
                )
                .unwrap();
            cells.push(key229(runtime));
        }
        cells
    };
    let idle = run(&mut runtime, 120, 0);
    assert!(idle.iter().all(|&cell| cell == Some(0)));
    // From the first frame the button is down, for the whole hold.
    let held = run(&mut runtime, 180, lucy_wire::commands::SECONDARY);
    assert!(held.iter().all(|&cell| cell == Some(BARRIER)));
    // Six frames after the release (the lowering states begin six frames
    // late on the client too), then never again.
    let lowered = run(&mut runtime, 120, 0);
    assert!(lowered[..6].iter().all(|&cell| cell == Some(BARRIER)));
    assert!(lowered[6..].iter().all(|&cell| cell == Some(0)));
}
