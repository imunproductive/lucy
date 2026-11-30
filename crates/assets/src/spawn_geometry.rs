//! Native model shapes and ray receivers of graph-created entities.
//!
//! Uses the same model parser as map placeables; geometry is never replaced
//! with a hero-specific approximation. `Barriers.md` records the consumers.

use std::{collections::BTreeSet, fs::File, path::Path};

use flate2::read::GzDecoder;
use lucy_stu::{Asset, Object, Value};
use serde_json::{Value as Json, json};

use crate::{Install, Output, Result, asset_error, guid_hex, props};

pub(crate) fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    let bundle: Json = serde_json::from_reader(GzDecoder::new(File::open(
        out.join("data/game_graphs_174.json.gz"),
    )?))
    .map_err(|error| asset_error(error.to_string()))?;
    let mut definitions = BTreeSet::new();
    collect_definitions(&bundle, &mut definitions);
    let mut models = serde_json::Map::new();
    for definition in definitions {
        let Some((model, parts)) =
            props::definition_query_shapes(install, definition, u16::MAX, None)?
        else {
            continue;
        };
        if parts.is_empty() {
            continue;
        }
        let asset = install.stu(definition)?;
        let receiver = receiver(install, &asset)?;
        let parts: Vec<_> = parts
            .iter()
            .map(|part| {
                let mut shape = crate::map_areas::shape_json(&part.shape);
                shape["category"] = json!(part.category);
                shape
            })
            .collect();
        models.insert(
            guid_hex(definition),
            json!({
                "model": guid_hex(model),
                "parts": parts,
                "receiver": receiver,
            }),
        );
    }
    Ok(vec![Output::json(
        "data/game_spawn_geometry_174.json",
        &Json::Object(models),
    )])
}

fn collect_definitions(value: &Json, definitions: &mut BTreeSet<u64>) {
    match value {
        Json::Array(items) => {
            for item in items {
                collect_definitions(item, definitions);
            }
        }
        Json::Object(fields) => {
            if fields.get("$").and_then(Json::as_str) == Some("STU_8556841E")
                && let Some(guid) = fields.get("m_entityDef").and_then(Json::as_str)
                && let Ok(guid) = u64::from_str_radix(guid.trim_start_matches("0x"), 16)
                && guid != 0
            {
                definitions.insert(guid);
            }
            for value in fields.values() {
                collect_definitions(value, definitions);
            }
        }
        _ => {}
    }
}

fn receiver(install: &Install, definition: &Asset) -> Result<Json> {
    let Some(component) = definition
        .instances
        .iter()
        .flatten()
        .find(|object| object.class == 0x5ECE_FF67)
    else {
        return Ok(Json::Null);
    };
    let Some(Value::Guid(guid)) = component.get("m_raycastReceiver") else {
        return Ok(Json::Null);
    };
    if *guid == 0 {
        return Ok(Json::Null);
    }
    let asset = install.stu(*guid)?;
    let root = asset
        .root()
        .ok_or_else(|| asset_error(format!("{}: missing ray receiver root", guid_hex(*guid))))?;
    let overrides: Vec<_> = match root.get("m_6228373E") {
        Some(Value::Array(rows)) => rows
            .iter()
            .filter_map(|row| asset.resolve(row))
            .map(|row| {
                let profiles: Vec<_> = match row.get("m_354CDA7A") {
                    Some(Value::Array(profiles)) => profiles
                        .iter()
                        .filter_map(|profile| match profile {
                            Value::Guid(guid) if *guid != 0 => Some(guid_hex(*guid)),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                json!({
                    "profiles": profiles,
                    "result_a": flags(&asset, row, "m_8EB25F67"),
                    "result_b": flags(&asset, row, "m_C258455A"),
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(json!({
        "asset": guid_hex(*guid),
        "result_a": flags(&asset, root, "m_DC35ABD3"),
        "result_b": flags(&asset, root, "m_DE3392C3"),
        "overrides": overrides,
    }))
}

fn flags(asset: &Asset, object: &Object, field: &str) -> u32 {
    match object
        .get(field)
        .and_then(|value| asset.resolve(value))
        .and_then(|result| result.get("m_flags"))
    {
        Some(Value::UInt(value)) => *value as u32,
        Some(Value::Int(value)) => *value as u32,
        _ => 0,
    }
}
