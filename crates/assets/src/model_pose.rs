//! Source-faithful compiled gameplay-pose assets for the load-time compiler.
//!
//! `data/game_model_pose_174.json.gz` contains version 1, body -> model/set
//! bindings, complete decoded sets, and typed category/priority resources.
//! The raw asset encoding is the temporary native-source corpus encoding:
//! an instance array (including unknown/null slots), class/stored/fields
//! objects and the original Value wrappers. No program is synthesized or
//! inherited from an item's source-set provenance. In particular, absent
//! compiled roots and null local programs remain absent/null.
//!
//! See `refs/reports/LiveHeroPoseAssets.md` for source boundaries: compiled
//! query skeletons are not full model rigs, aliases are embedded identifiers,
//! and decoder-supplied defaults are not independently measured native values.
//! Geometry, model rest frames and collision data stay in the hitbox pack.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

use flate2::{Compression, write::GzEncoder};
use lucy_stu::{Asset, Object, Value};
use serde_json::{Value as Json, json};

use crate::{
    Install, Output, Result, asset_error, guid_hex, guid_type,
    heroes::{bodies, parse_guid, read_json, referenced_bodies},
    props::model_components,
};

const PATH: &str = "data/game_model_pose_174.json.gz";
const HITBOXES: &str = "data/game_hitboxes_174.json";
// These are logical Install types, not the raw GUID upper prefixes.
const SET: u16 = 0x021;
const CATEGORY: u16 = 0x015;
const PRIORITY: u16 = 0x024;

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    let hitboxes = read_json(out, HITBOXES)?;
    let hitboxes = hitboxes
        .as_object()
        .ok_or_else(|| asset_error(format!("{HITBOXES}: expected a body table")))?;
    let mut definitions = BTreeSet::new();
    for record in bodies(out)? {
        let body = record
            .get("body")
            .and_then(Json::as_str)
            .ok_or_else(|| asset_error("model pose: a hero/bot record has no body"))?;
        definitions.insert(parse_guid(body)?);
    }
    for body in referenced_bodies(out)?.keys().chain(hitboxes.keys()) {
        definitions.insert(parse_guid(body)?);
    }

    let mut body_table = BTreeMap::new();
    let mut pending = BTreeSet::new();
    let definitions: Vec<_> = definitions.into_iter().collect();
    for (definition, asset) in install.stu_all(&definitions) {
        let asset = asset?;
        let key = guid_hex(definition);
        if let Some((model, set)) = body_source(&asset, hitboxes.get(&key))
            .map_err(|error| asset_error(format!("model pose {key}: {error}")))?
        {
            body_table.insert(key, json!({"model": guid_hex(model), "set": guid_hex(set)}));
            if set != 0 {
                if guid_type(set) != SET {
                    return Err(asset_error(format!(
                        "model pose {}: {} is not a logical021 set",
                        guid_hex(definition),
                        guid_hex(set)
                    )));
                }
                pending.insert(set);
            }
        }
    }
    // Dynamic requests supply category/priority IDs. Both small tables are
    // loaded once rather than trying to infer every ID a graph can produce.
    // Logical014 aliases are NOT mandatory standalone assets: A699A40/B80
    // resolve their ordered item/program/metadata rows inside the sets.
    pending.extend(install.guids(CATEGORY));
    pending.extend(install.guids(PRIORITY));
    let closure = close_assets(pending, |batch| install.stu_all(batch))?;
    let value = json!({
        "version": 1,
        "bodies": body_table,
        "sets": closure.sets,
        "resources": closure.resources,
    });
    let text = serde_json::to_vec(&value).expect("JSON values serialize");
    // Same compact JSON, level 9 and timestamp-free gzip as graph outputs.
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(9));
    encoder.write_all(&text)?;
    Ok(vec![Output {
        path: PATH.into(),
        bytes: encoder.finish()?,
    }])
}

/// Prefer the authoritative hitbox model/set fields when supplied. Its
/// model may be the linked model whose full skeleton the shared store uses.
/// Otherwise use the same first non-client-only authored component as the
/// hitbox derivation, even when that model has no collision-positive parts.
fn body_source(asset: &Asset, hitbox: Option<&Json>) -> Result<Option<(u64, u64)>> {
    let selected = model_components(asset)
        .into_iter()
        .find(|(_, client_only)| !client_only);
    let Some((component_model, _)) = selected else {
        return Ok(None);
    };
    let Some(Value::Map(entries)) = asset.root().and_then(|root| root.get("m_componentMap")) else {
        return Err(asset_error("selected model component map is missing"));
    };
    let component = entries
        .iter()
        .filter_map(|(_, index)| asset.instances.get((*index)?)?.as_ref())
        .find(|object| {
            object.get("m_model") == Some(&Value::Guid(component_model))
                && !object
                    .get("m_breakableConfig")
                    .and_then(|config| asset.resolve(config))
                    .and_then(|config| config.get("m_clientOnly"))
                    .is_some_and(|value| matches!(value, Value::Int(1) | Value::UInt(1)))
        })
        .ok_or_else(|| asset_error("selected model component is missing"))?;
    let model = match hitbox.and_then(|record| record.get("model")) {
        Some(Json::String(guid)) => parse_guid(guid)?,
        Some(_) => return Err(asset_error("hitbox model is not a GUID string")),
        None => component_model,
    };
    let set = match hitbox.and_then(|record| record.get("set")) {
        Some(Json::String(guid)) => parse_guid(guid)?,
        Some(_) => return Err(asset_error("hitbox set is not a GUID string")),
        // A model component that names no set is a model-rest candidate
        // (LiveHeroPoseAssets.md §8), recorded with set 0, not an error.
        None => match component.get("m_animBlendTreeSet") {
            Some(Value::Guid(guid)) => *guid,
            None | Some(Value::Null) => 0,
            Some(_) => {
                return Err(asset_error(
                    "model component's blend-tree set is not a GUID",
                ));
            }
        },
    };
    Ok(Some((model, set)))
}

#[derive(Default)]
struct Closure {
    sets: BTreeMap<String, Json>,
    resources: BTreeMap<String, Json>,
}

/// Read each full GUID exactly once, in sorted batches. Inspect all decoded
/// instances and inline objects, not only the root's external-resource list.
/// This includes plain-u64 item CCB4CD4A provenance, embedded programs and
/// reference/metadata dependencies without changing their owning asset.
fn close_assets(
    mut pending: BTreeSet<u64>,
    mut read: impl FnMut(&[u64]) -> Vec<(u64, Result<Asset>)>,
) -> Result<Closure> {
    let mut done = BTreeSet::new();
    let mut output = Closure::default();
    while !pending.is_empty() {
        let batch: Vec<_> = std::mem::take(&mut pending).into_iter().collect();
        for (guid, asset) in read(&batch) {
            done.insert(guid);
            let asset = asset?;
            collect_dependencies(&asset, &mut pending);
            let raw = encode_asset(&asset)
                .map_err(|error| asset_error(format!("model pose {}: {error}", guid_hex(guid))))?;
            match guid_type(guid) {
                SET => {
                    output.sets.insert(guid_hex(guid), raw);
                }
                kind @ (CATEGORY | PRIORITY) => {
                    output
                        .resources
                        .insert(guid_hex(guid), json!({"logical_type": kind, "asset": raw}));
                }
                _ => {
                    return Err(asset_error(format!(
                        "model pose: unsupported dependency {}",
                        guid_hex(guid)
                    )));
                }
            }
        }
        pending.retain(|guid| !done.contains(guid));
    }
    Ok(output)
}

fn collect_dependencies(asset: &Asset, output: &mut BTreeSet<u64>) {
    for object in asset.instances.iter().flatten() {
        for (_, value) in &object.fields {
            collect_value_dependencies(value, output);
        }
    }
}

fn collect_value_dependencies(value: &Value, output: &mut BTreeSet<u64>) {
    match value {
        Value::Guid(guid) | Value::UInt(guid)
            if *guid != 0 && matches!(guid_type(*guid), SET | CATEGORY | PRIORITY) =>
        {
            output.insert(*guid);
        }
        Value::Object(object) => {
            for (_, value) in &object.fields {
                collect_value_dependencies(value, output);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_value_dependencies(item, output);
            }
        }
        // Map keys identify local entries, and its optional values are local
        // instance indices. They are not external resource GUID references.
        Value::Null
        | Value::Int(_)
        | Value::UInt(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Guid(_)
        | Value::Floats(_)
        | Value::Bytes(_)
        | Value::Instance(_)
        | Value::Map(_) => {}
    }
}

fn encode_asset(asset: &Asset) -> Result<Json> {
    let instances = asset
        .instances
        .iter()
        .map(|item| item.as_ref().map(encode_object).transpose())
        .collect::<Result<Vec<_>>>()?;
    Ok(json!(instances))
}

fn encode_object(object: &Object) -> Result<Json> {
    let fields = object
        .fields
        .iter()
        .map(|(key, value)| Ok((format!("m_{key:08X}"), encode_value(value)?)))
        .collect::<Result<serde_json::Map<_, _>>>()?;
    Ok(json!({
        "$": object.class_name(),
        "class": format!("{:08X}", object.class),
        "stored": object.stored,
        "fields": fields,
    }))
}

/// Exact temporary-corpus wrappers. This exhaustive match deliberately
/// makes a new Value variant a compile error instead of silently losing it
/// or serializing a Debug string. Nonfinite numbers also fail explicitly;
/// JSON cannot retain them, and silently writing null would lose source data.
fn encode_value(value: &Value) -> Result<Json> {
    Ok(match value {
        Value::Null => Json::Null,
        Value::Int(value) => json!(value),
        Value::UInt(value) => json!({"uint": value}),
        Value::Float(value) => serde_json::Number::from_f64(*value)
            .map(Json::Number)
            .ok_or_else(|| asset_error("nonfinite decoded Float"))?,
        Value::String(value) => json!(value),
        Value::Guid(value) => json!(format!("0x{value:016X}")),
        Value::Floats(value) => {
            if !value.iter().all(|value| value.is_finite()) {
                return Err(asset_error("nonfinite decoded Floats element"));
            }
            json!(value)
        }
        Value::Bytes(value) => json!({"bytes": value}),
        Value::Instance(value) => json!({"instance": value}),
        Value::Object(value) => encode_object(value)?,
        Value::Array(value) => Json::Array(value.iter().map(encode_value).collect::<Result<_>>()?),
        Value::Map(value) => json!(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_value_encoding_preserves_every_variant_and_instance_hole() {
        let inline = Object::new(0xFFFF_FFFE, vec![(0xAABB_CCDD, Value::Int(-7))]);
        let values = vec![
            Value::Null,
            Value::Int(i64::MIN),
            Value::UInt(u64::MAX),
            Value::Float(-0.0),
            Value::String("source".into()),
            Value::Guid(0x0C80_0000_8004_4099),
            Value::Floats(vec![1.0, -2.5]),
            Value::Bytes(vec![0, 255]),
            Value::Instance(9),
            Value::Object(inline),
            Value::Array(vec![Value::UInt(42)]),
            Value::Map(vec![(u64::MAX, Some(3)), (0, None)]),
        ];
        let mut object = Object::new(0xFFFF_FFFF, vec![(1, Value::Array(values))]);
        object.stored = 0;
        let asset = Asset {
            instances: vec![Some(object), None],
        };
        assert_eq!(
            encode_asset(&asset).unwrap(),
            json!([
                {"$": null, "class": "FFFFFFFF", "stored": 0, "fields": {
                    "m_00000001": [
                        null, i64::MIN, {"uint": u64::MAX}, -0.0, "source",
                        "0x0C80000080044099", [1.0, -2.5], {"bytes": [0, 255]},
                        {"instance": 9},
                        {"$": null, "class": "FFFFFFFE", "stored": 1,
                            "fields": {"m_AABBCCDD": -7}},
                        [{"uint": 42}], [[u64::MAX, 3], [0, null]]
                    ]
                }}, null
            ])
        );
        assert!(encode_value(&Value::Float(f64::NAN)).is_err());
        assert!(encode_value(&Value::Floats(vec![f32::INFINITY])).is_err());
    }

    #[test]
    fn closure_keeps_local_programs_and_uncompiled_sets_without_source_merges() {
        const ROOT: u64 = 0x0040_0000_0000_0044;
        const SOURCE: u64 = 0x0040_0000_0000_0055;
        const INDIRECT: u64 = 0x0040_0000_0000_0426;
        const CAT: u64 = 0x0280_0000_0000_0003;
        const PRI: u64 = 0x0C40_0000_0000_008F;
        let item = |source, program| {
            Value::Object(Object::new(
                0xDDD1_8945,
                vec![(0xCCB4_CD4A, Value::UInt(source)), (0x9AD6_CC25, program)],
            ))
        };
        let mut assets = BTreeMap::from([
            (
                ROOT,
                Asset {
                    instances: vec![
                        Some(Object::new(
                            0xFC47_A2ED,
                            vec![
                                (
                                    0x6AFC_D1A5,
                                    Value::Array(vec![item(SOURCE, Value::Instance(1))]),
                                ),
                                (0x8493_5843, Value::UInt(0x0C80_0000_0000_0002)),
                            ],
                        )),
                        Some(Object::new(
                            0x7D00_A73D,
                            vec![(1, Value::Guid(CAT)), (2, Value::Guid(PRI))],
                        )),
                    ],
                },
            ),
            (
                SOURCE,
                Asset {
                    instances: vec![Some(Object::new(
                        0xFC47_A2ED,
                        vec![
                            (0x6AFC_D1A5, Value::Array(vec![item(INDIRECT, Value::Null)])),
                            (0xD146_7FCA, Value::Null),
                        ],
                    ))],
                },
            ),
            (
                INDIRECT,
                Asset {
                    instances: vec![Some(Object::new(
                        0xFC47_A2ED,
                        vec![(0x6AFC_D1A5, Value::Array(vec![item(ROOT, Value::Null)]))],
                    ))],
                },
            ),
            (
                CAT,
                Asset {
                    instances: vec![Some(Object::new(
                        0xCB5A_89D2,
                        vec![(
                            0x0E5A_577A,
                            Value::Array(vec![Value::UInt(2), Value::UInt(1)]),
                        )],
                    ))],
                },
            ),
            (
                PRI,
                Asset {
                    instances: vec![Some(Object::new(
                        0x1806_40A0,
                        vec![(0xBB16_810A, Value::Float(1.0))],
                    ))],
                },
            ),
        ]);
        let expected: BTreeMap<_, _> = assets
            .iter()
            .map(|(guid, asset)| (*guid, encode_asset(asset).unwrap()))
            .collect();
        let mut batches = Vec::new();
        let output = close_assets(BTreeSet::from([ROOT]), |batch| {
            batches.push(batch.to_vec());
            batch
                .iter()
                .map(|guid| (*guid, Ok(assets.remove(guid).unwrap())))
                .collect()
        })
        .unwrap();
        assert_eq!(
            batches,
            vec![vec![ROOT], vec![SOURCE, CAT, PRI], vec![INDIRECT]]
        );
        assert!(assets.is_empty());
        for guid in [ROOT, SOURCE, INDIRECT] {
            assert_eq!(output.sets[&guid_hex(guid)], expected[&guid]);
        }
        assert_eq!(output.sets.len(), 3);
        for (guid, kind) in [(CAT, CATEGORY), (PRI, PRIORITY)] {
            assert_eq!(
                output.resources[&guid_hex(guid)],
                json!({"logical_type": kind, "asset": expected[&guid]})
            );
        }
    }

    #[test]
    fn dependency_read_errors_are_not_missing_program_fallbacks() {
        let result = close_assets(BTreeSet::from([0x0040_0000_0000_0044]), |batch| {
            batch
                .iter()
                .map(|guid| (*guid, Err(asset_error("unavailable source"))))
                .collect()
        });
        assert!(
            matches!(result, Err(crate::Error::Asset(reason)) if reason == "unavailable source")
        );
    }
}
