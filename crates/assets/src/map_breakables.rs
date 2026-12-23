//! `data/game_map_breakables_174.json`: each map's breakable props, their
//! map-global alive bits, damage zones and, for the props only the clients
//! make, their models' physics shapes.
//!
//! What the client does (build 104319, refs report
//! `MapShots-BreakableNative.md`):
//! - an entity placeable with zones owns the map bits `bit_base ..
//!   bit_base + zone_count` (body +106/+108, `0x7FF78AA58140`), whoever makes
//!   it; `flags2 & 2` starts them broken;
//! - zone `z` is the model's authored zone `z` (`STUBreakable` `m_A4E3DBA5`):
//!   signed 16-bit durability (default 100), least impact severity (default
//!   0), invulnerable (default false) and whether a broken parent breaks it
//!   (default true) (`0x7FF78A9CC460`, `0x7FF78A9CBF70`);
//! - a zone names a model node; a node without its own zone has its nearest
//!   zoned ancestor's, and a shape the zone of the node it hangs on;
//! - the model component's inline `STUBreakableConfig` belongs to the
//!   definition: `clientOnly` (default false) props break on each client by
//!   itself, `06CC8602` (default false) makes every zone invulnerable.
//!
//! A placeable without a client id is a server placeable, whose shapes
//! `game_map_areas_174.json` has. A `clientOnly` prop has no static shape
//! (its parts are category 0x100, `0x7FF78A9CC460`). So only the other props'
//! models carry their shapes here ([`props::map_shapes`] leaves them out of
//! the collision caches).

use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::Path,
};

use lucy_stu::{Asset, Object, Value as Stu};
use serde_json::{Map, Value as Json, json};

use crate::{
    Install, Output, Result, asset_error,
    game_maps::{chunk_index, map_chunks, read_map},
    guid_hex, guid_name,
    hitboxes::Skeleton,
    map_areas::{part_json, raycast_receiver},
    map_chunk::guid_of,
    props,
};

pub(crate) const PATH: &str = "data/game_map_breakables_174.json";
const MAP: u16 = 0x002;
const MODEL: u32 = 0x871B_D3D0;
const BREAKABLE: u32 = 0x7E48_C526;
const BREAKABLE_CLASS: u32 = 0x22BD_6AAD;
const ZONES: u32 = 0xA4E3_DBA5;
const ZONE_CLASS: u32 = 0x1C49_22D4;
const ZONE_NODE: u32 = 0x31C5_E7E4;
const HEALTH: u32 = 0x40FA_35C6;
const THRESHOLD: u32 = 0x66D2_9548;
const INVULNERABLE: u32 = 0x06CC_8602;
const PROPAGATE: u32 = 0xB6F0_E651;
const BONE: u32 = 0xCB79_EE74;
const HARDPOINT: u32 = 0xBE9D_DFDF;
const NODE_ID: u32 = 0xEDF0_511C;
const NODE_PARENT: u32 = 0xFF59_2924;

/// A model's nodes: label to its parent's.
type Nodes = BTreeMap<u32, Option<u32>>;

struct Zone {
    node: u32,
    health: i16,
    threshold: i16,
    invulnerable: bool,
    propagate: bool,
}

pub(crate) fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let chunks = chunk_index(install);
    let mut ids: Vec<_> = chunks.keys().copied().collect();
    ids.sort_unstable();
    let mut catalog = Catalog::default();
    let mut maps = Map::new();
    for id in ids {
        let map = guid_of(id, MAP);
        let placed = catalog
            .map(install, &map_chunks(install, &chunks, id))
            .map_err(|error| asset_error(format!("map {}: {error}", guid_name(map))))?;
        if !placed.is_empty() {
            maps.insert(guid_hex(map), placed.into());
        }
    }
    Ok(vec![Output::json(
        PATH,
        &json!({"maps": maps, "models": catalog.models}),
    )])
}

#[derive(Default)]
struct Catalog {
    definitions: BTreeMap<u64, (props::BreakableModel, u64)>,
    /// By model and effective look (the look picks the shapes' materials).
    models: Map<String, Json>,
}

impl Catalog {
    fn map(&mut self, install: &Install, chunks: &[(u64, Vec<u8>)]) -> Result<Vec<Json>> {
        let (base, entities) = read_map(chunks)?;
        let mut placed = Vec::new();
        for entity in entities.iter().map(|placed| &placed.entity) {
            if entity.zone_count == 0 {
                continue;
            }
            let at = |error| {
                asset_error(format!(
                    "placeable {} {}: {error}",
                    base + entity.index,
                    guid_name(entity.definition)
                ))
            };
            let (model, receiver) = match self.definitions.entry(entity.definition) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => *entry.insert((
                    props::breakable_model(install, entity.definition)?
                        .ok_or_else(|| at("zones without a model".into()))?,
                    raycast_receiver(install, entity.definition)?,
                )),
            };
            let look = props::model_look_override(entity).unwrap_or(model.look);
            let key = format!("{}/{}", guid_hex(model.model), guid_hex(look));
            if !self.models.contains_key(&key) {
                let zones = zones(&install.raw(model.model)?).map_err(at)?;
                self.models.insert(key.clone(), zones);
            }
            let entry = &mut self.models[&key];
            let zones = entry["zones"].as_array().map_or(0, Vec::len);
            if zones != usize::from(entity.zone_count) {
                return Err(at(format!(
                    "{} zones placed, {zones} in the model",
                    entity.zone_count
                )));
            }
            if entity.client_id != 0 && !model.client_only && entry.get("parts").is_none() {
                let (_, parts) = props::definition_query_shapes(
                    install,
                    entity.definition,
                    u16::MAX,
                    Some(look),
                )?
                .ok_or_else(|| at("zones without a model".into()))?;
                entry["parts"] = parts.iter().map(part_json).collect();
            }
            placed.push(json!({
                "placeable": base + entity.index,
                "definition": guid_hex(entity.definition),
                "model": key,
                "client_id": entity.client_id,
                "identifier": guid_hex(entity.identifier),
                "bit_base": entity.bit_base,
                "position": entity.translation,
                "rotation": entity.rotation,
                "scale": entity.scale,
                "broken": entity.flags2 & 2 != 0,
                "client_only": model.client_only,
                "invulnerable": model.invulnerable,
                "raycast_receiver": guid_hex(receiver),
            }));
        }
        Ok(placed)
    }
}

/// A model's zones in their authored order, each with its parent zone, and
/// the zone of each node that has one.
fn zones(data: &[u8]) -> Result<Json, String> {
    let (zones, nodes) = model_zones(data)?;
    let tagged: BTreeMap<u32, usize> = zones
        .iter()
        .enumerate()
        .map(|(index, zone)| (zone.node, index))
        .collect();
    if tagged.len() != zones.len() {
        return Err("two zones on one node".into());
    }
    let node_zones = node_zones(&tagged, &nodes)?;
    // A shape on no node reads as one on node 0, the model's root.
    if node_zones.contains_key(&0) {
        return Err("a zone on the model's root".into());
    }
    let zones: Vec<_> = zones
        .iter()
        .map(|zone| {
            let parent = nodes[&zone.node].and_then(|parent| node_zones.get(&parent));
            json!({
                "health": zone.health,
                "threshold": zone.threshold,
                "invulnerable": zone.invulnerable,
                "propagate": zone.propagate,
                "parent": parent,
            })
        })
        .collect();
    Ok(json!({"zones": zones, "node_zones": node_zones}))
}

/// Each node's zone: its own, else its nearest zoned ancestor's
/// (`0x7FF78A9CC460`). `tagged`: the nodes that name a zone.
fn node_zones(
    tagged: &BTreeMap<u32, usize>,
    nodes: &Nodes,
) -> Result<BTreeMap<u32, usize>, String> {
    if let Some(node) = tagged.keys().find(|node| !nodes.contains_key(node)) {
        return Err(format!("a zone on node {node}, which the model lacks"));
    }
    let mut out = BTreeMap::new();
    for &node in nodes.keys() {
        let mut at = Some(node);
        for _ in 0..=nodes.len() {
            let Some(label) = at else { break };
            if let Some(&zone) = tagged.get(&label) {
                out.insert(node, zone);
                at = None;
                break;
            }
            at = *nodes
                .get(&label)
                .ok_or_else(|| format!("the model lacks node {label}, a parent"))?;
        }
        if at.is_some() {
            return Err(format!("a cycle of nodes above node {node}"));
        }
    }
    Ok(out)
}

fn unsigned(value: &Stu) -> Result<u64, String> {
    match value {
        Stu::UInt(value) | Stu::Guid(value) => Ok(*value),
        Stu::Int(value) => u64::try_from(*value).map_err(|_| "a negative integer".to_owned()),
        _ => Err("not an integer".to_owned()),
    }
}

fn short(zone: &Object, field: u32, default: i16) -> Result<i16, String> {
    let value = match zone.stored(field) {
        None => return Ok(default),
        Some(Stu::Int(value)) => i16::try_from(*value).ok(),
        Some(Stu::UInt(value)) => i16::try_from(*value).ok(),
        Some(_) => None,
    };
    value.ok_or_else(|| format!("field {field:08X} is no i16"))
}

fn flag(zone: &Object, field: u32, default: bool) -> Result<bool, String> {
    zone.stored(field)
        .map_or(Ok(default), |value| unsigned(value).map(|value| value != 0))
}

/// A node's label: the low 32 bits of its 64-bit identifier, as
/// `props`' nodes and shapes have it.
fn node_label(node: &Object) -> Result<u32, String> {
    unsigned(node.stored(NODE_ID).ok_or("a node without a label")?).map(|label| label as u32)
}

fn model_zones(data: &[u8]) -> Result<(Vec<Zone>, Nodes), String> {
    let payload = props::chunk(data, b"MSTU")?.ok_or("a model without MSTU")?;
    let at = |offset| {
        props::i64_at(payload, offset)
            .and_then(|value| usize::try_from(value).map_err(|_| "a bad MSTU range".to_owned()))
    };
    let (start, size) = (at(0)?, at(8)?);
    let bytes = start
        .checked_add(size)
        .and_then(|end| payload.get(start..end))
        .ok_or("a truncated MSTU")?;
    let asset = lucy_stu::read(bytes).map_err(|error| error.to_string())?;
    let root = asset
        .root()
        .filter(|root| root.class == MODEL)
        .ok_or("no model in MSTU")?;
    let listed = root
        .stored(BREAKABLE)
        .and_then(|value| asset.resolve(value))
        .filter(|breakable| breakable.class == BREAKABLE_CLASS)
        .and_then(|breakable| breakable.stored(ZONES));
    let Some(Stu::Array(listed)) = listed else {
        return Err("a model without zones".into());
    };
    let zones = listed
        .iter()
        .map(|value| read_zone(&asset, value))
        .collect::<Result<_, _>>()?;
    let mut nodes = Nodes::new();
    for node in asset.instances.iter().flatten() {
        if matches!(node.class, BONE | HARDPOINT) {
            let parent = node.stored(NODE_PARENT).map_or(Ok(0), unsigned)? as u32;
            nodes.insert(node_label(node)?, (parent != 0).then_some(parent));
        }
    }
    // The skeleton has the bones' actual parents.
    if let Some(skeleton) = Skeleton::read(data)? {
        for (&node, parent) in skeleton.ids.iter().zip(&skeleton.parents) {
            let parent = parent
                .map(|parent| skeleton.ids.get(parent).copied())
                .map(|parent| parent.ok_or("a bone's parent is out of range"))
                .transpose()?;
            nodes.insert(node, parent);
        }
    }
    Ok((zones, nodes))
}

fn read_zone(asset: &Asset, value: &Stu) -> Result<Zone, String> {
    let zone = asset
        .resolve(value)
        .filter(|zone| zone.class == ZONE_CLASS)
        .ok_or("a zone of another class")?;
    let node = zone
        .stored(ZONE_NODE)
        .and_then(|value| asset.resolve(value))
        .filter(|node| node.class == BONE)
        .ok_or("a zone without its node")?;
    Ok(Zone {
        node: node_label(node)?,
        health: short(zone, HEALTH, 100)?,
        threshold: short(zone, THRESHOLD, 0)?,
        invulnerable: flag(zone, INVULNERABLE, false)?,
        propagate: flag(zone, PROPAGATE, true)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_has_its_nearest_zoned_ancestors_zone() {
        // 21 lists before its parent; 1 and the root have no zone.
        let nodes = Nodes::from([
            (0, None),
            (1, Some(0)),
            (10, Some(0)),
            (11, Some(10)),
            (20, Some(11)),
            (21, Some(20)),
            (30, Some(10)),
        ]);
        let tagged = BTreeMap::from([(10, 0), (20, 1), (30, 2)]);
        assert_eq!(
            node_zones(&tagged, &nodes).unwrap(),
            BTreeMap::from([(10, 0), (11, 0), (20, 1), (21, 1), (30, 2)])
        );
        assert!(node_zones(&BTreeMap::from([(99, 0)]), &nodes).is_err());
        let cycle = Nodes::from([(1, Some(2)), (2, Some(1))]);
        assert!(node_zones(&BTreeMap::new(), &cycle).is_err());
    }

    /// Hollywood's fire hydrant `C0000323` and arcade cabinet `C000026D`,
    /// whose bits and durability the client was seen to use
    /// (`MapShots-BreakableNative.md` "controls5", "cabinets3").
    #[test]
    #[ignore = "requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
    fn hollywoods_props_have_the_clients_bits_and_durability() {
        let install = Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
        let chunks = chunk_index(&install);
        let mut catalog = Catalog::default();
        let placed = catalog
            .map(&install, &map_chunks(&install, &chunks, 0x2AF))
            .unwrap();
        // The hydrant loses only its loose body's hull (category 0x100),
        // which stops neither shots nor players: its mesh and a sphere of
        // 1 cm stay. The cabinet loses its screen.
        let stays = json!("always");
        let hydrant = vec![stays.clone(), Json::Null, stays.clone()];
        for (placeable, definition, client, bit, health, threshold, stands) in [
            (1073, 0x12C6, 803, 319, 200, 11, hydrant),
            (891, 0x1CE6, 0x26D, 252, 25, 0, vec![Json::Null, stays]),
        ] {
            let prop = placed
                .iter()
                .find(|prop| prop["placeable"] == placeable)
                .unwrap();
            assert_eq!(
                prop["definition"],
                guid_hex(0x0400_0000_0000_0000 | definition)
            );
            assert_eq!(prop["client_id"], client);
            assert_eq!(prop["bit_base"], bit);
            assert_eq!(prop["client_only"], false);
            let model = &catalog.models[prop["model"].as_str().unwrap()];
            assert_eq!(model["zones"][0]["health"], health);
            assert_eq!(model["zones"][0]["threshold"], threshold);
            assert_eq!(model["zones"].as_array().unwrap().len(), 1);
            let parts = model["parts"].as_array().unwrap();
            let found: Vec<_> = parts.iter().map(|part| part["stands"].clone()).collect();
            assert_eq!(found, stands);
        }
    }
}
