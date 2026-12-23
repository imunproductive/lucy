use super::*;
use std::collections::BTreeMap;

use serde_json::json;

use crate::graph::GraphStore;

#[derive(Default)]
struct Vars {
    instance: BTreeMap<u32, Value>,
    entity: BTreeMap<u32, Value>,
    reads: Vec<Variable>,
}

impl Context for Vars {
    fn variable(&mut self, variable: Variable) -> Value {
        self.reads.push(variable);
        let values = match variable.scope {
            Scope::Instance => &self.instance,
            Scope::Entity => &self.entity,
        };
        values.get(&variable.id).cloned().unwrap_or(Value::Null)
    }

    fn parent_variable(&mut self, levels: u8, variable: Variable) -> Value {
        match (levels, variable.scope, variable.id) {
            (1, Scope::Instance, 14152) => Value::Asset(0x02e0_0000_0000_0002),
            _ => Value::Null,
        }
    }

    fn entity_member(&mut self, entity: u32, id: u32) -> Value {
        match (entity, id) {
            (0xa000_0100, 7423) => Value::Integer(23),
            _ => Value::Null,
        }
    }

    fn ruleset(&mut self, id: u32) -> Value {
        match id {
            10265 => Value::Float(1.0),
            _ => Value::Null,
        }
    }

    fn native(&mut self, config: &Json) -> Option<Value> {
        match class(config)? {
            "STU_37F20D24" => Some(Value::Asset(0x0230_0000_0000_0018)),
            _ => None,
        }
    }
}

fn variable(id: u32, scope: Scope) -> Json {
    json!({
        "$": "STUConfigVarDynamic",
        "m_identifier": id,
        "m_60DB8F99": scope == Scope::Entity,
    })
}

fn expression(opcodes: Json, dynamics: &[Json], floats: &[f64], configs: &[Json]) -> Json {
    json!({
        "$": "STU_919FD47C",
        "m_configVars": configs,
        "m_expression": {
            "m_opcodes": opcodes,
            "m_dynamicVars": dynamics,
            "m_D99EF254": floats,
        },
    })
}

#[test]
fn authored_pairs_look_up_the_first_matching_key_and_encode_as_typed_pairs() {
    use crate::wire::{ValueEncoding, WireError, write_value};
    use lucy_core::bits::BitWriter;

    let row = |key: &str, message: &str| {
        json!({
            "$":"STU_98DD1872", "m_EE729DCB":0,
            "m_key":{"$":"STU_B70476F3","m_548E5344":key,"m_resourceKey":null},
            "m_value":{"$":"STUConfigVarGameMessage","m_gameMessage":message,"m_resourceKey":null},
        })
    };
    let mut literal = json!({
        "$":"STU_7757D403", "m_EE729DCB":0,
        "m_configVars":[
            row("0x0A90000000000042", "0x0240000000000003"),
            row("0x0A90000000000042", "0x0240000000000004"),
        ],
    });
    let mut context = Vars::default();
    let map = evaluate(&literal, &mut context).unwrap();
    assert_eq!(
        evaluate(&literal["m_configVars"][0]["m_key"], &mut context),
        Ok(Value::Asset(0x0a90_0000_0000_0042))
    );
    assert!(truthy(&map));
    context.instance.insert(1, map.clone());
    let lookup = expression(
        json!([8, 0, 8, 1, 17, 0]),
        &[variable(1, Scope::Instance), variable(2, Scope::Instance)],
        &[],
        &[],
    );
    for (key, result) in [
        (0x0a90_0000_0000_0042, Value::Asset(0x0240_0000_0000_0003)),
        (0x0a90_0000_0000_0043, Value::Null),
    ] {
        context.instance.insert(2, Value::Asset(key));
        assert_eq!(evaluate(&lookup, &mut context), Ok(result));
    }
    literal["m_configVars"][0]["m_key"]["m_548E5344"] = json!("0x0240000000000042");
    assert_eq!(
        evaluate(&literal["m_configVars"][0]["m_key"], &mut context),
        Err(EvalError::UnsupportedConfig("STU_B70476F3".into()))
    );
    assert_eq!(
        evaluate(&literal, &mut context),
        Err(EvalError::UnsupportedConfig("STU_7757D403".into()))
    );
    literal["m_configVars"] = Json::Null;
    let empty = evaluate(&literal, &mut context).unwrap();
    assert_eq!(empty, Value::Pairs(Vec::new()));
    assert!(!truthy(&empty));
    // A position reads the value of that row.
    context.instance.insert(2, Value::Integer(1));
    assert_eq!(
        evaluate(&lookup, &mut context),
        Ok(Value::Asset(0x0240_0000_0000_0004))
    );
    // The type-12 pair array read at D57899: tag 15, subtype 7, the count,
    // a clear keyed bit, a clear "untagged" bit, then each key and value.
    let mut bits = BitWriter::new();
    write_value(&mut bits, &map, ValueEncoding::Compact).unwrap();
    let mut expected = BitWriter::new();
    expected.bits(15, 4).unwrap();
    expected.bits(7, 3).unwrap();
    expected.w_u16(2);
    expected.bit(false);
    expected.bit(false);
    for (key, message) in [(0x42, 3), (0x42, 4)] {
        for guid in [0x0a90_0000_0000_0000 | key, 0x0240_0000_0000_0000 | message] {
            expected.bits(9, 4).unwrap();
            expected.bit(true);
            expected.bits(guid >> 48, 16).unwrap();
            expected.w_var(guid as u32);
        }
    }
    assert_eq!(bits.as_bytes(), expected.as_bytes());
    assert_eq!(bits.bit_len(), expected.bit_len());
    let mut bits = BitWriter::new();
    assert_eq!(
        write_value(&mut bits, &map, ValueEncoding::Explicit),
        Err(WireError::InvalidValue)
    );
    assert_eq!(bits.bit_len(), 0);
}

/// A ray profile literal is its asset (what Moira's `10E4` rid67 stores in
/// `#8518` for her orbs' `m_C1903771`); a GUID of another type is refused.
#[test]
fn a_ray_profile_literal_evaluates_to_its_asset() {
    let mut literal = json!({
        "$":"STU_20DB8AB5", "m_C1903771":"0x0690000000000120", "m_resourceKey":null,
    });
    let mut context = Vars::default();
    assert_eq!(
        evaluate(&literal, &mut context),
        Ok(Value::Asset(0x0690_0000_0000_0120))
    );
    literal["m_C1903771"] = json!("0x0240000000000120");
    assert_eq!(
        evaluate(&literal, &mut context),
        Err(EvalError::UnsupportedConfig("STU_20DB8AB5".into()))
    );
}

#[test]
fn fieldless_native_resource_evaluates_to_a_zero_asset() {
    let literal = json!({"$":"STU_ABB6C23E", "m_EE729DCB":0, "m_resourceKey":null});
    let mut context = Vars::default();
    assert_eq!(evaluate(&literal, &mut context), Ok(Value::Asset(0)));

    for (field, value) in [
        ("m_resourceKey", json!("0x0D80000000000015")),
        ("m_EE729DCB", json!(1)),
        ("m_unknown", json!("0x0D80000000000015")),
    ] {
        let mut config = literal.clone();
        config[field] = value;
        assert_eq!(
            evaluate(&config, &mut context),
            Err(EvalError::UnsupportedConfig("STU_ABB6C23E".into()))
        );
    }
}

const FILTER_OWNER: u32 = 0xa000_0101;
const REQUIRED_TAG: u64 = 0x0d60_0000_0000_0069;
const SECOND_TAG: u64 = 0x0d60_0000_0000_0042;
const EXCLUDED_TAG: u64 = 0x0d60_0000_0000_0041;

#[derive(Default)]
struct FilterWorld {
    entity: Option<u32>,
    flags: Option<u64>,
    tags: BTreeMap<u64, bool>,
}

impl Context for FilterWorld {
    fn owner(&mut self) -> Value {
        self.entity.map_or(Value::Null, Value::Entity)
    }

    fn entity_filter_flags(&mut self, entity: u32) -> Option<u64> {
        assert_eq!(entity, FILTER_OWNER);
        self.flags
    }

    fn has_target_tag(&mut self, entity: u32, tag: u64) -> Option<bool> {
        assert_eq!(entity, FILTER_OWNER);
        self.tags.get(&tag).copied()
    }
}

fn tag_config(tag: u64) -> Json {
    json!({"$":"STU_357DABBB", "m_7D7C86A1":format!("0x{tag:016X}"), "m_resourceKey":null})
}

fn tag_list(tags: &[u64]) -> Json {
    json!({
        "$":"STU_06610EBC",
        "m_configVars": tags.iter().copied().map(tag_config).collect::<Vec<_>>(),
    })
}

fn entity_filter(exclusion: u64) -> Json {
    json!({
        "$":"STU_AC829876",
        "m_entity":{"$":"STU_B5A0CAF0"},
        "m_filter":{
            "$":"STUConfigVarFilter",
            "m_84065FD1":0x3fff_ffff,
            "m_4EA686DB":exclusion,
        },
    })
}

#[test]
fn entity_filter_distinguishes_rejection_from_unavailable_facts() {
    let mut config = entity_filter(2);
    config["m_filter"]["m_9C7BD8B8"] =
        json!({"$":"STU_357DABBB", "m_7D7C86A1":null, "m_resourceKey":null});
    config["m_filter"]["m_B486603E"] = tag_config(REQUIRED_TAG);
    let mut world = FilterWorld {
        entity: Some(FILTER_OWNER),
        ..Default::default()
    };
    let unknown = Err(EvalError::UnsupportedConfig("STU_AC829876".into()));
    assert_eq!(evaluate(&config, &mut world), unknown);
    world.tags.insert(REQUIRED_TAG, false);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(false)));
    world.tags.insert(REQUIRED_TAG, true);
    assert_eq!(evaluate(&config, &mut world), unknown);
    world.flags = Some(0x100);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(true)));
    world.flags = Some(2 | 0x100);
    world.tags.clear();
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(false)));
    // A relation word: the owner is the searcher, so friendly, and
    // requiring a hostile entity (2) fails it (`Filter_TestTeamMasks`).
    config["m_filter"]["m_66747E7D"] = json!(2);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(false)));
    config["m_filter"]["m_66747E7D"] = json!(4);
    world.flags = Some(0x100);
    world.tags.insert(REQUIRED_TAG, true);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(true)));
}

/// The filter's tag lists as the client tests them (0x7FF789C1EC70 →
/// 0x7FF789CC2FD0): `m_9C7BD8B8` any, `m_B486603E` all, `m_8B2A4DF3`
/// none; `m_C1903771` (+0x70) is not read there.
#[test]
fn entity_filter_applies_any_all_and_excluded_tag_lists() {
    let mut config = entity_filter(0);
    config["m_filter"]["m_9C7BD8B8"] = tag_list(&[SECOND_TAG, REQUIRED_TAG]);
    config["m_filter"]["m_B486603E"] = tag_list(&[REQUIRED_TAG]);
    config["m_filter"]["m_8B2A4DF3"] = tag_config(EXCLUDED_TAG);
    let mut world = FilterWorld {
        entity: Some(FILTER_OWNER),
        tags: BTreeMap::from([(REQUIRED_TAG, true), (EXCLUDED_TAG, false)]),
        ..Default::default()
    };
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(true)));
    world.tags.insert(REQUIRED_TAG, false);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(false)));
    world.tags.insert(REQUIRED_TAG, true);
    world.tags.insert(EXCLUDED_TAG, true);
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(false)));
    world.tags.remove(&EXCLUDED_TAG);
    let unsupported = Err(EvalError::UnsupportedConfig("STU_AC829876".into()));
    assert_eq!(evaluate(&config, &mut world), unsupported);
    world.tags.insert(EXCLUDED_TAG, false);
    config["m_filter"]["m_9C7BD8B8"]["m_configVars"] =
        json!([tag_config(REQUIRED_TAG), {"$":"unresolved-tag-config"}]);
    assert_eq!(evaluate(&config, &mut world), unsupported,);
}

/// A filter with `m_condition` (the killer hints of `010C`, `00A4`, `01A3`,
/// `003D`: a hero tag and `#392.id(1216) == 2.0`): the masks and tag lists
/// still reject an entity, but one they pass is unanswered, since the
/// evaluator doesn't bind the condition's candidate.
#[test]
fn entity_filter_with_a_condition_answers_only_rejections() {
    let mut config = entity_filter(0);
    config["m_filter"]["m_B486603E"] = tag_config(REQUIRED_TAG);
    config["m_filter"]["m_condition"] = json!({"$":"STUConfigVarBool", "m_value":1});
    let mut world = FilterWorld {
        entity: Some(FILTER_OWNER),
        tags: BTreeMap::from([(REQUIRED_TAG, false)]),
        ..Default::default()
    };
    assert_eq!(evaluate(&config, &mut world), Ok(Value::Bool(false)));
    world.tags.insert(REQUIRED_TAG, true);
    assert_eq!(
        evaluate(&config, &mut world),
        Err(EvalError::UnsupportedConfig("STU_AC829876".into()))
    );
}

/// `STU_783B4CF0` with `m_7BE02F89` an identifier of none (Zenyatta's
/// `0176`) or a named pool (Doomfist's `249D`, `0DDD` rid8) reads the pool
/// kind as when it is unset: the client's component 51 slot 14
/// (`0x7FF7894D0530`) sums the kind's pools without the name. The maximum's
/// class (`STU_68883EAC`) refuses a named pool.
#[test]
fn pool_health_reads_a_named_pool_as_its_kind() {
    struct Pools;
    impl Context for Pools {
        fn owner(&mut self) -> Value {
            Value::Entity(FILTER_OWNER)
        }

        fn body_health(
            &mut self,
            _entity: u32,
            scope: HealthScope,
            kind: Option<PoolKind>,
            maximum: bool,
        ) -> Option<f64> {
            assert_eq!(scope, HealthScope::All);
            assert_eq!((kind, maximum), (Some(PoolKind::Health), false));
            Some(50.0)
        }
    }
    let identifier = |guid: Json| json!({"$":"STUConfigVarIdentifier", "m_identifier":guid, "m_resourceKey":null, "m_EE729DCB":0});
    let health = |class: &str, pool: Json| {
        json!({"$":class, "m_entity":{"$":"STU_B5A0CAF0"},
            "m_7E8B666C":{"$":"STU_297E1A30", "m_7E8B666C":0}, "m_7BE02F89":pool})
    };
    let mut world = Pools;
    for pool in [Json::Null, json!("0x0D8000000000249D")] {
        assert_eq!(
            evaluate(&health("STU_783B4CF0", identifier(pool)), &mut world),
            Ok(Value::Float(50.0))
        );
    }
    assert_eq!(
        evaluate(
            &health("STU_68883EAC", identifier(json!("0x0D8000000000249D"))),
            &mut world
        ),
        Err(EvalError::UnsupportedConfig("STU_68883EAC".into()))
    );
}

#[test]
fn native_health_families_preserve_scope_kind_and_missing_entity_semantics() {
    use crate::vitals::{PoolFlags, Vitals};

    const BODY: u32 = 0xa000_0101;
    struct Pools {
        owner: u32,
        vitals: Vitals,
    }
    impl Context for Pools {
        fn owner(&mut self) -> Value {
            Value::Entity(self.owner)
        }
        fn body_health(
            &mut self,
            entity: u32,
            scope: HealthScope,
            kind: Option<PoolKind>,
            maximum: bool,
        ) -> Option<f64> {
            (entity == BODY).then(|| self.vitals.scoped_amount(scope, kind, maximum))
        }
    }
    let mut world = Pools {
        owner: BODY,
        vitals: Vitals::empty(),
    };
    world
        .vitals
        .add_pool(PoolKind::Health, 200.0, 150.0)
        .unwrap();
    world.vitals.add_pool(PoolKind::Armour, 50.0, 40.0).unwrap();
    world
        .vitals
        .add_pool(PoolKind::Shields, 25.0, 10.0)
        .unwrap();
    world
        .vitals
        .add_pool_with_flags(
            PoolKind::Shields,
            750.0,
            600.0,
            PoolFlags {
                temporary: true,
                normal: false,
                exclude_from_normal: false,
            },
            None,
        )
        .unwrap();
    let query = |class: &str, kind: Option<usize>| {
        let mut config = json!({"$":class, "m_entity":{"$":"STU_B5A0CAF0"}});
        if let Some(kind) = kind {
            config["m_7E8B666C"] = json!({"$":"STU_297E1A30", "m_7E8B666C":kind});
        }
        config
    };
    for (class, expected) in [
        ("STU_32E6E4D8", 200.0),
        ("STU_7D7D2470", 275.0),
        ("STU_9B7648C3", 800.0),
        ("STU_60146072", 1025.0),
    ] {
        assert_eq!(
            evaluate(&query(class, None), &mut world),
            Ok(Value::Float(expected))
        );
    }
    for (kind, normal, all) in [
        (0, [150.0, 200.0], [150.0, 200.0]),
        (1, [40.0, 50.0], [40.0, 50.0]),
        (2, [10.0, 25.0], [610.0, 775.0]),
    ] {
        for (class, expected) in [
            ("STU_783B4CF0", all[0]),
            ("STU_68883EAC", all[1]),
            ("STU_F1C45C59", normal[0]),
            ("STU_005D99E6", normal[1]),
        ] {
            assert_eq!(
                evaluate(&query(class, Some(kind)), &mut world),
                Ok(Value::Float(expected))
            );
        }
    }
    for class in [
        "STU_783B4CF0",
        "STU_68883EAC",
        "STU_F1C45C59",
        "STU_005D99E6",
    ] {
        // C2AC30/C2AF70: invalid/null is native zero; a genuinely missing
        // valid entity fails lookup, rather than masquerading as a corpse.
        world.owner = 0;
        assert_eq!(
            evaluate(&query(class, Some(0)), &mut world),
            Ok(Value::Float(0.0))
        );
        world.owner = 0xa000_0201;
        assert_eq!(
            evaluate(&query(class, Some(0)), &mut world),
            Err(EvalError::UnsupportedConfig(class.into())),
        );
        world.owner = BODY;
    }
    world.vitals = Vitals::empty();
    for class in [
        "STU_783B4CF0",
        "STU_68883EAC",
        "STU_F1C45C59",
        "STU_005D99E6",
    ] {
        assert_eq!(
            evaluate(&query(class, Some(0)), &mut world),
            Ok(Value::Float(0.0))
        );
    }
}

/// `STU_7042F028` (`180A`): the identifier map lists its rows in the
/// native buckets' order (`0x416C % 8` = 4 after `0x4170 % 8` = 0), a
/// `STU_45B0D2B2` row as the array of its graph resources.
#[test]
fn authored_identifier_map_keeps_bucket_order() {
    let graph = |index: u64| json!({"$":"STU_105E1BCC", "m_graph":format!("0x{:016X}", 0x0580_0000_0000_0000 | index)});
    let config = json!({"$":"STU_7042F028", "m_92829780":[
        {"$":"STU_D8196947", "m_identifier":"0x01C000000000416C",
         "m_value":{"$":"STU_45B0D2B2", "m_configVars":[graph(0x027f), graph(0x17df)]}},
        {"$":"STU_D8196947", "m_identifier":"0x01C0000000004170",
         "m_value":{"$":"STUConfigVarInt", "m_value":3}},
    ]});
    assert_eq!(
        evaluate(&config, &mut EmptyContext),
        Ok(Value::Map(vec![
            (Value::Integer(0x4170), Value::Integer(3)),
            (
                Value::Integer(0x416c),
                Value::Array(vec![
                    Value::Asset(0x0580_0000_0000_027f),
                    Value::Asset(0x0580_0000_0000_17df)
                ])
            ),
        ]))
    );
}

/// `STU_038C32E8` evaluates as the integer config does: its enum.
#[test]
fn an_enum_config_evaluates_to_its_value() {
    let config = json!({"$":"STU_038C32E8", "m_3CE40E49":2});
    assert_eq!(evaluate(&config, &mut EmptyContext), Ok(Value::Integer(2)));
    let unset = json!({"$":"STU_038C32E8"});
    assert_eq!(evaluate(&unset, &mut EmptyContext), Ok(Value::Integer(0)));
}

#[test]
fn direct_target_tag_query_reads_membership_on_the_typed_entity() {
    let query = json!({
        "$":"STU_25ECB55F", "m_88B0050A":"0x0D60000000000069", "m_entity":{"$":"STU_B5A0CAF0"}
    });
    let mut world = FilterWorld {
        entity: Some(FILTER_OWNER),
        ..Default::default()
    };
    assert_eq!(
        evaluate(&query, &mut world),
        Err(EvalError::UnsupportedConfig("STU_25ECB55F".into())),
    );
    for present in [true, false] {
        world.tags.insert(REQUIRED_TAG, present);
        assert_eq!(evaluate(&query, &mut world), Ok(Value::Bool(present)));
    }
    world.entity = None;
    assert_eq!(evaluate(&query, &mut world), Ok(Value::Bool(false)));
}

#[test]
fn distinguishes_identifiers_arrays_entities_and_float_comparisons() {
    let id = Value::Asset(5);
    assert!(!equal(&id, &Value::Integer(5)));
    assert!(equal(&id, &Value::Bool(true)));
    assert!(equal(&Value::Integer(1), &Value::Float(1.000001)));
    assert!(!equal(&Value::Integer(1), &Value::Float(1.001)));
    assert!(equal(&Value::Float(0.0), &Value::Null));
    assert!(equal(&Value::Array(vec![id.clone()]), &id));
    assert!(!truthy(&Value::Array(vec![
        Value::Bool(false),
        Value::Bool(true)
    ])));
    assert!(!truthy(&Value::Entity(0xbfff_ffff)));
    assert!(truthy(&Value::Entity(0xa000_0101)));
    assert_eq!(to_int(&Value::Array(vec![Value::Float(-2.5)]), 0), -3);
    assert_eq!(to_int(&id, 9), 9);
    assert_eq!(round_half_away(4_294_967_296.0), 0);
}

#[test]
fn short_circuit_preserves_the_deciding_operand_and_scope_reads() {
    let variables = [variable(1, Scope::Instance), variable(2, Scope::Entity)];
    let mut context = Vars {
        instance: BTreeMap::from([(1, Value::Float(0.0))]),
        entity: BTreeMap::from([(2, Value::Integer(7))]),
        ..Vars::default()
    };
    let and = expression(json!([8, 0, 2, 4, 8, 1, 0]), &variables, &[], &[]);
    assert_eq!(evaluate(&and, &mut context).unwrap(), Value::Float(0.0));
    assert_eq!(
        context.reads,
        [Variable {
            scope: Scope::Instance,
            id: 1
        }]
    );
    context.reads.clear();
    let or = expression(json!([8, 0, 3, 4, 8, 1, 0]), &variables, &[], &[]);
    assert_eq!(evaluate(&or, &mut context).unwrap(), Value::Integer(7));
    assert_eq!(
        context.reads,
        [
            Variable {
                scope: Scope::Instance,
                id: 1
            },
            Variable {
                scope: Scope::Entity,
                id: 2
            }
        ],
    );
    let lvalue_expression = expression(json!([9, 1, 0]), &variables, &[], &[]);
    assert_eq!(
        lvalue(&lvalue_expression).unwrap(),
        Some(Variable {
            scope: Scope::Entity,
            id: 2
        })
    );
}

#[test]
fn executes_only_the_selected_path_and_bounds_nested_expressions() {
    let untaken = expression(json!([6, 0, 2, 255, 6, 1, 0]), &[], &[1.0, 7.0], &[]);
    assert_eq!(
        evaluate(&untaken, &mut EmptyContext).unwrap(),
        Value::Float(7.0)
    );
    for (opcodes, offset, reason) in [
        (json!([1, 0]), 0, "non-progressing jump"),
        (json!([1, 2]), 0, "jump leaves the stream"),
        (json!([10, 1]), 0, "truncated opcode"),
        (json!([23]), 0, "expression stack underflow"),
        (json!([1, -1]), 1, "expected a byte"),
    ] {
        let config = expression(opcodes, &[], &[], &[]);
        assert_eq!(
            evaluate(&config, &mut EmptyContext),
            Err(EvalError::MalformedBytecode { offset, reason }),
        );
    }
    let inner = expression(json!([6, 0, 0]), &[], &[3.0], &[]);
    let nested = expression(json!([14, 0, 0]), &[], &[], &[inner]);
    assert_eq!(
        evaluate_with_budget(&nested, &mut EmptyContext, 3),
        Err(EvalError::BudgetExceeded {
            offset: 2,
            limit: 3
        }),
    );
    assert_eq!(
        evaluate_with_budget(&nested, &mut EmptyContext, 4).unwrap(),
        Value::Float(3.0)
    );
}

#[test]
fn builds_maps_with_integer_keys_and_reports_unknown_opcodes() {
    let map = expression(
        json!([6, 0, 6, 1, 6, 2, 6, 3, 19, 2, 0]),
        &[],
        &[1.0, 2.5, 3.0, 4.0],
        &[],
    );
    assert_eq!(
        evaluate(&map, &mut EmptyContext),
        Ok(Value::Map(vec![
            (Value::Integer(1), Value::Float(2.5)),
            (Value::Integer(3), Value::Float(4.0)),
        ]))
    );
    let short = expression(json!([6, 0, 19, 1]), &[], &[1.0], &[]);
    assert_eq!(
        evaluate(&short, &mut EmptyContext),
        Err(EvalError::MalformedBytecode {
            offset: 2,
            reason: "expression stack underflow"
        })
    );
    assert_eq!(
        evaluate(&expression(json!([59]), &[], &[], &[]), &mut EmptyContext),
        Err(EvalError::UnsupportedOpcode {
            opcode: 59,
            offset: 0
        }),
    );
}

#[test]
fn angle_opcodes_convert_and_round_trigonometry_to_float32() {
    let f32 = |value: f64| f64::from(value as f32);
    let unary = |opcode: u8, operand: f64| {
        let config = expression(json!([6, 0, opcode]), &[], &[operand], &[]);
        evaluate(&config, &mut EmptyContext).unwrap()
    };
    let pi = f32(std::f64::consts::PI);
    assert_eq!(unary(40, 180.0), Value::Float(pi));
    assert_eq!(unary(41, pi), Value::Float(180.0));
    assert_eq!(unary(42, 0.5), Value::Float(f32(0.5_f64.sin())));
    assert_eq!(unary(43, 0.0), Value::Float(1.0));
    assert_eq!(unary(44, 0.0), Value::Float(0.0));
    // In degrees.
    assert_eq!(unary(46, 30.0), Value::Float(0.5));
    assert_eq!(unary(47, 60.0), Value::Float(0.5));
    assert_eq!(unary(48, 45.0), Value::Float(1.0));
    // atan2 takes y below x on the stack.
    let atan2 = |opcode: u8| {
        let config = expression(json!([6, 0, 6, 1, opcode]), &[], &[1.0, -1.0], &[]);
        evaluate(&config, &mut EmptyContext).unwrap()
    };
    assert_eq!(atan2(45), Value::Float(f32(1.0_f64.atan2(-1.0))));
    assert_eq!(atan2(49), Value::Float(135.0));
}

#[test]
fn random_float_lies_between_the_asset_bounds() {
    struct Samples(Vec<u64>);

    impl Context for Samples {
        fn random_u64(&mut self) -> Option<u64> {
            self.0.pop()
        }

        fn mode_random(&mut self) -> Option<f64> {
            Some(0.25)
        }
    }

    let config = json!({"$": "STU_BE0BD267", "m_min": 2, "m_max": 4.5});
    let mut context = Samples(vec![1 << 63, u64::MAX, 0]);
    for expected in [2.0, 4.5, 3.25] {
        assert_eq!(evaluate(&config, &mut context), Ok(Value::Float(expected)));
    }
    // A context without a random stream can't answer.
    assert_eq!(
        evaluate(&config, &mut EmptyContext),
        Err(EvalError::UnsupportedConfig("STU_BE0BD267".into())),
    );
    // The fieldless "random" number (`STU_B182C5C9`) is the mode entity's
    // value for the match: the same every evaluation, whatever the random
    // stream holds; a world that doesn't know it can't answer.
    let unit = json!({"$": "STU_B182C5C9"});
    let mut context = Samples(vec![1 << 63, 0]);
    for _ in 0..2 {
        assert_eq!(evaluate(&unit, &mut context), Ok(Value::Float(0.25)));
    }
    assert_eq!(
        evaluate(&unit, &mut EmptyContext),
        Err(EvalError::UnsupportedConfig("STU_B182C5C9".into())),
    );
}

#[test]
fn least_value_reads_numbers_as_f32_and_others_as_the_default() {
    // `0CBB` st40: the lowest of #12114 with the default 9999.
    let least = |values: Value| {
        let mut context = Vars::default();
        context.instance.insert(12114, values);
        evaluate(
            &json!({
                "$": "STU_17330930",
                "m_814F8EC3": variable(12114, Scope::Instance),
                "m_A53100D5": {"$": "STUConfigVarInt", "m_value": 9999},
            }),
            &mut context,
        )
    };
    assert_eq!(least(Value::Array(Vec::new())), Ok(Value::Float(9999.0)));
    assert_eq!(least(Value::Null), Ok(Value::Float(9999.0)));
    assert_eq!(
        least(Value::Array(vec![
            Value::Float(12.5),
            Value::Array(vec![Value::Integer(3)]),
            Value::Float(0.1),
        ])),
        Ok(Value::Float(f64::from(0.1_f32)))
    );
    // A value that is no number counts as the default.
    assert_eq!(
        least(Value::Array(vec![Value::Entity(5), Value::Integer(10_000)])),
        Ok(Value::Float(9999.0))
    );
}

#[test]
fn tag_query_lists_the_entities_of_each_tag_once() {
    const FIRST: u64 = 0x0d60_0000_0000_04b3;
    const SECOND: u64 = 0x0d60_0000_0000_0310;
    struct Tagged;
    impl Context for Tagged {
        fn entities_with_tag(&mut self, tag: u64) -> Option<Vec<u32>> {
            match tag {
                FIRST => Some(vec![7, 8]),
                SECOND => Some(vec![8, 9]),
                _ => Some(Vec::new()),
            }
        }

        fn has_target_tag(&mut self, entity: u32, tag: u64) -> Option<bool> {
            self.entities_with_tag(tag)
                .map(|entities| entities.contains(&entity))
        }
    }
    let query = |tag: Json| json!({"$": "STU_EB216A0B", "m_9C7BD8B8": tag, "m_B486603E": null});
    assert_eq!(
        evaluate(&query(tag_list(&[FIRST, SECOND])), &mut Tagged),
        Ok(Value::Array(vec![
            Value::Entity(7),
            Value::Entity(8),
            Value::Entity(9)
        ]))
    );
    assert_eq!(
        evaluate(&query(tag_config(SECOND)), &mut Tagged),
        Ok(Value::Array(vec![Value::Entity(8), Value::Entity(9)]))
    );
    // A world that can't list tagged entities can't answer.
    assert_eq!(
        evaluate(&query(tag_config(FIRST)), &mut EmptyContext),
        Err(EvalError::UnsupportedConfig("STU_EB216A0B".into())),
    );
    // `m_B486603E`: every one of its tags; `m_8B2A4DF3`: none of them
    // (0x7FF789CC5310). With no tag of `m_9C7BD8B8`, the first required
    // tag lists the candidates.
    let mut required = query(tag_config(FIRST));
    required["m_B486603E"] = tag_config(SECOND);
    assert_eq!(
        evaluate(&required, &mut Tagged),
        Ok(Value::Array(vec![Value::Entity(8)]))
    );
    let mut excluded = query(tag_config(FIRST));
    excluded["m_8B2A4DF3"] = tag_config(SECOND);
    assert_eq!(
        evaluate(&excluded, &mut Tagged),
        Ok(Value::Array(vec![Value::Entity(7)]))
    );
    let mut only_required = query(Json::Null);
    only_required["m_B486603E"] = tag_list(&[SECOND, FIRST]);
    assert_eq!(
        evaluate(&only_required, &mut Tagged),
        Ok(Value::Array(vec![Value::Entity(8)]))
    );
    // The first entity (`STU_B3E67A36`), none when nothing matches.
    let mut first = excluded.clone();
    first["$"] = json!("STU_B3E67A36");
    assert_eq!(evaluate(&first, &mut Tagged), Ok(Value::Entity(7)));
    first["m_9C7BD8B8"] = tag_config(0x0d60_0000_0000_0001);
    assert_eq!(evaluate(&first, &mut Tagged), Ok(Value::Entity(0)));
    // Every entity (no tag to list them by), or a participant filter on
    // entities whose filter word the world doesn't know: not run.
    assert!(evaluate(&query(Json::Null), &mut Tagged).is_err());
    let mut filtered = query(tag_config(FIRST));
    filtered["m_filter"] = json!({"$": "STUConfigVarFilter", "m_84065FD1": 1});
    assert!(evaluate(&filtered, &mut Tagged).is_err());
}

/// A participant filter (`STU_B3E67A36` in Mercy's `0071`: an ally hero,
/// not herself, with a hero's tag): the candidates come from the
/// filter's own tag list, and each must pass the filter as
/// `STU_AC829876` tests it.
#[test]
fn a_tag_query_with_only_a_filter_lists_the_entities_that_pass_it() {
    const MERCY: u64 = 0x0d60_0000_0000_00f8;
    const OWNER: u32 = 1;
    struct Match;
    impl Context for Match {
        fn owner(&mut self) -> Value {
            Value::Entity(OWNER)
        }

        fn entities_with_tag(&mut self, tag: u64) -> Option<Vec<u32>> {
            Some(if tag == MERCY {
                vec![OWNER, 2, 3]
            } else {
                Vec::new()
            })
        }

        fn has_target_tag(&mut self, entity: u32, tag: u64) -> Option<bool> {
            Some(tag == MERCY && entity <= 3)
        }

        fn entity_filter_flags(&mut self, _entity: u32) -> Option<u64> {
            Some(1)
        }

        fn entity_team(&mut self, entity: u32) -> Option<i64> {
            Some(if entity == 3 { 1 } else { 0 })
        }
    }
    let filter = json!({"$": "STUConfigVarFilter", "m_84065FD1": 1, "m_1E14CCA8": 0,
        "m_4EA686DB": 0, "m_27CF71D5": 0, "m_66747E7D": 1, "m_89831602": 4,
        "m_B486603E": tag_config(MERCY)});
    let query = json!({"$": "STU_EB216A0B", "m_filter": filter.clone()});
    assert_eq!(
        evaluate(&query, &mut Match),
        Ok(Value::Array(vec![Value::Entity(2)]))
    );
    let first = json!({"$": "STU_B3E67A36", "m_filter": filter});
    assert_eq!(evaluate(&first, &mut Match), Ok(Value::Entity(2)));
    // C1DA20 skips ADAAE0's mask test only when all six mask words are
    // zero. A tag-only direct-hit predicate must still test its tags.
    let mut tag_only = json!({"$": "STUConfigVarFilter", "m_84065FD1": 0,
        "m_1E14CCA8": 0, "m_4EA686DB": 0, "m_27CF71D5": 0,
        "m_66747E7D": 0, "m_89831602": 0, "m_8B2A4DF3": tag_config(MERCY)});
    // ADAAE0 itself still rejects the empty masks; only C1DA20 bypasses it.
    assert!(FilterMasks::words(&tag_only).passes_none());
    assert!(!FilterMasks::words(&tag_only).passes(1, true, false));
    assert_eq!(
        passes_filter_as_candidate(&tag_only, 4, &mut Match),
        Ok(true)
    );
    assert_eq!(
        passes_filter_as_candidate(&tag_only, 2, &mut Match),
        Ok(false)
    );
    tag_only["m_8B2A4DF3"] = Json::Null;
    tag_only["m_condition"] = json!({"$": "STUConfigVarBool", "m_value": 0});
    assert_eq!(
        passes_filter_as_candidate(&tag_only, 4, &mut Match),
        Ok(false)
    );
    // Any nonzero restriction re-enables the ordinary mask admission;
    // in particular any=0 is not a wildcard for a require-only filter.
    for field in ["m_1E14CCA8", "m_4EA686DB", "m_66747E7D", "m_89831602"] {
        let restricted = json!({"$": "STUConfigVarFilter", (field): 1});
        assert!(FilterMasks::words(&restricted).passes_none(), "{field}");
        assert_eq!(
            passes_filter_as_candidate(&restricted, 4, &mut Match),
            Ok(false)
        );
    }
    // A filter with a condition is not run.
    let conditioned = json!({"$": "STU_B3E67A36", "m_filter": {"$": "STUConfigVarFilter",
        "m_84065FD1": 1, "m_B486603E": tag_config(MERCY), "m_condition": {"$": "STUConfigVarBool", "m_value": 1}}});
    assert!(evaluate(&conditioned, &mut Match).is_err());
}

#[test]
fn retail_constant_boolean_queries_reject_unrecognized_forms() {
    for class in ["STU_4A101787", "STU_E95A9C77"] {
        assert_eq!(
            evaluate(&json!({"$":class, "m_EE729DCB":0}), &mut EmptyContext),
            Ok(Value::Bool(false))
        );
        for invalid in [
            json!({"$":class, "m_EE729DCB":1}),
            json!({"$":class, "m_entity":{"$":"STU_B5A0CAF0"}}),
        ] {
            assert_eq!(
                evaluate(&invalid, &mut EmptyContext),
                Err(EvalError::UnsupportedConfig(class.into()))
            );
        }
    }
}

#[test]
fn authored_random_expression_preserves_operand_types_and_inclusive_bounds() {
    struct Samples([u64; 3], usize);

    impl Context for Samples {
        fn random_u64(&mut self) -> Option<u64> {
            let sample = self.0.get(self.1).copied();
            self.1 += 1;
            sample
        }
    }

    let delay = expression(json!([6, 0, 6, 1, 69, 0]), &[], &[6.0, 12.0], &[]);
    let mut samples = Samples([1 << 63, 0, 2], 0);
    assert_eq!(evaluate(&delay, &mut samples), Ok(Value::Float(9.0)));
    let high = json!({"$":"STUConfigVarInt","m_value":3});
    let low = json!({"$":"STUConfigVarInt","m_value":1});
    let inclusive = expression(json!([14, 0, 14, 1, 69, 0]), &[], &[], &[high, low]);
    assert_eq!(evaluate(&inclusive, &mut samples), Ok(Value::Integer(3)));
    assert_eq!(samples.1, 3);

    let integral = expression(json!([6, 0, 6, 1, 70, 0]), &[], &[1.0, 2.0], &[]);
    assert_eq!(
        evaluate(&integral, &mut Samples([0; 3], 0)),
        Ok(Value::Integer(1))
    );
    assert_eq!(
        evaluate_with_budget(&inclusive, &mut Samples([0; 3], 0), 3),
        Err(EvalError::BudgetExceeded {
            offset: 4,
            limit: 3
        }),
    );
}

#[test]
#[ignore = "requires the game data derived from a 1.74 install (just test-game <install>)"]
fn authored_controller_hud_and_soldier_config_values_match_python() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap();
    let mut context = Vars {
        instance: BTreeMap::from([
            (28, Value::Integer(1)),
            (
                375,
                Value::Array(vec![Value::Bool(false), Value::Bool(true)]),
            ),
            (581, Value::Float(1.5)),
            (6884, Value::Float(rounded(0.511))),
            (6885, Value::Float(rounded(0.1))),
            (
                8449,
                Value::Array(vec![Value::Integer(1), Value::Integer(2)]),
            ),
            (11938, Value::Integer(7)),
            (17937, Value::Entity(0xa000_0100)),
            (25485, Value::Bool(true)),
        ]),
        entity: BTreeMap::from([
            (31, Value::Integer(1)),
            (9537, Value::Float(0.5)),
            (17153, Value::Bool(true)),
            (17154, Value::Asset(0x02e0_0000_0000_006e)),
            (27534, Value::Bool(true)),
        ]),
        ..Vars::default()
    };
    // Existing Python expr.evaluate against the same target graph fields
    // and scoped fixture variables. The timeout vector includes f32 bits.
    for (graph, rid, field, expected) in [
        (0x13c0, 6, "m_value", Value::Bool(false)),
        (0x13c0, 20, "m_condition", Value::Bool(true)),
        (0x13c1, 3, "m_condition", Value::Integer(7)),
        (0x0c90, 0, "m_16432044", Value::Asset(0x02e0_0000_0000_006e)),
        (0x288a, 10, "m_condition", Value::Bool(true)),
        (0x288b, 14, "m_hero", Value::Asset(0x02e0_0000_0000_0002)),
        (0x20e4, 3, "m_87276FE6", Value::Integer(23)),
        (0x0254, 8, "m_value", Value::Integer(30)),
    ] {
        let node = graphs.graph(graph).unwrap().by_rid(rid).unwrap();
        assert_eq!(
            evaluate(node.field(field).unwrap(), &mut context).unwrap(),
            expected,
            "{graph:04x} rid {rid} {field}"
        );
    }
    for (graph, state, field, expected) in [
        (
            0x0254,
            51,
            "m_timeout",
            Value::Float(f64::from(f32::from_bits(0x3f44_3958))),
        ),
        (0x0257, 12, "m_value", Value::Float(7.5)),
        (0x0258, 0, "m_05BE62DD", Value::Vector([0.0, 1.0, 0.0])),
    ] {
        let node = graphs.graph(graph).unwrap().state(state).unwrap();
        assert_eq!(
            evaluate(node.field(field).unwrap(), &mut context).unwrap(),
            expected,
            "{graph:04x} st {state} {field}"
        );
    }
}

/// `STU_53F4CA65`, "the target is not an enemy of the source", as the
/// client's evaluator reads it (HealthAuras.md, "Client tools pass
/// (2026-11-16)"): the same entity is an ally, each side counts as its owner,
/// teams -1 and 4 make everyone else an enemy, and `m_AFBBE9C3` asks only
/// whether the target's team is not 1.
#[test]
fn not_an_enemy_follows_owners_free_for_all_teams_and_the_target_only_flag() {
    /// Variable n holds entity n; entity 0x99 is a projectile of 0x21.
    struct Teams;
    impl Context for Teams {
        fn variable(&mut self, variable: Variable) -> Value {
            Value::Entity(variable.id)
        }

        fn entity_team(&mut self, entity: u32) -> Option<i64> {
            match entity {
                0x11 | 0x12 => Some(0),
                0x21 => Some(1),
                0x41 | 0x42 => Some(4),
                0x51 => Some(-1),
                _ => None,
            }
        }

        fn related_entity(&mut self, relation: EntityRelation, entity: u32) -> Option<u32> {
            assert_eq!(relation, EntityRelation::Owner);
            Some(if entity == 0x99 { 0x21 } else { 0 })
        }
    }
    let ally = |target: u32, source: u32, target_only: bool| {
        let config = json!({
            "$": "STU_53F4CA65",
            "m_target": variable(target, Scope::Instance),
            "m_source": variable(source, Scope::Instance),
            "m_AFBBE9C3": {"$": "STUConfigVarBool", "m_value": target_only},
        });
        evaluate(&config, &mut Teams)
    };
    for (target, source, target_only, expected) in [
        (0x11, 0x12, false, true),
        (0x11, 0x21, false, false),
        (0x11, 0x11, false, true),
        (0x41, 0x42, false, false),
        (0x41, 0x41, false, true),
        (0x51, 0x11, false, false),
        (0x99, 0x21, false, true),
        (0x99, 0x11, false, false),
        (0x00, 0x11, false, false),
        (0x21, 0x11, true, false),
        (0x11, 0x21, true, true),
    ] {
        assert_eq!(
            ally(target, source, target_only),
            Ok(Value::Bool(expected)),
            "{target:x} {source:x} {target_only}"
        );
    }
}

/// `STU_4049CF77` (the AI weapon parameter): the value in the difficulty
/// profile of the AI that possesses `m_C5D0FA56` (none: the owner), else
/// the authored fallback `m_A53100D5`, a literal or any expression; an
/// entity the world doesn't know is unsupported.
#[test]
fn an_ai_parameter_reads_the_ai_s_profile_else_its_fallback() {
    const DAMAGE: u64 = 0x0d80_0000_0000_1961;
    /// The owner 0x101's AI gives `1961` 4 and nothing else; 0x201 has no
    /// AI; other entities are unknown. Variable n holds entity n from 0x100
    /// up, else the number n.
    struct Profiles;
    impl Context for Profiles {
        fn owner(&mut self) -> Value {
            Value::Entity(0x101)
        }

        fn variable(&mut self, variable: Variable) -> Value {
            if variable.id >= 0x100 {
                Value::Entity(variable.id)
            } else {
                Value::Float(f64::from(variable.id))
            }
        }

        fn ai_parameter(&mut self, entity: u32, identifier: u64) -> Option<Option<f64>> {
            match entity {
                0x101 => Some((identifier == DAMAGE).then_some(4.0)),
                0x201 => Some(None),
                _ => None,
            }
        }
    }
    let parameter = |identifier: u64, entity: Option<u32>, fallback: Json| {
        let config = json!({
            "$": "STU_4049CF77",
            "m_F00C2F3D": {"$": "STUConfigVarIdentifier",
                "m_identifier": format!("0x{identifier:016X}"), "m_resourceKey": null},
            "m_A53100D5": fallback,
            "m_C5D0FA56": entity.map_or(Json::Null, |entity| variable(entity, Scope::Instance)),
        });
        evaluate(&config, &mut Profiles)
    };
    let ten = json!({"$": "STUConfigVarInt", "m_value": 10});
    assert_eq!(parameter(DAMAGE, None, ten.clone()), Ok(Value::Float(4.0)));
    assert_eq!(
        parameter(DAMAGE, Some(0x101), ten.clone()),
        Ok(Value::Float(4.0))
    );
    assert_eq!(
        parameter(DAMAGE + 1, None, ten.clone()),
        Ok(Value::Integer(10))
    );
    assert_eq!(
        parameter(DAMAGE, Some(0x201), variable(7, Scope::Instance)),
        Ok(Value::Float(7.0))
    );
    assert_eq!(
        parameter(DAMAGE, Some(0x301), ten),
        Err(EvalError::UnsupportedConfig("STU_4049CF77".into()))
    );
}

#[test]
fn compiled_configs_evaluate_as_their_json_does() {
    let variables = [variable(1, Scope::Instance), variable(2, Scope::Entity)];
    let native = json!({"$": "STU_37F20D24"});
    let literal = json!({"$": "STUConfigVarInt", "m_value": 5});
    // Config pushes of a literal, a variable, a nested expression and a
    // native, a variable read and a branch.
    let inner = expression(json!([8, 0, 6, 0, 23, 0]), &variables, &[0.5], &[]);
    let outer = expression(
        json!([14, 0, 14, 1, 23, 14, 3, 23, 9, 1, 23, 4, 2, 14, 2, 0]),
        &variables,
        &[],
        &[literal.clone(), variables[0].clone(), native.clone(), inner],
    );
    let fields = json!({
        "outer": outer,
        "list": [literal, variables[1].clone(), native],
        "vector": {"$": "STUConfigVarVec3", "m_value": {"X": 1.0, "Y": 2.0, "Z": 0.1}},
        "unknown_opcode": expression(json!([59]), &[], &[], &[]),
        "bad_jump": expression(json!([8, 0, 5, 9, 0]), &variables, &[], &[]),
        "bad_table": expression(json!([6, 3, 0]), &[], &[], &[]),
        "bad_tables": {"$": "STU_919FD47C", "m_configVars": 3},
    });
    let table = ConfigTable::of(&fields);
    let mut configs = Vec::new();
    for value in fields.as_object().unwrap().values() {
        match value {
            Json::Array(items) => configs.extend(items),
            config => configs.push(config),
        }
    }
    for config in configs {
        let context = || Vars {
            instance: BTreeMap::from([(1, Value::Float(2.0))]),
            entity: BTreeMap::from([(2, Value::Integer(3))]),
            ..Vars::default()
        };
        let (mut json, mut compiled) = (context(), context());
        let expected = evaluate(config, &mut json);
        assert_eq!(
            evaluate_in(config, &table, &mut compiled),
            expected,
            "{config}"
        );
        assert_eq!(compiled.reads, json.reads, "{config}");
    }
    let outer = &fields["outer"];
    assert!(matches!(table.get(outer), Some(Config::Expression(_))));
    assert!(matches!(
        table.get(&outer["m_configVars"][0]),
        Some(Config::Value(Value::Integer(5)))
    ));
    assert!(matches!(
        table.get(&fields["list"][1]),
        Some(Config::Dynamic(_))
    ));
    assert!(table.get(&fields["list"][2]).is_none());
    assert!(table.get(&fields["bad_tables"]).is_none());
}

/// `STU_A6B80C63` folds its items (0x7FF78AA87D80): the first accumulator
/// is `m_418D9D9D` with item 0 bound, each item's `m_C239F989` the next,
/// and `m_8054375D` reads the frame with the index at the count. As
/// `0B8B` rid72 sums its rows' `#499`; no items: null.
#[test]
fn a_fold_accumulates_its_items_in_its_frame() {
    let param = |id: u32| json!({"m_identifier": id});
    let item = expression(json!([13, 0]), &[param(1294)], &[], &[]);
    let add =
        |a: u32, b: u32| expression(json!([13, 0, 13, 1, 23]), &[param(a), param(b)], &[], &[]);
    let fold = |result: Option<Json>| {
        let mut config = json!({
            "$": "STU_A6B80C63",
            "m_814F8EC3": variable(16100, Scope::Instance),
            "m_418D9D9D": item,
            "m_C239F989": add(1293, 1294),
        });
        if let Some(result) = result {
            config["m_8054375D"] = result;
        }
        config
    };
    let mut vars = Vars::default();
    vars.instance.insert(
        16100,
        Value::Array(vec![
            Value::Float(2.0),
            Value::Float(3.0),
            Value::Float(5.0),
        ]),
    );
    // 2 (item 0) + 2 + 3 + 5.
    let sum = evaluate(&fold(None), &mut vars).unwrap();
    assert_eq!(to_float(&sum), 12.0);
    // The index is the count (3) once the items are done.
    let with_index = evaluate(&fold(Some(add(1293, 12))), &mut vars).unwrap();
    assert_eq!(to_float(&with_index), 15.0);
    let count = evaluate(&fold(Some(add(1050, 1050))), &mut vars).unwrap();
    assert_eq!(to_float(&count), 6.0);
    vars.instance.insert(16100, Value::Array(Vec::new()));
    assert_eq!(evaluate(&fold(None), &mut vars), Ok(Value::Null));
}

/// Component 44's rule: a controller with and without a body, a body
/// possessed and not, and D.Va, whose pilot stays the primary body while
/// she drives the mech.
#[test]
fn possession_answers_for_controllers_and_bodies() {
    use EntityRelation::{Controller, CurrentBody, CurrentPossessor, PossessedBody};
    const CONTROLLER: u32 = 0xa000_0100;
    const BODY: u32 = 0xa000_0101;
    const MECH: u32 = 0x9000_0001;
    let own = Some(CONTROLLER);
    let one = BodyPossession::same(Some(BODY));
    let none = BodyPossession::default();
    let mech = BodyPossession::new(Some(MECH), Some(BODY));
    for (entity, controller, bodies, primary, current, its_controller, possessor) in [
        (CONTROLLER, own, one, Some(BODY), Some(BODY), own, None),
        (CONTROLLER, own, none, Some(0), Some(0), own, None),
        (BODY, own, one, Some(0), Some(0), own, own),
        (BODY, own, none, Some(0), Some(0), Some(0), Some(0)),
        // A possessed body whose possessor isn't known.
        (BODY, None, one, Some(0), Some(0), None, None),
        (CONTROLLER, own, mech, Some(BODY), Some(MECH), own, None),
        (BODY, own, mech, Some(0), Some(0), own, Some(0)),
        (MECH, own, mech, Some(0), Some(0), Some(0), own),
    ] {
        let answers = [PossessedBody, CurrentBody, Controller, CurrentPossessor]
            .map(|relation| relation.possession(entity, controller, bodies));
        assert_eq!(
            answers,
            [primary, current, its_controller, possessor],
            "{entity:08X} of {controller:X?} with {bodies:X?}"
        );
    }
    assert_eq!(EntityRelation::Owner.possession(BODY, own, one), None);
}
