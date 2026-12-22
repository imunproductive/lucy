//! `data/game_objectives_174.json`: what the capture points' map placeables
//! hold that the server reads, and the parametric tracks the map entities'
//! derivation (`map_areas`) takes from here.
//!
//! Per map (keyed like `game_maps_174.json`, its objectives by the same flat
//! placeable index), from the map's chunks (`crate::map_chunk`), `points`:
//! every capture point (an entity running graph `0E8E`): its base capture and
//! decay seconds (`0E8E` v12395 / v12396, the placeable's override or the
//! graph's default) and its capture volume. The volume is the area placeable
//! (chunk kind `0x0A`, placeable type 8) whose UUID the entity's
//! `STUTargetTagInstanceData.m_2746D7E4` (+24, a teUUID) holds: a body of
//! `{u32 ×3, u32 box count (low 16 bits), u32, u32 flags, u32 offsets [6..13]
//! from the body start}`, the boxes from offset [6] to [7], each 40 bytes:
//! rotation `{x, y, z, w}`, world centre, half extents. That this area is the
//! capture volume is a strong guess (refs report `CaptureAreas.md` §3: no
//! reader seen).
//!
//! A track (a payload's or a lift's, [`placed_track`]) is the linked list of
//! `STUWaypointInstanceData` (0xB1B9C667) entities from the placeable's
//! `STUParametricMovementComponentInstanceData.m_destination` (0xE42D9464,
//! +8): per waypoint the cubic `a t³ + b t² + c t + d` to the next one (+16,
//! +32, +48, +64; d is the waypoint's position, +80), the next waypoint's
//! UUID (+128), the stored segment length (+160) and the barrier flag (+164).
//!
//! What the objectives' graphs read from their placeables themselves (an
//! objective's order and times, a payload's speed and waits, a waypoint's
//! pause) comes from the placeables' bindings (`map_areas`), not from here.
//!
//! Field offsets follow OWLib's `STUWaypointInstanceData` and
//! `STUParametricMovementComponentInstanceData` (MIT); the rest is from the
//! refs reports. Data that doesn't fit (a missing area or waypoint, a curve
//! that doesn't end at the next waypoint) fails the derivation.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::Path,
};

use lucy_stu::{Asset, Value};
use serde_json::{Map, Value as Json, json};

use crate::{
    Install, Output, Result, asset_error,
    game_maps::{
        self, GraphVars, Placed, TARGET_AREA, TARGET_TAG_DATA, chunk_index, graph_vars, instance,
        map_chunks, read_map,
    },
    map_chunk::{areas, name_index, short},
};

pub(crate) const OBJECTIVES: &str = "data/game_objectives_174.json";

/// The asset type of statescript graphs.
const GRAPH: u16 = 0x01B;
/// The capture point graph.
const POINT_GRAPH: u64 = 0x0E8E;

/// 0E8E: the base capture and decay seconds.
const CAPTURE_TIME: u64 = 12395;
const DECAY_TIME: u64 = 12396;
/// STUv1 instance data classes.
const WAYPOINT_DATA: u32 = 0xB1B9_C667;
const MOVEMENT_DATA: u32 = 0xE42D_9464;
/// `STUParametricMovementComponentInstanceData.m_destination`.
const DESTINATION: usize = 8;

/// How far a waypoint's curve may end from the next waypoint, in metres.
const CURVE_TOLERANCE: f32 = 0.01;

const SOURCE: &str = "Build 1.74.0.0.104319: maps: per map (game_maps_174.json keys and placeable indexes) its \
capture points (graph 0E8E: capture = v12395, decay = v12396 seconds, the graph's default where the placeable \
doesn't override it; boxes = the chunk 0x0A area placeable named by STUTargetTagInstanceData.m_2746D7E4, centre, \
half extents, rotation x y z w).";

pub(crate) fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    let defaults = point_defaults(install)?;
    let maps_path = out.join(game_maps::PATH);
    let maps: Map<String, Json> = serde_json::from_slice(&fs::read(&maps_path)?)
        .map_err(|error| asset_error(format!("{}: {error}", game_maps::PATH)))?;
    let chunks = chunk_index(install);
    let mut derived = Map::new();
    for (key, entry) in &maps {
        let map = u64::from_str_radix(key.trim_start_matches("0x"), 16)
            .map_err(|_| asset_error(format!("{}: map key {key}", game_maps::PATH)))?;
        let data = map_chunks(install, &chunks, name_index(map));
        // A map whose objective data doesn't fit keeps the reason instead:
        // the server refuses to run a match flow on it.
        let objectives = map_objectives(&data, &defaults)
            .and_then(|objectives| check_placeables(entry, &objectives).map(|()| objectives))
            .unwrap_or_else(|error| Map::from_iter([("error".into(), json!(error.to_string()))]));
        if !objectives.is_empty() {
            derived.insert(key.clone(), Json::Object(objectives));
        }
    }
    Ok(vec![Output::json(
        OBJECTIVES,
        &json!({
            "source": SOURCE,
            "maps": derived,
        }),
    )])
}

/// The capture point graph's public schema defaults.
fn point_defaults(install: &Install) -> Result<HashMap<u64, f32>> {
    let guid = install
        .guids(GRAPH)
        .into_iter()
        .find(|&guid| name_index(guid) == POINT_GRAPH)
        .ok_or_else(|| asset_error(format!("the install has no graph {POINT_GRAPH:04X}")))?;
    let asset = install.stu(guid)?;
    schema_defaults(&asset)
        .map_err(|reason| asset_error(format!("graph {POINT_GRAPH:04X}: {reason}")))
}

/// A capture point graph variable's value on a placeable: its override,
/// else the graph's default.
fn number(defaults: &HashMap<u64, f32>, vars: &GraphVars<'_>, key: u64) -> Result<f32> {
    if let Some(value) = vars.number(key)? {
        return Ok(value);
    }
    defaults.get(&key).copied().ok_or_else(|| {
        asset_error(format!(
            "graph {POINT_GRAPH:04X} has no number variable {key} in its public schema"
        ))
    })
}

/// The number defaults (int, float, bool) of a graph's public schema, by
/// identifier index.
fn schema_defaults(asset: &Asset) -> Result<HashMap<u64, f32>, String> {
    let root = asset.root().ok_or("no root")?;
    let schema = root
        .get("m_publicSchema")
        .and_then(|schema| asset.resolve(schema))
        .ok_or("no public schema")?;
    let Some(Value::Array(entries)) = schema.get("m_entries") else {
        return Err("a public schema without entries".into());
    };
    let mut out = HashMap::new();
    for entry in entries {
        let entry = asset.resolve(entry).ok_or("an unresolved schema entry")?;
        let Some(&Value::Guid(identifier)) = entry.get("m_0D09D2D9") else {
            continue;
        };
        let Some(config) = entry.get("m_value").and_then(|value| asset.resolve(value)) else {
            continue;
        };
        let number = match config.get("m_value") {
            Some(&Value::Float(value)) => value as f32,
            Some(&Value::Int(value)) => value as f32,
            Some(&Value::UInt(value)) => value as f32,
            _ => continue,
        };
        out.insert(name_index(identifier), number);
    }
    Ok(out)
}

/// One waypoint of a track.
struct Waypoint {
    placeable: usize,
    position: [f32; 3],
    /// a, b, c, d of the cubic to the next waypoint.
    curve: [[f32; 3]; 4],
    next: [u8; 16],
    length: f32,
    barrier: bool,
}

/// The capture points of a map.
fn map_objectives(
    chunks: &[(u64, Vec<u8>)],
    defaults: &HashMap<u64, f32>,
) -> Result<Map<String, Json>> {
    let (base, entities) = read_map(chunks)?;
    let areas = areas(chunks)?;
    let mut points = Vec::new();
    for (index, placed) in entities.iter().enumerate() {
        let flat = base + index;
        let graphs = graph_vars(&placed.instances);
        let position: Vec<f64> = placed.entity.translation.map(short).to_vec();
        if let Some(vars) = graphs.get(&POINT_GRAPH) {
            let area = instance(placed, TARGET_TAG_DATA)
                .and_then(|(stu, root)| stu.uuid(root + TARGET_AREA))
                .filter(|uuid| *uuid != [0; 16]);
            let Some(area) = area else {
                return Err(asset_error(format!("capture point {flat} names no area")));
            };
            let boxes = areas
                .get(&area)
                .ok_or_else(|| asset_error(format!("capture point {flat} names a missing area")))?
                .only_boxes(&format!("capture point {flat}"))?;
            points.push(json!({
                "placeable": flat,
                "position": position,
                "capture": short(number(defaults, vars, CAPTURE_TIME)?),
                "decay": short(number(defaults, vars, DECAY_TIME)?),
                "boxes": boxes,
            }));
        }
    }
    let mut out = Map::new();
    if !points.is_empty() {
        out.insert("points".into(), Json::Array(points));
    }
    Ok(out)
}

/// A placeable's waypoint data, when it is one.
fn read_waypoint(placed: &Placed<'_>, flat: usize) -> Result<Option<Waypoint>> {
    let Some((stu, root)) = instance(placed, WAYPOINT_DATA) else {
        return Ok(None);
    };
    let vector = |at: usize| -> Result<[f32; 3]> {
        let mut out = [0.0; 3];
        for (k, value) in out.iter_mut().enumerate() {
            *value = stu
                .f32(root + at + 4 * k)
                .ok_or_else(|| asset_error(format!("waypoint {flat} runs past its blob")))?;
        }
        Ok(out)
    };
    Ok(Some(Waypoint {
        placeable: flat,
        position: vector(80)?,
        curve: [vector(16)?, vector(32)?, vector(48)?, vector(64)?],
        next: stu.uuid(root + 128).unwrap_or_default(),
        length: stu.f32(root + 160).unwrap_or_default(),
        barrier: stu.u8(root + 164).unwrap_or_default() != 0,
    }))
}

/// The track of a placeable the parametric movement moves (a payload, a
/// lift): the waypoints of its instance data's list. None without one, when
/// its first waypoint isn't on the map (a menu map's payload), or when the
/// list comes back to a waypoint: a track the server can't measure from its
/// start to its end (`lucy_script::track`).
pub(crate) fn placed_track(
    placed: &Placed<'_>,
    base: usize,
    entities: &[Placed<'_>],
) -> Result<Option<Json>> {
    let Some(destination) = instance(placed, MOVEMENT_DATA)
        .and_then(|(stu, root)| stu.uuid(root + DESTINATION))
        .filter(|uuid| *uuid != [0; 16])
    else {
        return Ok(None);
    };
    let mut waypoints = HashMap::new();
    for (number, placed) in entities.iter().enumerate() {
        if let Some(waypoint) = read_waypoint(placed, base + number)? {
            waypoints.insert(placed.entity.uuid(), waypoint);
        }
    }
    if !waypoints.contains_key(&destination) || loops(&waypoints, destination) {
        if loops(&waypoints, destination) {
            eprintln!(
                "LOOP {:016X} waypoint {}",
                placed.entity.definition, waypoints[&destination].placeable
            );
        }
        return Ok(None);
    }
    track(&waypoints, destination)
        .map(|points| Some(Json::Array(points)))
        .map_err(asset_error)
}

/// Whether the waypoints from `first` along the next links come back to one.
fn loops(waypoints: &HashMap<[u8; 16], Waypoint>, first: [u8; 16]) -> bool {
    let mut seen = BTreeSet::new();
    let mut at = first;
    while let Some(waypoint) = waypoints.get(&at) {
        if !seen.insert(at) {
            return true;
        }
        at = waypoint.next;
    }
    false
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The track from its first waypoint along the next links: each waypoint
/// with the curve to the next one (none on the last), checked to end there.
/// It must end ([`loops`]).
fn track(waypoints: &HashMap<[u8; 16], Waypoint>, first: [u8; 16]) -> Result<Vec<Json>, String> {
    let mut out = Vec::new();
    let mut at = first;
    loop {
        let waypoint = waypoints
            .get(&at)
            .ok_or_else(|| format!("waypoint {} is not on the map", hex(&at)))?;
        let mut entry = Map::new();
        entry.insert("placeable".into(), json!(waypoint.placeable));
        entry.insert("position".into(), json!(waypoint.position.map(short)));
        let next = (waypoint.next != [0; 16])
            .then(|| waypoints.get(&waypoint.next))
            .flatten();
        if waypoint.next != [0; 16] && next.is_none() {
            return Err(format!(
                "waypoint {} links to {}, which is not on the map",
                waypoint.placeable,
                hex(&waypoint.next)
            ));
        }
        if let Some(next) = next {
            let [a, b, c, d] = waypoint.curve;
            let end: [f32; 3] = std::array::from_fn(|k| a[k] + b[k] + c[k] + d[k]);
            if distance(d, waypoint.position) > CURVE_TOLERANCE
                || distance(end, next.position) > CURVE_TOLERANCE
            {
                return Err(format!(
                    "waypoint {}'s curve runs from {d:?} to {end:?}, not from {:?} to the next \
                     waypoint {:?}",
                    waypoint.placeable, waypoint.position, next.position
                ));
            }
            if waypoint.length.is_nan() || waypoint.length <= 0.0 {
                return Err(format!(
                    "waypoint {} has a segment length of {}",
                    waypoint.placeable, waypoint.length
                ));
            }
            entry.insert(
                "curve".into(),
                json!([a, b, c].map(|vector| vector.map(short))),
            );
            entry.insert("length".into(), json!(short(waypoint.length)));
        }
        entry.insert("barrier".into(), json!(waypoint.barrier));
        out.push(Json::Object(entry));
        if next.is_none() {
            return Ok(out);
        }
        at = waypoint.next;
    }
}

fn hex(uuid: &[u8; 16]) -> String {
    uuid.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Every capture point `game_maps` lists for the map has its data here,
/// under the same placeable index.
fn check_placeables(entry: &Json, derived: &Map<String, Json>) -> Result<()> {
    let points: Vec<u64> = derived
        .get("points")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item["placeable"].as_u64())
        .collect();
    for objective in entry["objectives"].as_array().into_iter().flatten() {
        let placeable = objective["placeable"].as_u64().unwrap_or(u64::MAX);
        let found = match objective["kind"].as_str() {
            Some("point" | "control point") => points.contains(&placeable),
            _ => true,
        };
        if !found {
            return Err(asset_error(format!(
                "objective placeable {placeable} ({}) has no derived data",
                objective["kind"]
            )));
        }
    }
    Ok(())
}
