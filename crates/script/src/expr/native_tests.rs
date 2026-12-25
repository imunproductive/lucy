//! The config lists and entity natives ported from leafall903/ORPHEUS
//! (MIT), commit c239a84: `docs/VARIABLE_ASSIGNMENTS.txt`,
//! `docs/CONFIG_ARRAY_SELECTION.txt`, `docs/ENTITY_QUERIES.txt`,
//! `docs/ENTITY_TEAM_QUERY.txt`, `docs/CONFIG_EVALUATION.txt` and the
//! native answers in `scene.py` and `driver.py`.

use super::*;
use std::collections::BTreeMap;

use serde_json::json;

const BODY: u32 = 0xa000_0101;
const OTHER: u32 = 0xa000_0102;
const UNKNOWN: u32 = 0xa000_0103;

#[derive(Default)]
struct World {
    variables: BTreeMap<u32, Value>,
    exists: Vec<u32>,
    positions: BTreeMap<u32, [f64; 3]>,
    velocities: BTreeMap<u32, [f64; 3]>,
    eyes: BTreeMap<u32, [f64; 3]>,
    facing: BTreeMap<u32, [i32; 2]>,
    teams: BTreeMap<u32, i64>,
    health: BTreeMap<u32, (f64, f64)>,
    team_sizes: BTreeMap<i64, i64>,
    flags: BTreeMap<u32, u64>,
    speed_scales: BTreeMap<u32, f64>,
    parent_velocities: BTreeMap<u32, [f64; 3]>,
    /// Explicit runtime component resources: 75 first, else 123. An entry
    /// with neither models a known no-hero entity, not a template lookup.
    hero_components: BTreeMap<u32, [Option<u64>; 2]>,
    map_modes: Option<Vec<u64>>,
    /// The map's floor, the plane `y = a + b·x + c·z` (`[a, b, c]`); None:
    /// no map.
    floor: Option<[f64; 3]>,
    match_seed: Option<i64>,
    /// The logical buttons each entity holds.
    held: BTreeMap<u32, Vec<i64>>,
    /// Entity variables of other entities (`entity.#id`).
    members: BTreeMap<(u32, u32), Value>,
    /// The ruleset defaults (`STU_3832D36C`).
    rulesets: BTreeMap<u32, Value>,
    frames: BTreeMap<u32, EntityTransform>,
}

impl Context for World {
    fn variable(&mut self, variable: Variable) -> Value {
        self.variables
            .get(&variable.id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn owner(&mut self) -> Value {
        Value::Entity(BODY)
    }

    fn body_health(
        &mut self,
        entity: u32,
        _scope: HealthScope,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        assert_eq!(kind, None);
        let (current, most) = *self.health.get(&entity)?;
        Some(if maximum { most } else { current })
    }

    fn entity_exists(&mut self, entity: u32) -> Option<bool> {
        self.exists.contains(&entity).then_some(true)
    }

    fn entity_hero(&mut self, entity: u32) -> Option<Option<u64>> {
        let [controller, body] = *self.hero_components.get(&entity)?;
        Some(controller.or(body))
    }

    fn entity_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.positions.get(&entity).copied()
    }

    fn stored_velocity(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.velocities.get(&entity).copied()
    }

    fn parent_translation_velocity(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.parent_velocities.get(&entity).copied()
    }

    fn entity_eye_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.eyes.get(&entity).copied()
    }

    fn entity_facing(&mut self, entity: u32) -> Option<[i32; 2]> {
        self.facing.get(&entity).copied()
    }

    fn entity_transform(
        &mut self,
        entity: u32,
        bone: Option<u32>,
        hardpoint: Option<u64>,
    ) -> Option<EntityTransform> {
        if bone.is_some() || hardpoint.is_some() {
            return None;
        }
        // An explicit frame (scale, rotation) first, else the default root
        // from position and yaw, as `Context::entity_transform` gives it.
        self.frames.get(&entity).copied().or_else(|| {
            Some(EntityTransform::from_position_yaw(
                *self.positions.get(&entity)?,
                self.facing.get(&entity)?[0],
            ))
        })
    }

    fn entity_team(&mut self, entity: u32) -> Option<i64> {
        self.teams.get(&entity).copied()
    }

    fn team_size(&mut self, team: i64) -> Option<i64> {
        self.team_sizes.get(&team).copied()
    }

    fn entity_filter_flags(&mut self, entity: u32) -> Option<u64> {
        self.flags.get(&entity).copied()
    }

    fn speed_scale(&mut self, entity: u32) -> Option<f64> {
        self.speed_scales.get(&entity).copied()
    }

    fn scene_point(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        _filter: SceneFilter,
    ) -> Option<Option<[f32; 3]>> {
        let [a, b, c] = self.floor?;
        assert_eq!((start[0], start[2]), (end[0], end[2]));
        let y = (a + b * f64::from(start[0]) + c * f64::from(start[2])) as f32;
        Some((start[1] >= y && y >= end[1]).then_some([start[0], y, start[2]]))
    }

    fn map_point(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        profile: Option<u64>,
    ) -> Option<Option<[f32; 3]>> {
        assert_eq!(profile, Some(0x0690_0000_0000_0065));
        self.scene_point(start, end, crate::expr::DROP_QUERY)
    }

    fn map_supports_mode(&mut self, mode: u64) -> Option<bool> {
        Some(self.map_modes.as_ref()?.contains(&mode))
    }

    fn match_seed(&mut self) -> Option<i64> {
        self.match_seed
    }

    fn button_held(&mut self, entity: u32, button: i64) -> Option<bool> {
        Some(self.held.get(&entity)?.contains(&button))
    }

    fn entity_member(&mut self, entity: u32, id: u32) -> Value {
        self.members
            .get(&(entity, id))
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn ruleset(&mut self, id: u32) -> Value {
        self.rulesets.get(&id).cloned().unwrap_or(Value::Null)
    }

    /// `STU_A3DEF368` is the mode entity.
    fn native(&mut self, config: &Json) -> Option<Value> {
        (class(config) == Some("STU_A3DEF368")).then_some(Value::Entity(MODE))
    }
}

const MODE: u32 = 0x8000_0001;

/// GetGameRulesetValue (`STU_3832D36C`, `Eval_STU_3832D36C`
/// 0x7FF789BDFAC0, GameSettings.md 15.2): `m_value` first, and a value
/// wins; else the ruleset default of its variable, a dynamic one or an
/// entity's member (`mode.#29450`: the Training Partner setting the
/// Practice Range's pad `26F8` and console `265F` read).
#[test]
fn a_ruleset_value_is_its_variable_else_the_default() {
    let mut world = World::default();
    world.rulesets.insert(29450, Value::Bool(true));
    world.rulesets.insert(7, Value::Integer(3));
    let member = json!({"$":"STU_3832D36C","m_value":{"$":"STU_919FD47C",
        "m_expression":{"$":"STUConfigVarExpressionData","m_fragments":null,
            "m_opcodes":[14,0,7,0,15,0],"m_dynamicVars":[var(29450)],"m_D99EF254":null},
        "m_configVars":[{"$":"STU_A3DEF368"}]}});
    assert_eq!(evaluate(&member, &mut world), Ok(Value::Bool(true)));
    world.members.insert((MODE, 29450), Value::Bool(false));
    assert_eq!(evaluate(&member, &mut world), Ok(Value::Bool(false)));
    let direct = json!({"$":"STU_3832D36C","m_value":var(7)});
    assert_eq!(evaluate(&direct, &mut world), Ok(Value::Integer(3)));
    world.variables.insert(7, Value::Integer(5));
    assert_eq!(evaluate(&direct, &mut world), Ok(Value::Integer(5)));
}

/// `STU_43CFA23F` (Custom String `5C14` in `1B4A`): the template with each
/// `{i}` replaced by its argument's text; a `{i}` with no argument stays.
#[test]
fn a_formatted_string_puts_its_arguments_text_in() {
    let mut world = World::default();
    world
        .variables
        .insert(1, Value::String("Level {0}: {1} s {2}".into()));
    let config = json!({"$":"STU_43CFA23F","m_6C54C35C":var(1),
        "m_367CCBF5":[int(3), float(1.5)],"m_EE729DCB":0});
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::String("Level 3: 1.50 s {2}".into()))
    );
}

fn var(id: u32) -> Json {
    json!({"$":"STUConfigVarDynamic","m_identifier":id,"m_60DB8F99":0,"m_EE729DCB":0})
}

fn int(value: i64) -> Json {
    json!({"$":"STUConfigVarInt","m_value":value})
}

fn float(value: f64) -> Json {
    json!({"$":"STUConfigVarFloat","m_value":value})
}

fn list(configs: &[Json]) -> Json {
    json!({"$":"STU_06610EBC","m_configVars":configs,"m_EE729DCB":0})
}

fn query(class: &str, operand: &str, value: Json) -> Json {
    json!({"$":class, operand:value, "m_EE729DCB":0})
}

/// `VARIABLE_ASSIGNMENTS.txt`: an assignment reads a config list as one
/// array, configs and nested lists in order; a failed config or a scalar
/// null gives no row, null members of an array stay, an empty list is an
/// empty array, and a direct variable's array stays one value.
#[test]
fn an_assignment_collects_a_config_list_into_one_array() {
    let mut world = World::default();
    world.variables.insert(
        1,
        Value::Array(vec![
            Value::Integer(3),
            Value::Null,
            Value::Array(vec![Value::Integer(4)]),
        ]),
    );
    let config = list(&[
        int(1),
        Json::Null,
        list(&[float(2.5), var(2)]),
        var(1),
        json!({"$":"STUConfigVarBool","m_value":1}),
    ]);
    assert_eq!(
        evaluate_value(&config, &mut world),
        Ok(Value::Array(vec![
            Value::Integer(1),
            Value::Float(2.5),
            Value::Integer(3),
            Value::Null,
            Value::Integer(4),
            Value::Bool(true),
        ]))
    );
    assert_eq!(
        evaluate_value(&list(&[]), &mut world),
        Ok(Value::Array(Vec::new()))
    );
    assert_eq!(
        evaluate_value(&json!({"$":"STU_06610EBC","m_configVars":null}), &mut world),
        Ok(Value::Array(Vec::new()))
    );
    assert_eq!(
        evaluate_value(&var(1), &mut world),
        Ok(world.variables[&1].clone())
    );
}

/// `VARIABLE_ASSIGNMENTS.txt`: the scalar read takes only the first config
/// of a list; the empty list fails, which reads as null here.
#[test]
fn a_scalar_read_of_a_config_list_takes_its_first_config() {
    let mut world = World::default();
    world.variables.insert(1, Value::Integer(7));
    assert_eq!(
        evaluate(&list(&[var(1), int(2)]), &mut world),
        Ok(Value::Integer(7))
    );
    assert_eq!(
        evaluate(&list(&[var(9), int(2)]), &mut world),
        Ok(Value::Null)
    );
    assert_eq!(evaluate(&list(&[]), &mut world), Ok(Value::Null));
    // A condition reads the first config's truth.
    let first = json!({"$":"STU_45EDF12D","m_814F8EC3":list(&[var(1)]),"m_value":int(7)});
    assert_eq!(evaluate(&first, &mut world), Ok(Value::Bool(true)));
}

/// `CONFIG_ARRAY_SELECTION.txt`: the index is a scalar (a missing one
/// selects 0, a float rounds half away from zero), the container is read
/// as an assignment, an element keeps its type, and a scalar container or
/// an index outside the array reads null.
#[test]
fn an_array_item_selects_by_index_from_an_array_only() {
    let mut world = World::default();
    world.variables.insert(
        1,
        Value::Array(vec![
            Value::Integer(10),
            Value::Null,
            Value::Array(vec![Value::Integer(5)]),
        ]),
    );
    world.variables.insert(2, Value::Integer(10));
    let item = |index: Json, container: Json| json!({"$":"STU_4BD39CFD","m_index":index,"m_814F8EC3":container,"m_EE729DCB":0});
    for (index, container, expected) in [
        (Json::Null, var(1), Value::Integer(10)),
        (float(1.5), var(1), Value::Array(vec![Value::Integer(5)])),
        (int(1), var(1), Value::Null),
        (int(3), var(1), Value::Null),
        (int(-1), var(1), Value::Null),
        (int(0), var(2), Value::Null),
        (int(1), list(&[int(4), int(6)]), Value::Integer(6)),
        (var(9), list(&[int(4), int(6)]), Value::Integer(4)),
    ] {
        assert_eq!(
            evaluate(&item(index.clone(), container.clone()), &mut world),
            Ok(expected),
            "{index} {container}"
        );
    }
}

/// `ENTITY_QUERIES.txt`: no entity, an invalid one or another value is
/// false; an existing one true; one the world doesn't know is unsupported.
#[test]
fn entity_exists_reads_the_world_for_valid_entities_only() {
    let mut world = World {
        exists: vec![OTHER],
        ..World::default()
    };
    let exists = |entity: Value, world: &mut World| {
        world.variables.insert(1, entity);
        evaluate(&query("STU_E72F6348", "m_entity", var(1)), world)
    };
    assert_eq!(
        exists(Value::Entity(OTHER), &mut world),
        Ok(Value::Bool(true))
    );
    assert_eq!(
        exists(Value::Array(vec![Value::Entity(OTHER)]), &mut world),
        Ok(Value::Bool(true))
    );
    for value in [
        Value::Entity(0),
        Value::Entity(0x1fff_ffff),
        Value::Null,
        Value::Integer(OTHER.into()),
    ] {
        assert_eq!(exists(value, &mut world), Ok(Value::Bool(false)));
    }
    assert_eq!(
        exists(Value::Entity(UNKNOWN), &mut world),
        Err(EvalError::UnsupportedConfig("STU_E72F6348".into()))
    );
}

/// `scene.py` (9B7648C3, 60146072, 32E6E4D8, 7D7D2470): the health total
/// as f32, the maximums; an invalid entity reads 0 for the pool sums and
/// fails (null) for the total.
#[test]
fn health_natives_read_the_body_totals() {
    let mut world = World::default();
    world.health.insert(BODY, (125.1, 200.0));
    let owner = json!({"$":"STU_B5A0CAF0"});
    let total = query("STU_9B7648C3", "m_entity", owner.clone());
    let current = json!({"$":"STU_32E6E4D8","m_entity":owner.clone()});
    let normal = json!({"$":"STU_7D7D2470","m_entity":owner.clone()});
    let most = query("STU_60146072", "m_entity", owner);
    assert_eq!(
        evaluate(&total, &mut world),
        Ok(Value::Float(f64::from(125.1_f32)))
    );
    assert_eq!(
        evaluate(&current, &mut world),
        Ok(Value::Float(f64::from(125.1_f32)))
    );
    assert_eq!(evaluate(&normal, &mut world), Ok(Value::Float(200.0)));
    assert_eq!(evaluate(&most, &mut world), Ok(Value::Float(200.0)));
    world.variables.insert(1, Value::Entity(0));
    for class in ["STU_32E6E4D8", "STU_7D7D2470", "STU_60146072"] {
        assert_eq!(
            evaluate(&query(class, "m_entity", var(1)), &mut world),
            Ok(Value::Float(0.0)),
            "{class}"
        );
    }
    assert_eq!(
        evaluate(&query("STU_9B7648C3", "m_entity", var(1)), &mut world),
        Ok(Value::Null)
    );
    world.variables.insert(1, Value::Entity(OTHER));
    assert_eq!(
        evaluate(&query("STU_9B7648C3", "m_entity", var(1)), &mut world),
        Err(EvalError::UnsupportedConfig("STU_9B7648C3".into()))
    );
}

#[test]
fn hero_resource_queries_use_the_named_entitys_own_components() {
    const HERO: u64 = 0x02e0_0000_0000_006e;
    const OTHER_HERO: u64 = 0x02e0_0000_0000_013b;
    let mut world = World::default();
    world.hero_components.insert(BODY, [None, Some(HERO)]);
    world.hero_components.insert(OTHER, [None, None]);
    let mut config = json!({
        "$":"STU_93DCDDFD","m_entity":var(1),"m_resourceKey":null,"m_EE729DCB":0
    });
    for (entity, expected) in [
        (BODY, Ok(Value::Asset(HERO))),
        // A Training Bot without 75/123 has no native hero, even when its
        // asset template names one. Actors without them are the same.
        (OTHER, Ok(Value::Null)),
        (0, Ok(Value::Null)),
        (
            UNKNOWN,
            Err(EvalError::UnsupportedConfig("STU_93DCDDFD".into())),
        ),
    ] {
        world.variables.insert(1, Value::Entity(entity));
        assert_eq!(evaluate(&config, &mut world), expected);
    }
    world
        .hero_components
        .insert(BODY, [Some(OTHER_HERO), Some(HERO)]);
    world.variables.insert(1, Value::Entity(BODY));
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Asset(OTHER_HERO)));
    // Component 75 exists but has a null resource: do not fall through to 123.
    world.hero_components.insert(BODY, [Some(0), Some(HERO)]);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Null));
    // A non-null resource key is not an arbitrary resource fallback.
    config["m_resourceKey"] = json!("0x02E000000000006E");
    assert_eq!(
        evaluate(&config, &mut world),
        Err(EvalError::UnsupportedConfig("STU_93DCDDFD".into()))
    );
}

/// `scene.py` (71A87E92): a bound entity's position; a vector that isn't
/// zero passes through; a zero vector or no entity fails (null).
#[test]
fn entity_position_reads_bound_entities_and_passes_vectors() {
    let mut world = World::default();
    world.positions.insert(OTHER, [1.0, 2.0, 3.0]);
    let position = query("STU_71A87E92", "m_entity", var(1));
    for (value, expected) in [
        (Value::Entity(OTHER), Ok(Value::Vector([1.0, 2.0, 3.0]))),
        (
            Value::Vector([0.0, 0.5, 0.0]),
            Ok(Value::Vector([0.0, 0.5, 0.0])),
        ),
        (Value::Vector([0.0; 3]), Ok(Value::Null)),
        (Value::Entity(0), Ok(Value::Null)),
        (Value::Null, Ok(Value::Null)),
        (
            Value::Entity(UNKNOWN),
            Err(EvalError::UnsupportedConfig("STU_71A87E92".into())),
        ),
    ] {
        world.variables.insert(1, value.clone());
        assert_eq!(evaluate(&position, &mut world), expected, "{value:?}");
    }
}

/// `Eval_STU_8CBDD81C` reads an entity's position, `Eval_STU_309B0570` its
/// velocity (0x7FF789B73D60). Without an entity the first fails (null) and
/// the second is a zero vector (0x7FF789C302E4). With `m_5B94EDB8` a body
/// without a component 33 still answers its movement's velocity.
#[test]
fn entity_position_and_velocity_are_distinct() {
    let mut world = World::default();
    world.positions.insert(OTHER, [1.0, 2.0, 3.0]);
    world.velocities.insert(OTHER, [4.0, -5.0, 6.0]);
    for (class, vector, missing) in [
        ("STU_8CBDD81C", [1.0, 2.0, 3.0], Value::Null),
        ("STU_0BA27A07", [1.0, 2.0, 3.0], Value::Null),
        ("STU_309B0570", [4.0, -5.0, 6.0], Value::Vector([0.0; 3])),
    ] {
        let config = query(class, "m_entity", var(1));
        for (value, expected) in [
            (Value::Entity(OTHER), Ok(Value::Vector(vector))),
            (Value::Entity(0), Ok(missing.clone())),
            (Value::Null, Ok(missing)),
            (
                Value::Entity(UNKNOWN),
                Err(EvalError::UnsupportedConfig(class.into())),
            ),
        ] {
            world.variables.insert(1, value.clone());
            assert_eq!(
                evaluate(&config, &mut world),
                expected,
                "{class}: {value:?}"
            );
        }
    }
    let mut anchored = query("STU_309B0570", "m_entity", var(1));
    anchored["m_5B94EDB8"] = json!({"$":"STUConfigVarBool","m_value":true});
    world.variables.insert(1, Value::Entity(OTHER));
    assert_eq!(
        evaluate(&anchored, &mut world),
        Ok(Value::Vector([4.0, -5.0, 6.0]))
    );
}

/// `STU_0165541D` and `STU_CF348C08` of a controller (0x7FF789CB6C30): the
/// current body with the hero category 0x40000 (D.Va's mech), else the
/// primary one with it (Junkrat while he drives his tire), else none.
#[test]
fn a_controllers_hero_body_is_the_current_one_only_if_it_is_a_hero() {
    const CONTROLLER: u32 = 0xa000_0100;
    struct Bodies([u64; 2]);
    impl Context for Bodies {
        fn owner(&mut self) -> Value {
            Value::Entity(CONTROLLER)
        }
        fn related_entity(&mut self, relation: EntityRelation, entity: u32) -> Option<u32> {
            assert_eq!(entity, CONTROLLER);
            Some(match relation {
                EntityRelation::CurrentBody => OTHER,
                EntityRelation::PossessedBody => BODY,
                EntityRelation::Controller => CONTROLLER,
                relation => panic!("{relation:?}"),
            })
        }
        fn entity_filter_flags(&mut self, entity: u32) -> Option<u64> {
            Some(self.0[usize::from(entity == BODY)])
        }
    }
    for class in ["STU_0165541D", "STU_CF348C08"] {
        let config = query(class, "m_entity", json!({"$":"STU_B5A0CAF0"}));
        for (current, primary, body) in [
            (0x5_4041, 0x5_4041, OTHER),
            (0x1_0000, 0x5_4041, BODY),
            (0x1_0000, 0x1_0000, 0),
        ] {
            assert_eq!(
                evaluate(&config, &mut Bodies([current, primary])),
                Ok(Value::Entity(body)),
                "{class}"
            );
        }
    }
}

/// `driver.py` (2200A66D, 021D01CD, C8C4C20D): the aim, the direction
/// along the ground and the heading in degrees, atan2(x, z); 66F3B89E the
/// side axis of the body's world matrix (0x7FF789C2B5E0).
#[test]
fn facing_natives_read_the_body_yaw_and_pitch() {
    let mut world = World::default();
    // A quarter turn to +x, looking 45 degrees down.
    world.facing.insert(BODY, [16384, 8192]);
    let owner = json!({"$":"STU_B5A0CAF0"});
    let read = |class: &str, world: &mut World| {
        evaluate(&query(class, "m_entity", owner.clone()), world).unwrap()
    };
    let half = f64::from(std::f32::consts::FRAC_1_SQRT_2);
    let Value::Vector(aim) = read("STU_2200A66D", &mut world) else {
        panic!("the aim is a vector");
    };
    assert!((aim[0] - half).abs() < 1e-6 && (aim[1] + half).abs() < 1e-6 && aim[2].abs() < 1e-6);
    assert_eq!(read("STU_2EDEE064", &mut world), Value::Vector(aim));
    let Value::Vector(flat) = read("STU_021D01CD", &mut world) else {
        panic!("the ground direction is a vector");
    };
    assert!((flat[0] - 1.0).abs() < 1e-6 && flat[1] == 0.0 && flat[2].abs() < 1e-6);
    // 66F3B89E: the side axis, (cos yaw, 0, -sin yaw), pitch ignored.
    let Value::Vector(side) = read("STU_66F3B89E", &mut world) else {
        panic!("the side axis is a vector");
    };
    assert!(side[0].abs() < 1e-6 && side[1] == 0.0 && (side[2] + 1.0).abs() < 1e-6);
    // D32169F6 is the model's up row, not aim up: pitch is ignored.
    assert_eq!(
        read("STU_D32169F6", &mut world),
        Value::Vector([0.0, 1.0, 0.0])
    );
    assert_eq!(read("STU_C8C4C20D", &mut world), Value::Float(90.0));
    assert_eq!(read("STU_CC53F52B", &mut world), Value::Float(90.0));
    world.facing.insert(BODY, [-32768, 0]);
    assert_eq!(read("STU_C8C4C20D", &mut world), Value::Float(-180.0));
    world.facing.insert(BODY, [0, 0]);
    assert_eq!(read("STU_C8C4C20D", &mut world), Value::Float(0.0));
    world.variables.insert(1, Value::Entity(OTHER));
    assert_eq!(
        evaluate(&query("STU_C8C4C20D", "m_entity", var(1)), &mut world),
        Err(EvalError::UnsupportedConfig("STU_C8C4C20D".into()))
    );
    world.variables.insert(1, Value::Entity(0));
    assert_eq!(
        evaluate(&query("STU_CC53F52B", "m_entity", var(1)), &mut world),
        Ok(Value::Float(0.0))
    );
    assert_eq!(
        evaluate(&query("STU_0F9E2904", "m_81A364DE", var(1)), &mut world),
        Ok(Value::Vector([0.0; 3]))
    );
}

#[test]
fn canonical_entity_preserves_live_ids_and_reports_unknown_context() {
    let mut world = World::default();
    world.exists.push(OTHER);
    let config = query("STU_1A3FA5B0", "m_entity", var(1));
    for (value, expected) in [
        (Value::Entity(OTHER), Ok(Value::Entity(OTHER))),
        (Value::Entity(0), Ok(Value::Entity(0))),
        (Value::Null, Ok(Value::Entity(0))),
        (
            Value::Entity(UNKNOWN),
            Err(EvalError::UnsupportedConfig("STU_1A3FA5B0".into())),
        ),
    ] {
        world.variables.insert(1, value);
        assert_eq!(evaluate(&config, &mut world), expected);
    }
    struct Gone;
    impl Context for Gone {
        fn variable(&mut self, _: Variable) -> Value {
            Value::Entity(OTHER)
        }
        fn entity_exists(&mut self, _: u32) -> Option<bool> {
            Some(false)
        }
    }
    assert_eq!(evaluate(&config, &mut Gone), Ok(Value::Entity(0)));
    // The place of a projectile that is gone is zero, not unknown.
    assert_eq!(
        evaluate(&query("STU_0F9E2904", "m_81A364DE", var(1)), &mut Gone),
        Ok(Value::Vector([0.0; 3]))
    );
}

#[test]
fn model_up_accepts_an_explicit_transform_and_rejects_unknown_entities() {
    let mut world = World::default();
    let config = query("STU_D32169F6", "m_entity", var(1));
    world.variables.insert(1, Value::Entity(UNKNOWN));
    assert_eq!(
        evaluate(&config, &mut world),
        Err(EvalError::UnsupportedConfig("STU_D32169F6".into()))
    );
    world.variables.insert(1, Value::Entity(0));
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Null));
    struct Rotated;
    impl Context for Rotated {
        fn variable(&mut self, _: Variable) -> Value {
            Value::Entity(OTHER)
        }
        fn entity_up(&mut self, entity: u32) -> Option<[f64; 3]> {
            (entity == OTHER).then_some([0.0, 0.0, 1.0])
        }
    }
    assert_eq!(
        evaluate(&config, &mut Rotated),
        Ok(Value::Vector([0.0, 0.0, 1.0]))
    );
}

#[test]
fn entity_space_config_inverts_scale_and_rotation_without_translating_directions() {
    let mut world = World::default();
    world.frames.insert(
        BODY,
        EntityTransform {
            rows: [[0.0, 0.0, 2.0], [0.0, 3.0, 0.0], [-4.0, 0.0, 0.0]],
            translation: [100.0, 200.0, 300.0],
        },
    );
    let mut config = json!({
        "$":"STU_588FF314", "m_entity":{"$":"STU_B5A0CAF0"},
        "m_1FDD7084":null, "m_AEE599AA":0, "m_hardPoint":null,
        "m_64E06CA4":{"$":"STUConfigVarVec3","m_value":{"X":0,"Y":0,"Z":-8}},
    });
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([2.0, 0.0, 0.0]))
    );
    config["m_AEE599AA"] = json!(1);
    config["m_64E06CA4"]["m_value"] = json!({"X":100,"Y":200,"Z":292});
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([2.0, 0.0, 0.0]))
    );
    config["m_1FDD7084"] = json!({"$":"STUConfigVarBool","m_value":true});
    config["m_64E06CA4"]["m_value"] = json!({"X":2,"Y":0,"Z":0});
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([100.0, 200.0, 292.0]))
    );
    config["m_AEE599AA"] = json!(0);
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([0.0, 0.0, -8.0]))
    );
    world.frames.remove(&BODY);
    assert_eq!(
        evaluate(&config, &mut world),
        Err(EvalError::UnsupportedConfig("STU_588FF314".into()))
    );
}

/// `STU_43CF7A79` (0x7FF78AA95C30, the resource evaluator): the entity
/// definition it names, and nothing of another kind.
#[test]
fn an_entity_definition_literal_is_its_guid() {
    let mut world = World::default();
    let literal = |guid: &str| json!({"$":"STU_43CF7A79","m_entityDef":guid,"m_resourceKey":null,"m_EE729DCB":0});
    assert_eq!(
        evaluate(&literal("0x0400000000002593"), &mut world),
        Ok(Value::Asset(0x0400_0000_0000_2593))
    );
    assert_eq!(
        evaluate(&literal("0x02E0000000000221"), &mut world),
        Err(EvalError::UnsupportedConfig("STU_43CF7A79".into()))
    );
}

/// `STU_C5148EFE` (0x7FF789BFB190): a point of an entity's frame in the
/// world; without an entity the identity (0x7FF789C26C80), so unchanged.
#[test]
fn a_point_of_an_entitys_frame_is_placed_in_the_world() {
    let mut world = World::default();
    // Facing +x: the frame's right is -z, its forward +x.
    world.frames.insert(
        BODY,
        EntityTransform {
            rows: [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
            translation: [100.0, 200.0, 300.0],
        },
    );
    world.variables.insert(1, Value::Entity(BODY));
    world.variables.insert(2, Value::Vector([2.0, 3.0, 5.0]));
    let config = json!({"$":"STU_C5148EFE","m_entity":var(1),"m_BD631144":var(2),
        "m_bone":null,"m_EE729DCB":0});
    // right*2 + up*3 + forward*5 + translation.
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([105.0, 203.0, 298.0]))
    );
    for map in [Value::Entity(0), Value::Null] {
        world.variables.insert(1, map);
        assert_eq!(
            evaluate(&config, &mut world),
            Ok(Value::Vector([2.0, 3.0, 5.0]))
        );
    }
    // A body whose frame isn't known is refused, not taken for the map.
    world.variables.insert(1, Value::Entity(OTHER));
    assert_eq!(
        evaluate(&config, &mut world),
        Err(EvalError::UnsupportedConfig("STU_C5148EFE".into()))
    );
}

/// `STU_0762B33A` (0x7FF789BFB820): the first direction's yaw and pitch
/// moved to within the limits (degrees) of the second's; differences wrap
/// across ±180 degrees; a zero vector gives zero.
#[test]
fn a_direction_is_kept_within_the_yaw_and_pitch_limits_of_another() {
    let mut world = World::default();
    let cone = |yaw: i64, pitch: i64| {
        json!({"$":"STU_0762B33A","m_32B00625":var(1),"m_3661BC45":var(2),
            "m_5023B9B0":int(yaw),"m_E26E5E09":int(pitch),"m_EE729DCB":0})
    };
    let mut direction = |from: [f64; 3], around: [f64; 3], yaw: i64, pitch: i64| {
        world.variables.insert(1, Value::Vector(from));
        world.variables.insert(2, Value::Vector(around));
        match evaluate(&cone(yaw, pitch), &mut world).unwrap() {
            Value::Vector(parts) => parts,
            other => panic!("a direction, not {other:?}"),
        }
    };
    let close = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
    let (sin30, cos30) = 30f64.to_radians().sin_cos();
    let (sin10, cos10) = 10f64.to_radians().sin_cos();
    // +x is 90 degrees right of +z: held at 30.
    let held = direction([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], 30, 90);
    assert!(close(held, [sin30, 0.0, cos30]), "{held:?}");
    // Within the cone: only normalized.
    let kept = direction([0.0, 0.0, 2.0], [0.0, 0.0, 1.0], 30, 90);
    assert!(close(kept, [0.0, 0.0, 1.0]), "{kept:?}");
    // 45 degrees down (pitch asin(−y)), held at 10.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let down = direction([0.0, -half, half], [0.0, 0.0, 1.0], 90, 10);
    assert!(close(down, [0.0, -sin10, cos10]), "{down:?}");
    // 170 and −170 degrees are 20 apart.
    let (sin170, cos170) = 170f64.to_radians().sin_cos();
    let across = direction([sin170, 0.0, cos170], [-sin170, 0.0, cos170], 30, 0);
    assert!(close(across, [sin170, 0.0, cos170]), "{across:?}");
    assert_eq!(
        direction([0.0; 3], [0.0, 0.0, 1.0], 30, 30),
        [0.0, 0.0, 0.0]
    );
}

/// `STU_D289FA32`: the world's size of the team `m_team` names (unset:
/// -1); a team it doesn't know is refused.
#[test]
fn a_team_size_reads_the_team_its_config_names() {
    let mut world = World {
        team_sizes: BTreeMap::from([(0, 3), (1, 2), (-1, 6)]),
        ..World::default()
    };
    let team = |index: i64| json!({"$":"STU_BD6CC023","m_6CE7A900":index,"m_EE729DCB":0});
    let size = |team: Json| query("STU_D289FA32", "m_team", team);
    assert_eq!(evaluate(&size(team(0)), &mut world), Ok(Value::Integer(3)));
    assert_eq!(evaluate(&size(team(1)), &mut world), Ok(Value::Integer(2)));
    let unset = json!({"$":"STU_D289FA32","m_EE729DCB":0});
    assert_eq!(evaluate(&unset, &mut world), Ok(Value::Integer(6)));
    assert_eq!(
        evaluate(&size(team(4)), &mut world),
        Err(EvalError::UnsupportedConfig("STU_D289FA32".into()))
    );
}

/// Control's stage picks (`0EC2` rid92/239/241/94) with the match's index
/// 699: `STU_4EC41E8A` takes the uniform table's entries 699
/// (0x7A3825C2 = 2050500034, 1 modulo 3) and 700 (0x0DAC73D4 = 229405652,
/// 0 modulo 2) from the image dump, so the first stage is 1 and the second
/// (rid239's index `699 + #7901`, an f32 sum) is 0; with bounds 1 and 2
/// (rid94) it is 1. Without a match index `STU_CBF6FF14` is unanswered.
#[test]
fn controls_stage_pick_indexes_the_clients_random_table() {
    let mut world = World {
        match_seed: Some(699),
        ..World::default()
    };
    let seed = json!({"$":"STU_CBF6FF14","m_EE729DCB":0});
    let pick = |index: Json, first: i64, second: i64| json!({"$":"STU_4EC41E8A","m_index":index,"m_1C002272":int(first),"m_52CAFE20":int(second),"m_EE729DCB":0});
    assert_eq!(
        evaluate(&pick(seed.clone(), 0, 2), &mut world),
        Ok(Value::Integer(1))
    );
    world.variables.insert(11_778, Value::Float(700.0));
    assert_eq!(
        evaluate(&pick(var(11_778), 0, 1), &mut world),
        Ok(Value::Integer(0))
    );
    assert_eq!(
        evaluate(&pick(var(11_778), 1, 2), &mut world),
        Ok(Value::Integer(1))
    );
    // The bounds in either order; unset fields are 0.
    assert_eq!(
        evaluate(&pick(var(11_778), 2, 1), &mut world),
        Ok(Value::Integer(1))
    );
    let unset = json!({"$":"STU_4EC41E8A","m_52CAFE20":int(2),"m_EE729DCB":0});
    assert_eq!(evaluate(&unset, &mut world), Ok(Value::Integer(2)));
    world.match_seed = None;
    assert_eq!(
        evaluate(&seed, &mut world),
        Err(EvalError::UnsupportedConfig("STU_CBF6FF14".into()))
    );
}

/// `Eval_STU_A2A35433`: whether the entity holds the logical button; no
/// entity gives no value, an entity whose buttons the world doesn't know
/// is unsupported.
#[test]
fn a_button_test_reads_the_entitys_held_buttons() {
    let mut world = World {
        held: BTreeMap::from([(BODY, vec![11])]),
        ..World::default()
    };
    let held = |button: i64| json!({"$":"STU_A2A35433","m_entity":var(1),"m_logicalButton":{"$":"STUConfigVarLogicalButton","m_logicalButton":button},"m_EE729DCB":0});
    assert_eq!(evaluate(&held(11), &mut world), Ok(Value::Null));
    world.variables.insert(1, Value::Entity(BODY));
    assert_eq!(evaluate(&held(11), &mut world), Ok(Value::Bool(true)));
    assert_eq!(evaluate(&held(12), &mut world), Ok(Value::Bool(false)));
    world.variables.insert(1, Value::Entity(UNKNOWN));
    assert_eq!(
        evaluate(&held(11), &mut world),
        Err(EvalError::UnsupportedConfig("STU_A2A35433".into()))
    );
}

/// `Eval_STU_ED807E07`: the mover's speed scale (`+0x4D8`); no entity or
/// an invalid one 0.0; an entity the world doesn't know is unsupported.
#[test]
fn the_speed_scale_reads_the_entitys_mover() {
    let mut world = World::default();
    world.speed_scales.insert(OTHER, 0.65);
    let scale = query("STU_ED807E07", "m_entity", var(1));
    for (value, expected) in [
        (Value::Entity(OTHER), Ok(Value::Float(0.65_f32.into()))),
        (Value::Entity(0), Ok(Value::Float(0.0))),
        (Value::Null, Ok(Value::Float(0.0))),
        (
            Value::Entity(UNKNOWN),
            Err(EvalError::UnsupportedConfig("STU_ED807E07".into())),
        ),
    ] {
        world.variables.insert(1, value.clone());
        assert_eq!(evaluate(&scale, &mut world), expected, "{value:?}");
    }
}

/// `Eval_STU_47703870` → 0x7FF789B2CB00: is the team hostile to the
/// script's entity. Without filter bit 28 another team, team −1 or 4 on
/// either side is; with it, another team; with it and no team, team 1.
#[test]
fn a_team_relation_tells_whether_the_team_is_hostile_to_the_owner() {
    let team = |index: i64| json!({"$":"STU_BD6CC023","m_6CE7A900":index,"m_EE729DCB":0});
    let hostile = |own: i64, flags: u64, team: Option<Json>| {
        let mut world = World::default();
        world.teams.insert(BODY, own);
        world.flags.insert(BODY, flags);
        let config = match team {
            Some(team) => query("STU_47703870", "m_team", team),
            None => json!({"$":"STU_47703870","m_EE729DCB":0}),
        };
        evaluate(&config, &mut world)
    };
    let team_0 = 1 << 23;
    let bit_28 = 1 << 28;
    for (own, flags, other, expected) in [
        (0, team_0, Some(0), false),
        (0, team_0, Some(1), true),
        (0, team_0, Some(4), true),
        (0, team_0, None, true),
        (-1, 0, Some(1), true),
        (0, team_0 | bit_28, Some(0), false),
        (0, team_0 | bit_28, Some(-1), true),
        (-1, bit_28, Some(1), true),
        (-1, bit_28, Some(0), false),
        (-1, bit_28, Some(-1), false),
    ] {
        assert_eq!(
            hostile(own, flags, other.map(team)),
            Ok(Value::Bool(expected)),
            "own {own}, flags {flags:X}, team {other:?}"
        );
    }
    let mut world = World::default();
    assert_eq!(
        evaluate(&query("STU_47703870", "m_team", team(0)), &mut world),
        Err(EvalError::UnsupportedConfig("STU_47703870".into()))
    );
}

/// `Eval_STU_16753B11`: the map supports the mode, or the mode is
/// `0230:0045`; no mode is false.
#[test]
fn a_mode_test_reads_the_maps_supported_modes() {
    let mode =
        |guid: u64| json!({"$":"STUConfigVarGameMode","m_gamemode":format!("0x{guid:016X}")});
    let supports = |guid: Option<u64>, world: &mut World| {
        let config = match guid {
            Some(guid) => query("STU_16753B11", "m_gamemode", mode(guid)),
            None => json!({"$":"STU_16753B11","m_EE729DCB":0}),
        };
        evaluate(&config, world)
    };
    let mut world = World::default();
    assert_eq!(
        supports(Some(0x0230_0000_0000_0045), &mut world),
        Ok(Value::Bool(true))
    );
    assert_eq!(supports(None, &mut world), Ok(Value::Bool(false)));
    assert_eq!(
        supports(Some(0x0230_0000_0000_0022), &mut world),
        Err(EvalError::UnsupportedConfig("STU_16753B11".into()))
    );
    world.map_modes = Some(vec![0x0230_0000_0000_0022]);
    assert_eq!(
        supports(Some(0x0230_0000_0000_0022), &mut world),
        Ok(Value::Bool(true))
    );
    assert_eq!(
        supports(Some(0x0230_0000_0000_0023), &mut world),
        Ok(Value::Bool(false))
    );
}

/// `ENTITY_TEAM_QUERY.txt`: bits 23 to 27 are teams 0 to 4 and the lowest
/// set one wins; the spectator bit, the player bits and the upper word
/// don't count; no team bit is -1.
#[test]
fn team_index_reads_the_lowest_team_bit_of_all_32_masks() {
    const NOISE: u64 = (1 << 28) | 0x0004_0001 | (0xffff_ffff << 32);
    for mask in 0..32_u64 {
        let expected = if mask == 0 {
            -1
        } else {
            i64::from(mask.trailing_zeros())
        };
        assert_eq!(team_from_filter(mask << 23), expected);
        assert_eq!(team_from_filter((mask << 23) | NOISE), expected);
    }
}

/// `ENTITY_TEAM_QUERY.txt`: no entity or an invalid one is -1; a valid one
/// asks the world.
#[test]
fn entity_team_asks_the_world_for_valid_entities_only() {
    let mut world = World::default();
    world.teams.insert(OTHER, 1);
    let team = query("STU_65ABFCCC", "m_target", var(1));
    for (value, expected) in [
        (Value::Entity(OTHER), Ok(Value::Integer(1))),
        (Value::Entity(0), Ok(Value::Integer(-1))),
        (Value::Null, Ok(Value::Integer(-1))),
        (
            Value::Entity(UNKNOWN),
            Err(EvalError::UnsupportedConfig("STU_65ABFCCC".into())),
        ),
    ] {
        world.variables.insert(1, value.clone());
        assert_eq!(evaluate(&team, &mut world), expected, "{value:?}");
    }
}

/// `CONFIG_EVALUATION.txt`: TeamIndex keeps its signed authored value, and
/// D3685C04 and 555DD49F write false with no local player; the console
/// variables have their values in the dump; 4B02509E is a 16 ms frame in
/// seconds (16 × 0.001f); BEDA850F finds no game ruleset row (no value).
#[test]
fn team_literal_local_input_and_console_variables_need_no_world() {
    let mut world = World::default();
    for (authored, expected) in [(0, 0), (1, 1), (4, 4), (-1, -1), (0xffff_ffff_i64, -1)] {
        assert_eq!(
            evaluate(
                &query("STU_BD6CC023", "m_6CE7A900", json!(authored)),
                &mut world
            ),
            Ok(Value::Integer(expected))
        );
    }
    assert_eq!(
        evaluate(&json!({"$":"STU_D3685C04","m_EE729DCB":0}), &mut world),
        Ok(Value::Bool(false))
    );
    assert_eq!(
        evaluate(&json!({"$":"STU_555DD49F","m_EE729DCB":0}), &mut world),
        Ok(Value::Bool(false))
    );
    assert_eq!(
        evaluate(&json!({"$":"STU_4B02509E","m_EE729DCB":0}), &mut world),
        Ok(Value::Float(f64::from(0.016_f32)))
    );
    assert_eq!(
        evaluate(&json!({"$":"STU_BEDA850F","m_EE729DCB":0}), &mut world),
        Ok(Value::Null)
    );
    for (hash, expected) in [
        (-507_386_878, Value::Integer(128)),
        (266_461_246, Value::Bool(false)),
        (-700_059_784, Value::Bool(false)),
        (-1_545_470_432, Value::Float(1.0)),
    ] {
        let cvar = json!({"$":"STU_A753DC79","m_74A2248F":hash,"m_EE729DCB":0});
        assert_eq!(evaluate(&cvar, &mut world), Ok(expected), "{hash}");
    }
    let unknown = json!({"$":"STU_A753DC79","m_74A2248F":1,"m_EE729DCB":0});
    assert_eq!(
        evaluate(&unknown, &mut world),
        Err(EvalError::UnsupportedConfig("STU_A753DC79".into()))
    );
}

/// `STU_68F68CD7` (`01CB` rid64) has only the base config's evaluate on
/// the client (0x7FF78A14CC10, `xor al, al`): no value, whatever its entity,
/// so the kill cam test falls through to its other operands.
#[test]
fn the_death_layers_server_only_bool_reads_as_the_clients_no_value() {
    let mut world = World::default();
    for entity in [json!({"$":"STU_B5A0CAF0"}), var(1)] {
        let config = json!({"$":"STU_68F68CD7","m_entity":entity,"m_EE729DCB":0});
        assert_eq!(evaluate(&config, &mut world), Ok(Value::Null));
    }
}

/// `Eval_STU_D0E0DA18` (0x7FF789BE29B0): a direction's yaw atan2(x, z) and
/// pitch asin(−y) in degrees, the vector normalized first, (0, 0, 1) for a
/// zero vector; `Eval_STU_B113D362` (0x7FF789BDC480) makes the direction
/// of a yaw and pitch in degrees again. Ashe's coach gun (`1513` rid18):
/// her facing's yaw, 55° down.
#[test]
fn yaw_and_pitch_in_degrees_make_a_direction_and_back() {
    let vector =
        |[x, y, z]: [f64; 3]| json!({"$":"STUConfigVarVec3","m_value":{"X":x,"Y":y,"Z":z}});
    let angles = |parts| json!({"$":"STU_D0E0DA18","m_3ABD589C":vector(parts),"m_EE729DCB":0});
    let direction = |yaw: Json, pitch: Json| json!({"$":"STU_B113D362","m_7C831A8D":yaw,"m_C0EDD7EC":pitch,"m_EE729DCB":0});
    let parts = |value: Result<Value, EvalError>| match value {
        Ok(Value::Vector(parts)) => parts,
        other => panic!("{other:?}"),
    };
    let close = |value: Result<Value, EvalError>, expected: [f64; 3]| {
        let parts = parts(value);
        assert!(
            parts
                .iter()
                .zip(expected)
                .all(|(part, expected)| (part - expected).abs() < 1e-5),
            "{parts:?} != {expected:?}"
        );
    };
    let mut world = World::default();
    close(
        evaluate(&angles([2.0, 0.0, 0.0]), &mut world),
        [90.0, 0.0, 0.0],
    );
    close(
        evaluate(&angles([3.0, 0.0, 3.0]), &mut world),
        [45.0, 0.0, 0.0],
    );
    close(
        evaluate(&angles([0.0, -1.0, 0.0]), &mut world),
        [0.0, 90.0, 0.0],
    );
    close(evaluate(&angles([0.0; 3]), &mut world), [0.0; 3]);

    let (sin, cos) = 55_f64.to_radians().sin_cos();
    close(
        evaluate(&direction(float(0.0), float(55.0)), &mut world),
        [0.0, -sin, cos],
    );
    close(
        evaluate(&direction(float(-90.0), Json::Null), &mut world),
        [-1.0, 0.0, 0.0],
    );
    // Back and forth: a direction 30° right of +z and 20° up.
    let start = forward(30_f64.to_radians(), -20_f64.to_radians());
    let [yaw, pitch, _] = parts(evaluate(&angles(start), &mut world));
    close(
        evaluate(&direction(float(yaw), float(pitch)), &mut world),
        start,
    );

    // `Eval_STU_9B5656C5` (0x7FF789BDC8E0): the turn from one direction
    // to another, the yaw wrapped to ±180 (0x7FF78A75AEC0). Set Facing
    // `1DB2` rid16 measures from (0, 0, 1).
    let turn = |from: [f64; 3], to: [f64; 3]| json!({"$":"STU_9B5656C5","m_5E57229B":vector(from),"m_794397AC":vector(to),"m_EE729DCB":0});
    close(
        evaluate(&turn([0.0, 0.0, 1.0], start), &mut world),
        [30.0, -20.0, 0.0],
    );
    // From 150° to −150°: 60° on, not 300° back.
    let behind = |degrees: f64| forward(degrees.to_radians(), 0.0);
    close(
        evaluate(&turn(behind(150.0), behind(-150.0)), &mut world),
        [60.0, 0.0, 0.0],
    );
    close(
        evaluate(&turn(behind(-150.0), behind(150.0)), &mut world),
        [-60.0, 0.0, 0.0],
    );
    close(evaluate(&turn([0.0; 3], start), &mut world), [0.0; 3]);
}

fn axis_rotation(point: Json, pivot: Json, angle: Json, axis: i64) -> Json {
    json!({"$":"STU_DADD0A1D","m_CFEC5F76":point,"m_220789B0":pivot,
        "m_ED584F48":angle,"m_C3681302":axis,"m_EE729DCB":0})
}

/// `Eval_STU_DADD0A1D` (0x7FF789BE8A20): point defaults forward,
/// pivot defaults zero, angle defaults zero, and axis defaults X.
#[test]
fn axis_rotation_uses_the_native_point_pivot_and_angle_defaults() {
    let mut world = World::default();
    for config in [
        json!({"$":"STU_DADD0A1D"}),
        axis_rotation(Json::Null, Json::Null, Json::Null, 0),
        axis_rotation(var(1), var(2), var(3), 0),
        axis_rotation(int(7), int(8), int(0), 0),
    ] {
        assert_eq!(
            evaluate(&config, &mut world),
            Ok(Value::Vector([0.0, 0.0, 1.0]))
        );
    }
    world.variables.insert(1, Value::Vector([0.0, 0.0, 1.0]));
    let cos = f32::from_bits(0xB33B_BD2E);
    let mut config = axis_rotation(var(1), Json::Null, float(90.0), 0);
    config.as_object_mut().unwrap().remove("m_C3681302");
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([0.0, -1.0, f64::from(cos)]))
    );
}

/// Native sinf(+90 degrees) is 1; cosf is 0xB33BBD2E after the
/// f32 multiplication by 0x3C8EFA35, not a mathematical zero.
#[test]
fn axis_rotation_matches_all_three_native_positive_quarter_turns() {
    let mut world = World::default();
    world.variables.insert(1, Value::Vector([1.0, 2.0, 3.0]));
    let cos = f32::from_bits(0xB33B_BD2E);
    for (axis, expected) in [
        (0, [1.0, 2.0 * cos - 3.0, 2.0 + 3.0 * cos]),
        (1, [3.0 + cos, 2.0, 3.0 * cos - 1.0]),
        (2, [cos - 2.0, 1.0 + 2.0 * cos, 3.0]),
    ] {
        assert_eq!(
            evaluate(
                &axis_rotation(var(1), Json::Null, float(90.0), axis),
                &mut world
            ),
            Ok(Value::Vector(expected.map(f64::from))),
            "axis {axis}"
        );
    }
}

/// Actual `0622` pos150: D0E0DA18(DADD0A1D(#3192, null, -90, 1)).
#[test]
fn ice_wall_orientation_reads_the_rotated_direction_as_yaw_and_pitch() {
    let mut world = World::default();
    world.variables.insert(3192, Value::Vector([0.0, 0.0, 1.0]));
    let rotation = axis_rotation(var(3192), Json::Null, float(-90.0), 1);
    assert_eq!(
        evaluate(&rotation, &mut world),
        Ok(Value::Vector([
            -1.0,
            0.0,
            f64::from(f32::from_bits(0xB33B_BD2E))
        ]))
    );
    assert_eq!(
        evaluate(&query("STU_D0E0DA18", "m_3ABD589C", rotation), &mut world),
        Ok(Value::Vector([-90.0, 0.0, 0.0]))
    );
}

#[test]
fn axis_rotation_narrows_before_subtraction_and_adds_the_pivot_after_rotation() {
    let mut world = World::default();
    world
        .variables
        .insert(1, Value::Vector([5.250_000_1, 7.500_000_1, -1.250_000_01]));
    world
        .variables
        .insert(2, Value::Vector([1.250_000_01, 2.500_000_01, 3.750_000_01]));
    world.variables.insert(3, Value::Float(90.000_001));
    let cos = f32::from_bits(0xB33B_BD2E);
    assert_eq!(
        evaluate(&axis_rotation(var(1), var(2), var(3), 1), &mut world),
        Ok(Value::Vector(
            [(-5.0 + 4.0 * cos) + 1.25, 7.5, (-5.0 * cos - 4.0) + 3.75].map(f64::from)
        ))
    );

    // An invalid raw enum skips trig even for NaN, but does not skip the
    // lossy f32 subtract/add round trip around a large pivot.
    world.variables.insert(1, Value::Vector([1.0; 3]));
    world.variables.insert(
        2,
        Value::Vector([33_554_432.0, -16_777_216.0, 33_554_432.0]),
    );
    world.variables.insert(3, Value::Float(f64::NAN));
    for axis in [-1, 3, 255] {
        assert_eq!(
            evaluate(&axis_rotation(var(1), var(2), var(3), axis), &mut world),
            Ok(Value::Vector([0.0; 3]))
        );
    }
}

/// TryGetVector (0x7FF789E75E70) follows only the first array member.
/// Its recursion does not turn an entity inside an array into a point.
#[test]
fn axis_rotation_reads_first_array_vectors_but_not_array_entities() {
    let mut world = World::default();
    world.positions.insert(OTHER, [4.0, 5.0, 6.0]);
    let vector = Value::Vector([4.0, 5.0, 6.0]);
    for (value, expected) in [
        (
            Value::Array(vec![vector.clone(), Value::Vector([9.0; 3])]),
            [4.0, 5.0, 6.0],
        ),
        (
            Value::Array(vec![Value::Array(vec![vector.clone()])]),
            [4.0, 5.0, 6.0],
        ),
        (Value::Array(vec![]), [0.0, 0.0, 1.0]),
        (
            Value::Array(vec![Value::Null, vector.clone()]),
            [0.0, 0.0, 1.0],
        ),
        (
            Value::Array(vec![Value::Integer(2), vector.clone()]),
            [0.0, 0.0, 1.0],
        ),
        (
            Value::Array(vec![Value::Entity(OTHER), vector.clone()]),
            [0.0, 0.0, 1.0],
        ),
        (
            Value::Array(vec![Value::Array(vec![Value::Entity(UNKNOWN)])]),
            [0.0, 0.0, 1.0],
        ),
    ] {
        world.variables.insert(1, value);
        assert_eq!(
            evaluate(
                &axis_rotation(var(1), Json::Null, Json::Null, 1),
                &mut world
            ),
            Ok(Value::Vector(expected))
        );
    }
    world.variables.insert(1, vector);
    let cos = f32::from_bits(0xB33B_BD2E);
    for (pivot, expected) in [
        (
            Value::Array(vec![Value::Array(vec![Value::Vector([1.0, 2.0, 3.0])])]),
            [4.0 + 3.0 * cos, 5.0, (3.0 * cos - 3.0) + 3.0],
        ),
        (
            Value::Array(vec![]),
            [6.0 + 4.0 * cos, 5.0, 6.0 * cos - 4.0],
        ),
        (
            Value::Array(vec![Value::Entity(UNKNOWN)]),
            [6.0 + 4.0 * cos, 5.0, 6.0 * cos - 4.0],
        ),
    ] {
        world.variables.insert(2, pivot);
        assert_eq!(
            evaluate(&axis_rotation(var(1), var(2), float(90.0), 1), &mut world),
            Ok(Value::Vector(expected.map(f64::from)))
        );
    }
}

#[test]
fn axis_rotation_requires_positions_only_for_direct_valid_entities() {
    let mut world = World::default();
    world.positions.insert(OTHER, [4.0, 5.0, 6.0]);
    let cos = f32::from_bits(0xB33B_BD2E);
    for (entity, point_expected, pivot_expected) in [
        (
            OTHER,
            Ok(Value::Vector(
                [6.0 + 4.0 * cos, 5.0, 6.0 * cos - 4.0].map(f64::from),
            )),
            Ok(Value::Vector(
                [(-5.0 - 4.0 * cos) + 4.0, 0.0, (-5.0 * cos + 4.0) + 6.0].map(f64::from),
            )),
        ),
        (
            0,
            Ok(Value::Vector([1.0, 0.0, f64::from(cos)])),
            Ok(Value::Vector([1.0, 0.0, f64::from(cos)])),
        ),
        (
            0xBFFF_FFFF,
            Ok(Value::Vector([1.0, 0.0, f64::from(cos)])),
            Ok(Value::Vector([1.0, 0.0, f64::from(cos)])),
        ),
        (
            UNKNOWN,
            Err(EvalError::UnsupportedConfig("STU_DADD0A1D".into())),
            Err(EvalError::UnsupportedConfig("STU_DADD0A1D".into())),
        ),
    ] {
        world.variables.insert(1, Value::Entity(entity));
        assert_eq!(
            evaluate(
                &axis_rotation(var(1), Json::Null, float(90.0), 1),
                &mut world
            ),
            point_expected
        );
        assert_eq!(
            evaluate(
                &axis_rotation(Json::Null, var(1), float(90.0), 1),
                &mut world
            ),
            pivot_expected
        );
    }
}

#[test]
fn axis_rotation_preserves_strict_operand_errors_and_field_shape() {
    let mut world = World::default();
    let mut config = axis_rotation(
        json!({"$":"UnknownPoint"}),
        json!({"$":"UnknownPivot"}),
        json!({"$":"UnknownAngle"}),
        3,
    );
    for (field, class) in [
        ("m_CFEC5F76", "UnknownPoint"),
        ("m_220789B0", "UnknownPivot"),
        ("m_ED584F48", "UnknownAngle"),
    ] {
        assert_eq!(
            evaluate(&config, &mut world),
            Err(EvalError::UnsupportedConfig(class.into()))
        );
        config[field] = Json::Null;
    }
    for (field, value) in [("m_unknown", Json::Null), ("m_EE729DCB", json!(1))] {
        let mut malformed = config.clone();
        malformed[field] = value;
        assert_eq!(
            evaluate(&malformed, &mut world),
            Err(EvalError::UnsupportedConfig("STU_DADD0A1D".into()))
        );
    }
}

/// `Eval_STU_A4F22D6B`: three numbers as x, y and z, an unset one 0
/// (`010C` rid93 sets x alone).
#[test]
fn three_numbers_make_a_vector() {
    let mut world = World::default();
    world.variables.insert(1, Value::Integer(3));
    let vector = json!({"$":"STU_A4F22D6B", "m_3DCE8650": var(1),
        "m_447C0E2E": float(0.1), "m_25252423": null, "m_EE729DCB":0});
    assert_eq!(
        evaluate(&vector, &mut world),
        Ok(Value::Vector([3.0, f64::from(0.1f32), 0.0]))
    );
}

/// `Eval_STU_9FA47317`: the first equal row, nested arrays opened, else -1.
#[test]
fn an_index_counts_the_rows_before_the_first_equal_one() {
    let mut world = World::default();
    let index = |wanted: Json| {
        json!({"$":"STU_9FA47317", "m_153EC56B": wanted, "m_814F8EC3": var(1),
        "m_EE729DCB":0})
    };
    // No array yet.
    assert_eq!(evaluate(&index(int(7)), &mut world), Ok(Value::Integer(-1)));
    let nested = Value::Array(vec![Value::Float(7.0), Value::Entity(OTHER)]);
    world.variables.insert(
        1,
        Value::Array(vec![Value::Integer(9), nested, Value::Integer(7)]),
    );
    world.variables.insert(2, Value::Entity(OTHER));
    for (wanted, at) in [(int(9), 0), (int(7), 1), (var(2), 2), (int(8), -1)] {
        assert_eq!(evaluate(&index(wanted), &mut world), Ok(Value::Integer(at)));
    }
    assert_eq!(
        evaluate(&index(Json::Null), &mut world),
        Ok(Value::Integer(-1))
    );
    // One value is an array of one.
    world.variables.insert(1, Value::Integer(7));
    assert_eq!(evaluate(&index(int(7)), &mut world), Ok(Value::Integer(0)));
    // `0F76` rid145: the place of the smallest number.
    world
        .variables
        .insert(1, Value::Array([4.0, 1.5, 1.5].map(Value::Float).to_vec()));
    let least = json!({"$":"STU_17330930", "m_814F8EC3": var(1),
        "m_A53100D5": int(0), "m_EE729DCB":0});
    assert_eq!(evaluate(&index(least), &mut world), Ok(Value::Integer(1)));
}

/// `Eval_STU_CB3CA9A2` with the filter of `1B4A`'s altitude: the length to
/// the hit, the whole length on a miss, both ends held to ±2000; no map or
/// a filter that names bodies can't be answered.
#[test]
fn a_clear_way_is_as_long_as_the_ray_to_its_first_hit() {
    let mut world = World::default();
    let mut distance = json!({"$":"STU_CB3CA9A2", "m_B4FC39B6": var(1),
        "m_FCC616FC": var(2), "m_instigator": var(1), "m_EE729DCB":0,
        "m_filter": {"$":"STUConfigVarFilter", "m_84065FD1":0, "m_condition":null,
            "m_C1903771": {"$":"STU_20DB8AB5", "m_C1903771":"0x0690000000000065",
                "m_EE729DCB":0}, "m_EE729DCB":0}});
    let unsupported = || Err(EvalError::UnsupportedConfig("STU_CB3CA9A2".into()));
    world.variables.insert(1, Value::Entity(BODY));
    world
        .variables
        .insert(2, Value::Vector([3.0, -10_000.0, 4.0]));
    world.positions.insert(BODY, [3.0, 9.0, 4.0]);
    assert_eq!(evaluate(&distance, &mut world), unsupported());
    let mut length = |floor: f64, distance: &Json| {
        world.floor = Some([floor, 0.0, 0.0]);
        match evaluate(distance, &mut world) {
            Ok(Value::Float(length)) => length,
            other => panic!("{other:?}"),
        }
    };
    // The length's square root is an estimate and one Newton step.
    assert!((length(1.0, &distance) - 8.0).abs() < 1e-5);
    assert_eq!(length(9.0, &distance), 0.0);
    assert!((length(-5000.0, &distance) - 2009.0).abs() < 1e-3);
    distance["m_filter"]["m_84065FD1"] = json!(1);
    assert_eq!(evaluate(&distance, &mut world), unsupported());
}

/// `Eval_STU_A37A910D`: no entity has a component 70 here, so no link; its
/// operands must still be known.
#[test]
fn a_linked_entity_is_none_without_component_70() {
    let mut world = World::default();
    let linked = |of: Json| {
        json!({"$":"STU_A37A910D", "m_152B6961": of, "m_A60150E2": int(1),
            "m_EE729DCB":0})
    };
    world.variables.insert(1, Value::Entity(OTHER));
    assert_eq!(evaluate(&linked(var(1)), &mut world), Ok(Value::Entity(0)));
    assert_eq!(
        evaluate(&linked(json!({"$":"Unknown"})), &mut world),
        Err(EvalError::UnsupportedConfig("Unknown".into()))
    );
}

/// `Eval_STU_6EDA44A7`: points in the entity's frame (side, up, forward),
/// each swept down `m_height`; the largest angle of a hit below the
/// entity's position when more than half the points hit, else 90. With
/// Reinhardt's barrier points (`0095` rid57): level ground is 0, a floor
/// falling 1 m a metre ahead is 45, out of reach 90, and the points turn
/// with the body.
#[test]
fn the_ground_drop_sweeps_down_under_points_ahead_of_the_entity() {
    let point = |z: f64| json!({"$":"STUConfigVarVec3","m_value":{"X":0.0,"Y":2.0,"Z":z}});
    let drop = json!({"$":"STU_6EDA44A7", "m_entity": var(1),
        "m_BD631144": list(&[point(0.75), point(1.0), point(1.5)]),
        "m_height": float(3.0), "m_EE729DCB":0});
    let mut world = World::default();
    world.variables.insert(1, Value::Entity(BODY));
    world.positions.insert(BODY, [10.0, 5.0, -4.0]);
    world.facing.insert(BODY, [0, 0]);
    let angle = |world: &mut World| match evaluate(&drop, world) {
        Ok(Value::Float(angle)) => angle,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        evaluate(&drop, &mut world),
        Err(EvalError::UnsupportedConfig("STU_6EDA44A7".into()))
    );
    world.floor = Some([5.0, 0.0, 0.0]);
    assert_eq!(angle(&mut world), 0.0);
    // Falling 1 m a metre along +z, through the feet.
    world.floor = Some([1.0, 0.0, -1.0]);
    assert!(
        (angle(&mut world) - 45.0).abs() < 0.01,
        "{}",
        angle(&mut world)
    );
    // Facing +x, the same floor runs sideways: level under the points.
    world.facing.insert(BODY, [16_384, 0]);
    world.floor = Some([5.0 + 10.0, -1.0, 0.0]);
    assert!(
        (angle(&mut world) - 45.0).abs() < 0.01,
        "{}",
        angle(&mut world)
    );
    world.floor = Some([1.0, 0.0, -1.0]);
    assert!(angle(&mut world).abs() < 0.01, "{}", angle(&mut world));
    world.floor = Some([-10.0, 0.0, 0.0]);
    assert_eq!(angle(&mut world), 90.0);
}

/// The client's arcsine polynomial: π/2 at ±1 (clamped beyond), odd, and
/// near but not equal to `asin` between (0.2460 at 0.25, where `asin`
/// gives 0.2527).
#[test]
fn the_clients_arcsine_is_its_polynomial() {
    for (sine, expected) in [
        (1.0f32, std::f32::consts::FRAC_PI_2),
        (2.0, std::f32::consts::FRAC_PI_2),
        (0.5, std::f32::consts::FRAC_PI_6),
        (-0.5, -std::f32::consts::FRAC_PI_6),
        (0.25, 0.2460),
        (0.0, 0.0),
    ] {
        assert!((client_asin(sine) - expected).abs() < 1e-4, "{sine}");
    }
}

/// The native barrier scale's owner fallback is one hop, not a recursive
/// walk through pet owners (`0x7FF789B2BE56`..`0x7FF789B2BE9D`).
#[test]
fn barrier_scale_prefers_own_row_then_owner_then_one() {
    struct ScaleWorld {
        own: Option<Value>,
        parent: Option<Value>,
        queries: Vec<u32>,
    }
    impl Context for ScaleWorld {
        fn variable(&mut self, _: Variable) -> Value {
            Value::Null
        }
        fn owner(&mut self) -> Value {
            Value::Entity(BODY)
        }
        fn related_entity(&mut self, relation: EntityRelation, entity: u32) -> Option<u32> {
            assert_eq!(relation, EntityRelation::Owner);
            assert_eq!(entity, BODY);
            Some(OTHER)
        }
        fn for_code(&mut self, entity: u32, identifier: u64) -> Option<Value> {
            assert_eq!(identifier, 0x0d80_0000_0000_254b);
            self.queries.push(entity);
            match entity {
                BODY => self.own.clone(),
                OTHER => self.parent.clone(),
                _ => panic!("unexpected owner traversal"),
            }
        }
    }
    for (own, parent, expected, queries) in [
        (
            Some(Value::Float(1.5)),
            Some(Value::Float(2.0)),
            1.5,
            vec![BODY],
        ),
        (
            Some(Value::Null),
            Some(Value::Float(2.0)),
            2.0,
            vec![BODY, OTHER],
        ),
        (None, None, 1.0, vec![BODY, OTHER]),
    ] {
        let mut world = ScaleWorld {
            own,
            parent,
            queries: Vec::new(),
        };
        let value = evaluate(&json!({"$":"STU_295F1CDE", "m_EE729DCB":0}), &mut world).unwrap();
        assert_eq!(value, Value::Float(expected));
        assert_eq!(world.queries, queries);
    }
}

#[test]
fn the_parent_translation_vector_is_not_the_body_velocity_or_a_missing_source() {
    let config = json!({"$":"STU_A851EEDD","m_entity":var(20)});
    let mut world = World::default();
    world.variables.insert(20, Value::Entity(BODY));
    assert_eq!(
        evaluate(&config, &mut world),
        Err(EvalError::UnsupportedConfig("STU_A851EEDD".into()))
    );
    world.parent_velocities.insert(BODY, [1.25, -2.0, 4.5]);
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([1.25, -2.0, 4.5]))
    );
    world.variables.insert(20, Value::Null);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Vector([0.0; 3])));
}

#[test]
fn eye_points_resolve_dynamic_entities_without_reconstructing_the_eye() {
    let mut world = World::default();
    world.eyes.insert(OTHER, [2.0, 3.125, 5.0]);
    world.positions.insert(OTHER, [20.0, 30.0, 50.0]);
    let config = query("STU_21A13145", "m_entity", var(92));
    world.variables.insert(92, Value::Entity(OTHER));
    assert_eq!(
        evaluate(&config, &mut world),
        Ok(Value::Vector([2.0, 3.125, 5.0]))
    );
    world.variables.insert(92, Value::Entity(UNKNOWN));
    assert_eq!(
        evaluate(&config, &mut world),
        Err(EvalError::UnsupportedConfig("STU_21A13145".into()))
    );
    for operand in [Value::Entity(0), Value::Null] {
        world.variables.insert(92, operand);
        assert_eq!(evaluate(&config, &mut world), Ok(Value::Null));
    }
}

/// `STU_BD2D717B` walks the participant list: selector byte 0 reads each
/// participant's current body, 1 his primary one (component 44 `+0xD0` and
/// `+0xD8`), neither his controller.
#[test]
fn the_participant_selector_reads_each_participants_body() {
    struct Participants(Option<Vec<u32>>);
    impl Context for Participants {
        fn variable(&mut self, _: Variable) -> Value {
            Value::Null
        }
        fn owner(&mut self) -> Value {
            Value::Entity(BODY)
        }
        fn participant_bodies(&mut self, primary: bool) -> Option<Vec<u32>> {
            let mut bodies = self.0.clone()?;
            if primary && !bodies.is_empty() {
                bodies[0] = UNKNOWN;
            }
            Some(bodies)
        }
    }
    let selector = |byte: u64| json!({"$":"STU_BD2D717B","m_B257A3A4":byte,"m_EE729DCB":0});
    let unsupported = || Err(EvalError::UnsupportedConfig("STU_BD2D717B".into()));
    let mut world = Participants(Some(vec![OTHER, BODY]));
    for (byte, first) in [(0, OTHER), (1, UNKNOWN)] {
        assert_eq!(
            evaluate(&selector(byte), &mut world),
            Ok(Value::Array(vec![
                Value::Entity(first),
                Value::Entity(BODY)
            ]))
        );
    }
    // The evaluate reads no other byte.
    assert_eq!(evaluate(&selector(2), &mut world), unsupported());
    world.0 = Some(Vec::new());
    assert_eq!(
        evaluate(&selector(0), &mut world),
        Ok(Value::Array(Vec::new()))
    );
    world.0 = None;
    assert_eq!(evaluate(&selector(0), &mut world), unsupported());
}

/// The entity relations take their operand as `ScriptValue_GetEntity`
/// (0x7FF789E74C20) does: an entity, an array's first element, else the
/// invalid id, which relates to none. `01CB` rid13 asks the current
/// possessor of the empty list rid14 wrote.
#[test]
fn an_entity_relation_of_an_operand_without_an_entity_relates_to_none() {
    struct Possessor(Value);
    impl Context for Possessor {
        fn variable(&mut self, _: Variable) -> Value {
            self.0.clone()
        }
        fn owner(&mut self) -> Value {
            Value::Entity(BODY)
        }
        fn related_entity(&mut self, relation: EntityRelation, entity: u32) -> Option<u32> {
            assert_eq!(relation, EntityRelation::CurrentPossessor);
            (entity == BODY).then_some(OTHER)
        }
    }
    let config = json!({"$":"STU_F7262B36","m_801B298F":var(769),"m_EE729DCB":0});
    for (operand, expected) in [
        (Value::Array(Vec::new()), 0),
        (Value::Null, 0),
        (Value::Integer(i64::from(BODY)), 0),
        (Value::Array(vec![Value::Integer(i64::from(BODY))]), 0),
        (Value::Array(vec![Value::Entity(BODY)]), OTHER),
        (
            Value::Array(vec![Value::Array(vec![Value::Entity(BODY)])]),
            OTHER,
        ),
        (Value::Entity(BODY), OTHER),
    ] {
        let mut world = Possessor(operand.clone());
        assert_eq!(
            evaluate(&config, &mut world),
            Ok(Value::Entity(expected)),
            "{operand:?}"
        );
    }
    // An entity the world doesn't know stays refused.
    assert_eq!(
        evaluate(&config, &mut Possessor(Value::Entity(UNKNOWN))),
        Err(EvalError::UnsupportedConfig("STU_F7262B36".into()))
    );
}

#[test]
fn model_basis_getters_preserve_hardpoint_rotation_and_scale() {
    const HARDPOINT: u64 = 0x0dc0_0000_0000_0001;
    struct BasisWorld {
        replacement: Option<Value>,
    }
    impl Context for BasisWorld {
        fn variable(&mut self, variable: Variable) -> Value {
            match variable.id {
                1 => Value::Entity(BODY),
                2 => Value::Asset(HARDPOINT),
                3 => Value::Asset(0),
                4 => Value::Entity(0),
                5 => Value::Entity(UNKNOWN),
                6 => Value::Asset(HARDPOINT + 1),
                _ => Value::Null,
            }
        }
        fn native(&mut self, _config: &Json) -> Option<Value> {
            self.replacement.clone()
        }
        fn entity_transform(
            &mut self,
            entity: u32,
            bone: Option<u32>,
            hardpoint: Option<u64>,
        ) -> Option<EntityTransform> {
            if entity != BODY || bone.is_some() {
                return None;
            }
            match hardpoint {
                None => Some(EntityTransform::IDENTITY),
                // Rotation cycles X→Y→Z; local scales are2,3,4. Native
                // C29180 stores these basis columns, not normalized axes.
                Some(HARDPOINT) => Some(EntityTransform {
                    rows: [[0.0, 0.0, 4.0], [2.0, 0.0, 0.0], [0.0, 3.0, 0.0]],
                    translation: [101.0, 102.0, 103.0],
                }),
                _ => None,
            }
        }
    }
    let mut world = BasisWorld { replacement: None };
    for (class, hardpoint_basis, root_basis) in [
        ("STU_24087C9E", [4.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ("STU_EE66D6C3", [0.0, 0.0, 3.0], [0.0, 1.0, 0.0]),
    ] {
        let mut config = json!({
            "$":class, "m_entity":var(1), "m_hardPoint":var(2), "m_EE729DCB":0,
        });
        assert_eq!(
            evaluate(&config, &mut world),
            Ok(Value::Vector(hardpoint_basis))
        );
        for hardpoint in [Json::Null, var(3)] {
            config["m_hardPoint"] = hardpoint;
            assert_eq!(evaluate(&config, &mut world), Ok(Value::Vector(root_basis)));
        }
        config["m_hardPoint"] = var(2);
        for entity in [Json::Null, var(4)] {
            config["m_entity"] = entity;
            assert_eq!(evaluate(&config, &mut world), Ok(Value::Null));
        }
        config["m_entity"] = var(5);
        let unsupported = Err(EvalError::UnsupportedConfig(class.into()));
        assert_eq!(evaluate(&config, &mut world), unsupported);
        config["m_entity"] = var(1);
        config["m_hardPoint"] = var(6);
        assert_eq!(evaluate(&config, &mut world), unsupported);
        world.replacement = Some(Value::Vector([9.0, 8.0, 7.0]));
        assert_eq!(
            evaluate(&config, &mut world),
            Ok(Value::Vector([9.0, 8.0, 7.0]))
        );
        world.replacement = None;
    }
}
