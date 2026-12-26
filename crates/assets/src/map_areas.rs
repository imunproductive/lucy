//! `data/game_map_areas_174.json`: the volumes of each map that the server
//! tests a player's body against (the spawn rooms and the damage areas) and
//! the server-owned placeables the server must create after the loading
//! list.
//!
//! A spawn room is a map entity that runs graph `0D62` (definition `1806` on
//! every map read: one per room). Its `STUTargetTagInstanceData` names the
//! room's area placeable (`m_2746D7E4`, `crate::map_chunk`) and the room's
//! target tags (`0x310`, `0x341`, ... as the spawn points of the room carry
//! them, `crate::game_maps`), and its `0D62` override of variable 1777 is
//! the team that owns it (`STU_BD6CC023`, 0 blue, 1 red, -1 none). The mode
//! graphs send the rooms game message `0724` (Practice Range `13C0`: its
//! three flags `03D4`, `03D5`, `03D3` all true); `0D62` passes them on in
//! `0723` to its team's heroes inside, and the mode body graph `0C8E` stores
//! them in v9014, v420 and v8419 (`m_allowHeroSelect`).
//!
//! Strong guess, not read in the client: that the area the room names is
//! where a player counts as in the room. On the Practice Range its three
//! boxes hold the room around the team 0 spawn point, and the client's
//! "is in spawn room" (`STU_E4C6AAB4`) reads only the server's component 74
//! flag (`docs/notes/related-projects.md`).
//!
//! A damage area is a map entity with `STUECDamageAreaInstanceData`
//! (class `6E7ED1C2`, definition `0109` on every map read; 65 entities): its
//! `m_2746D7E4` (+8) names a box area as a spawn room's does, `m_B81F7395`
//! (+24, a float) is its damage, and `m_1BB427AE` (+28) marks a placement
//! blocker. The unrelated flag `m_13F2925E` (+29) is not read here.
//! The damages are 100 (most
//! maps: the pits and edges of Ilios, Nepal, Lijiang Tower, Oasis,
//! Eichenwalde, Volskaya, ...), 9000 (Busan), 9999 (Petra) and 0 (the two
//! car-sized boxes on Oasis City Center's road and a box under Lijiang
//! Night Market and Nepal Village (Winter), which their graphs may turn on).
//! An area whose box area is not in the map's chunks is left out (Nepal
//! Village `0736` and map `0794` name such areas).
//!
//! A kill volume is a box of the map's collision (chunk 0x11, see
//! `crate::collision`) whose triangles have mask `0x0002` and nothing else:
//! the query category `0x02`, which also meets every player clip (`0x1a`),
//! and no other. Every one is a box of 12 triangles: 168 on 73 of the 95 map
//! records with a header. Most are 4 m thick slabs under a map's drops,
//! holding the drop's bottom (Watchpoint: Gibraltar three, tops -11.72,
//! -14.26 and -17.92 m; Dorado one, top -7.97 m; Route 66 two, tops -6.80
//! and -17.49 m; one under each part of Lijiang Tower, Nepal and Ilios).
//! King's Row also has walls round its pit east of the attackers' first
//! spawn, and Junkenstein's Revenge four 4 by 9 by 4 m boxes standing on
//! walkable floor. Temple of Anubis, the Practice Range, Hollywood and
//! Ecopoint: Antarctica have none. They are written as boxes like the
//! areas': world centre, half extents along the box's own axes, rotation
//! `{x, y, z, w}` from those axes to the world's.
//!
//! A server-owned placeable is an entity placeable with client id 0 that is
//! not on the loading list (its definition has neither component bit 58 nor
//! 94, `crate::game_maps`). The client builds it only when the server
//! creates it, so without the create it is missing: the spawn door barriers
//! (graph `00F6`), the doorway frames (`0D73`), the team walls (`0FA8`),
//! the spawn doors (`0D32`), the objective, capture point and payload
//! models, and the other scenery the map leaves to the server. Each is
//! written with its flat index, its definition and its first identifier (a
//! placeable with one exists only in the modes that list it).
//!
//! The spawn door barriers are an example: on the Practice Range six of
//! them run graph `00F6` in the three doorways of the spawn room
//! (definitions `1307` and `130C`, a model with the contact set `0092.049`,
//! and `1225`, a model with the child `12F4`'s effect `178C.00D`), each with
//! `00F6` overrides `0877` = 0 and `0878` = 1. Strong guess: these are the
//! doorways' glowing barrier frames.
//!
//! A server placeable whose definition's model has static physics shapes
//! that stop the mover (`crate::props`: the same rule as a client-made
//! prop's) is written with its rotation and scale, and the definition's
//! shapes go once into the file's `models`, in model space, each with the
//! category the client files it under (`props::Structured::static_category`)
//! and its geometry as `crate::collision` keeps a prop's: a mesh's holder
//! mask, vertices and triangles `[corners, wings, mask, surface]`, a
//! polytope's mask, centroid, vertices, planes, faces and half edges, a
//! capsule's or sphere's mask and geometry. The client builds these shapes
//! for every placeable the server creates (game check 2026-11-22, refs
//! `MapEntities.md` "MapCollision"): the Practice Range's Training Partner
//! console `3963` (one mesh, category 0x80, at its placement), its pad
//! `3992`, the moving platforms `0516` and the spawn doors `1793`/`230A`
//! (category 0x1000, animated). The server's mover takes them
//! (`lucy_sim` `map_areas::PlaceableBody`).
//!
//! Component-28 and component-39 placeables carry their map transform in
//! the same frame-0 create movement state (`state_placed` plus rotation
//! and scale), including Volskaya's collision-less `09BF` and `0A9A`.
//! Collision doors use that placement only when their own mode graph
//! controls them (the scene's door-placement gate).
//!
//! The team walls are among them: the server placeables that run graph
//! `0FA8` (definitions `1C90` and `1C91`: 263 and 264 placeables on 24 map
//! records; 237 of the `1C90` stand exactly where a `1C91` stands). Their
//! models' shapes are one mesh, a 5.28 by 5.28 by 0.35 m box of 12
//! triangles: model `09A0` (`1C90`) with mask 0x88, which stops the team 0
//! mover (category 0x08), and `099D` (`1C91`) with 0x90, team 1 (0x10);
//! upstream leafall903/ORPHEUS (MIT) `tools/extract_game_maps.py`
//! `ROOM_BARRIER_TEAMS` maps the two definitions to teams 0 and 1 the same
//! way. Each wall's `0FA8` override of v1777 (where it has one) is that
//! team too: 0 on `1C90`, 1 on `1C91`.
//!
//! The tagged entities are what the scene tag queries find
//! (`lucy_script::map_tags`): every entity placeable the server's world
//! holds (on the loading list, or server-owned) with target tags of its
//! own (`STUTargetTagInstanceData.m_targetTags`) or of its definition
//! (`STUTargetTagComponent.m_targetTags`), both together. Spawn points,
//! spawn rooms and doors are among them.

use std::{collections::HashMap, path::Path};

use lucy_stu::Value as Stu;
use serde_json::{Map, Value as Json, json};

use crate::{
    Install, Output, Result, animation, asset_error,
    blend_trees::field,
    bot_animation,
    collision::mask_triangles,
    game_maps::{
        Components, Placed, REQUIRED, SPAWN, TARGET_AREA, TARGET_TAG_DATA, chunk_index, graph_vars,
        instance, map_chunks, placed_script, read_map, target_tags,
    },
    guid_hex,
    hitboxes::Skeleton,
    map_chunk::{Area, COLLISION, StuV1, areas, chunk_kind, guid_of, name_index, short},
    props::{self, Shape},
};

pub(crate) const PATH: &str = "data/game_map_areas_174.json";

/// The spawn room graph.
const SPAWN_ROOM_GRAPH: u64 = 0x0D62;
/// `0D62`'s team: its TrackTargets find this team's heroes.
const ROOM_TEAM: u64 = 1777;
/// `STUECDamageAreaInstanceData`: the area (a teUUID) at +8, the damage (a
/// float) at +24.
const DAMAGE_AREA_DATA: u32 = 0x6E7E_D1C2;
const DAMAGE_AREA: usize = 8;
const DAMAGE: usize = 24;
/// Native B2F280 placement rejection uses this flag, not damage amount.
const PLACEMENT_BLOCKER: usize = 28;
/// Native MapData's scene settings +0xF0, kill plane +0x114.
const PLACEMENT_KILL_PLANE: usize = 0x204;
/// `STUMirroredIdleAnimComponent` (client component 27): the definition's
/// model plays an idle animation that moves it (the Practice Range's
/// platforms, definition `0516`).
const MIRRORED_IDLE_ANIM: u32 = 0x3AA5_CB04;
/// Its fields: the idle clip (`006`, `m_idleAnimation`) and the embedded
/// `STUAnimGameData_Animation`, whose `m_8E7A6FDE` is the loop's length in
/// the client's 30 fps frames.
const IDLE_ANIMATION: u32 = 0xC9D6_69B6;
const IDLE_GAME_DATA: u32 = 0x25D5_4A00;
const IDLE_FRAMES: u32 = 0x8E7A_6FDE;
/// `STU_5AD3B86B`, a placeable's instance data for its idle animation:
/// the rate (`f32` at +8) and the start in 30 fps frames (`s32` at +12).
const IDLE_START_DATA: u32 = 0x5AD3_B86B;
const IDLE_RATE: usize = 8;
const IDLE_START: usize = 12;
/// The category of the parts of a model that its animation places
/// (`props::Structured::static_category`).
const ANIMATED: u16 = 0x1000;
/// `STU_66A032BC` (client component 98): the client walks the model along
/// a path of waypoint entities (the Practice Range's platforms `0516`,
/// Rialto's boats; refs `MapEntities.md` "MovingMaps"), its path in the
/// placeable's instance data [`FOLLOWER_DATA`].
const PATH_FOLLOWER: u32 = 0x66A0_32BC;
/// `STU_0993C1FE`: a path follower's instance data, its path the embedded
/// `STU_C12A012E` at +8: the first waypoint's UUID (+0x08), the speed in
/// m/s (+0x18), the mode (+0x1C), the start as a share of the path's
/// length (+0x20), the pause at the end (+0x24, s) and whether the model
/// turns along the path (u8 +0x28).
const FOLLOWER_DATA: u32 = 0x0993_C1FE;
const FOLLOWER_PATH: usize = 8;
const PATH_START: usize = 0x08;
const PATH_SPEED: usize = 0x18;
const PATH_MODE: usize = 0x1C;
const PATH_OFFSET: usize = 0x20;
const PATH_PAUSE: usize = 0x24;
const PATH_ORIENT: usize = 0x28;
/// `STUWaypointInstanceData` (`STU_B1B9C667`, client component 38): the
/// cubic from this waypoint to the next as polynomial coefficients
/// `a u³ + b u² + c u + d` (four `teVec3A` from +0x10) and the next
/// waypoint's UUID (+0x80).
const WAYPOINT_DATA: u32 = 0xB1B9_C667;
const WAYPOINT_CUBIC: usize = 0x10;
const WAYPOINT_NEXT: usize = 0x80;
/// `STU_FBBC6291` (client component 77) and its `m_2F528438`: a mover
/// standing on a shape of an entity with component 77 and any of
/// components 28, 39, 27 or 98 keeps its position in that entity's frame
/// (`0x7FF789B4A250`), and takes this factor of its velocity
/// (`0x7FF789B6E4E0`; `lucy_physics`' mover notes).
const PLATFORM: u32 = 0xFBBC_6291;
const PLATFORM_FACTOR: u32 = 0x2F52_8438;
/// `STURayCastReceiverComponent` and its `m_raycastReceiver` asset GUID
/// (+16; `crates/stu/data/types.txt`).
const RAYCAST_RECEIVER: u32 = 0x5ECE_FF67;
const RAYCAST_RECEIVER_GUID: u32 = 0x6ADA_2BDF;
/// The definition component classes that give the entity component 28,
/// 39, 27 or 98: `STU_E272A026` (28), `STU_6235CCE1` (34, which brings
/// 28; refs `Payloads.md` "ModeGraph5"), [`POSED`] (39),
/// [`MIRRORED_IDLE_ANIM`] (27) and [`PATH_FOLLOWER`] (98).
const CARRIED_BY: [u32; 5] = [
    0xE272_A026,
    0x6235_CCE1,
    POSED,
    MIRRORED_IDLE_ANIM,
    PATH_FOLLOWER,
];
/// `STU_496257B5` (client component 39, mirror `STU_56B22CE6`): the
/// definition's model stands where the create's movement state puts it
/// and is posed by the animation its script plays (the spawn doors
/// `0D32`; [`door_animation`]).
const POSED: u32 = 0x4962_57B5;
/// The animation game data a definition embeds (`STU_7D00A73D`, in its
/// `STU_737122F7` component): its nodes, node 0 the alias selector
/// (`STU_1EA21567`: the aliases `m_CC732E55`, each an `STU_5FDDF6E9` whose
/// `m_F9C9453C` is the alias GUID, and the node each picks `m_540E2FC8`),
/// the leaves (`STU_3C8FB392`, `m_9D16E038` the record) and the records
/// (`m_083DC038`, `m_584DEF6E` the clip).
const GAME_DATA: u32 = 0x7D00_A73D;
const NODES: u32 = 0x9B21_11C5;
const RECORDS: u32 = 0x083D_C038;
const RECORD_CLIP: u32 = 0x584D_EF6E;
const ALIAS_SELECTOR: u32 = 0x1EA2_1567;
const SELECTOR_ALIASES: u32 = 0xCC73_2E55;
const SELECTOR_NODES: u32 = 0x540E_2FC8;
const ALIAS_GUID: u32 = 0xF9C9_453C;
const LEAF: u32 = 0x3C8F_B392;
const LEAF_RECORD: u32 = 0x9D16_E038;
/// The spawn doors' aliases (`0D32` st0 and st1): open, then close.
const DOOR_ALIASES: [u64; 2] = [0x0C80_0000_0000_0011, 0x0C80_0000_0000_0015];
/// The definition component classes that give the entity component 28
/// (its transform from a movement state) without component 39:
/// `STU_E272A026` (28) and `STU_6235CCE1` (34, which brings 28). Without a
/// movement state the client keeps the model, and its physics, at the
/// world origin, so the server's create carries the map's place (the lift
/// `3CD8` of Volskaya and `3C40` of map `02AF`/`06AB`, graph `2ABA`;
/// `17B3` of map `06FE`; refs `MapEntities.md` "MapMisc").
const STATE_PLACED: [u32; 2] = [0xE272_A026, 0x6235_CCE1];
const TARGET_TAG: u16 = 0x06C;
const MAP: u16 = 0x002;
/// The collision mask of a kill volume: query category `0x02` alone.
const KILL_VOLUME_MASK: u16 = 0x0002;
/// A kill volume's corners and triangles: a box.
const BOX_CORNERS: usize = 8;
const BOX_TRIANGLES: usize = 12;

const SOURCE: &str = "Build 1.74.0.0.104319: per map (keys as game_maps_174.json), its spawn rooms: \
every entity placeable running graph 0D62 (placeable = its flat index), its team (the placeable's 0D62 \
override of v1777, STU_BD6CC023 TeamIndex: 0 blue, 1 red, -1 none), its target tags \
(STUTargetTagInstanceData.m_targetTags) and the boxes of the area placeable its \
STUTargetTagInstanceData.m_2746D7E4 names (chunk 0x0A: centre, half extents, rotation x y z w); \
its damage areas: every entity placeable with STUECDamageAreaInstanceData whose m_2746D7E4 names a box \
area of the map, its first identifier (a placeable with one exists only in the modes that list it), \
its damage (m_B81F7395), placement-blocking flag (m_1BB427AE) and exact native boxes; \
its map002 kill plane (f32 at raw +0x204); its server placeables: every entity placeable with client id 0 \
whose definition (003) has neither component 0x737C5C41 nor 0xCA1FB0B8 (those are on the loading \
list), with its definition, its first identifier and its second identifier (body +16), and when its \
definition's model has static physics shapes that stop the team proxies 0x18 (STUModel m_CB4D298D) \
its rotation x y z w and scale; its definition's STURayCastReceiverComponent m_raycastReceiver \
GUID when nonzero (no receiver without that component); when its \
definition has STU_496257B5, posed: true; when its \
definition has STU_E272A026, STU_6235CCE1 or STU_496257B5, state_placed: true and its rotation \
x y z w and scale (even without shapes); when its \
definition has STUMirroredIdleAnimComponent, moving: true, \
and its STU_5AD3B86B instance data's idle start (s32 +12, 30 fps frames) and rate (f32 +8); when its \
definition has STU_66A032BC and its instance data STU_0993C1FE names a path (embedded STU_C12A012E), \
path: speed (+0x18), mode (+0x1C), offset (+0x20), pause (+0x24), orient (u8 +0x28), segments (from \
the first waypoint m_6545E9B3, each STUWaypointInstanceData's cubic coefficients a, b, c, d from +0x10 \
while its next waypoint, m_2D9F5A0A at +0x80, has a next) and rotations (each waypoint's, the last's \
too); when its definition has STU_FBBC6291 and any of STU_E272A026, STU_6235CCE1, STU_496257B5, \
STUMirroredIdleAnimComponent or STU_66A032BC, platform: STU_FBBC6291 m_2F528438 (1 without it); when its \
STUParametricMovementComponentInstanceData names a waypoint of the map (m_destination: a payload, a lift), \
track: from there along the links each STUWaypointInstanceData's placeable, position, cubic coefficients \
a, b, c to the next, stored length and barrier flag; its \
models: each such definition's shapes in model space with the \
category the client files each under (0x1000 for a state_placed definition's category 1 shapes) \
(meshes: holder mask, vertices, triangles as corners, wings, \
mask, surface; polytopes: mask, centroid, vertices, planes, faces, half edges as twin, origin, face, \
next; capsules and spheres: mask and geometry), the model node it hangs on (m_30F925F4) and that \
node's place in the model (translation, rotation x y z w), and for a moving definition with \
animated shapes the index of that node's bone in the skeleton; \
query_models: the complete native model-query and physics pieces, including motion-1 category0 meshes; \
the same model/look keys, node placement, skeleton bones and native solid/triangle surface flags; its idle \
animations: each moving definition's with animated shapes: its model's skeleton (mskl: id, parent, \
rotation, scale, translation relative to the parent), its idle clip's keys on those bones (006 \
m_idleAnimation) and the loop's length in 30 fps frames (embedded STUAnimGameData_Animation \
m_8E7A6FDE); its door animations: each definition with STU_496257B5 and animated shapes (whose \
shapes then name their bone too): its model's skeleton and the keys of the clips its embedded \
STU_7D00A73D plays for the aliases 0C8.0011 (open) and 0C8.0015 (close, null when that alias plays no \
clip); its tagged entities: every entity placeable on \
the loading list or with client id 0 that has target tags (STUTargetTagInstanceData.m_targetTags, then \
its definition's STUTargetTagComponent.m_targetTags, each once), with its first identifier, \
position and rotation x y z w; its entity_references: the same loading-list and server-owned \
entity placeables, with UUID bytes in hex, flat index and first identifier; its kill volumes: the boxes the triangles of the \
collision chunk (0x11) with mask 0x0002 alone make (12 triangles each), as centre, half extents \
and rotation x y z w.";

pub(crate) fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let chunks = chunk_index(install);
    let mut maps: Vec<u64> = chunks.keys().copied().collect();
    maps.sort_unstable();
    let mut derived = Map::new();
    let mut components = Components::default();
    // Each server placeable definition's shapes (null without any) and idle
    // animation.
    let mut models = Models::default();
    for map in maps {
        let data = map_chunks(install, &chunks, map);
        // A map whose rooms don't fit keeps the reason instead: the server
        // then counts nobody in its rooms.
        let mut entry = match spawn_rooms(&data) {
            Ok(rooms) if rooms.is_empty() => Map::new(),
            Ok(rooms) => Map::from_iter([("spawn_rooms".into(), json!(rooms))]),
            Err(error) => Map::from_iter([("error".into(), json!(error.to_string()))]),
        };
        let map_guid = guid_of(map, MAP);
        if install.game().asset(map_guid).is_some() {
            let raw = install.raw(map_guid)?;
            let plane = raw
                .get(PLACEMENT_KILL_PLANE..PLACEMENT_KILL_PLANE + 4)
                .ok_or_else(|| asset_error(format!("map {map:X}: truncated MapData kill plane")))?;
            let plane = f32::from_le_bytes(plane.try_into().expect("four-byte field"));
            entry.insert("placement_kill_plane".into(), json!(plane));
        }
        let (damage_areas, server_placeables, tagged, references) = match read_map(&data) {
            Ok((base, entities)) => (
                damage_areas(&data, base, &entities)
                    .map_err(|error| asset_error(format!("map {map:X}: {error}")))?,
                areas(&data)
                    .and_then(|areas| {
                        server_placeables(
                            install,
                            &mut components,
                            &mut models,
                            base,
                            &entities,
                            &areas,
                        )
                    })
                    .map_err(|error| asset_error(format!("map {map:X}: {error}")))?,
                tagged(&components, base, &entities),
                entity_references(&components, base, &entities),
            ),
            Err(_) => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
        };
        if !damage_areas.is_empty() {
            entry.insert("damage_areas".into(), json!(damage_areas));
        }
        if !server_placeables.is_empty() {
            entry.insert("server_placeables".into(), json!(server_placeables));
        }
        if !tagged.is_empty() {
            entry.insert("tagged".into(), json!(tagged));
        }
        if !references.is_empty() {
            entry.insert("entity_references".into(), json!(references));
        }
        let kill_volumes =
            kill_volumes(&data).map_err(|error| asset_error(format!("map {map:X}: {error}")))?;
        if !kill_volumes.is_empty() {
            entry.insert("kill_volumes".into(), json!(kill_volumes));
        }
        if !entry.is_empty() {
            derived.insert(guid_hex(guid_of(map, MAP)), Json::Object(entry));
        }
    }
    let Models {
        mut shapes,
        queries,
        idle_animations,
        door_animations,
        ..
    } = models;
    shapes.retain(|_, shapes| !shapes.is_null());
    Ok(vec![Output::json(
        PATH,
        &json!({
            "source": SOURCE,
            "maps": derived,
            "models": shapes,
            "query_models": queries,
            "idle_animations": idle_animations,
            "door_animations": door_animations,
        }),
    )])
}

/// The kill volumes of a map's collision chunk, in chunk order: each set of
/// triangles with mask [`KILL_VOLUME_MASK`] that share corners is a box.
fn kill_volumes(chunks: &[(u64, Vec<u8>)]) -> Result<Vec<Json>> {
    let Some((_, data)) = chunks
        .iter()
        .find(|(guid, _)| chunk_kind(*guid) == COLLISION)
    else {
        return Ok(Vec::new());
    };
    let triangles = mask_triangles(data, KILL_VOLUME_MASK).map_err(asset_error)?;
    // Each triangle joins the set of the first triangle that has one of its
    // corners; the sets it links merge into that one.
    let mut set_of_corner: HashMap<[u32; 3], usize> = HashMap::new();
    let mut sets: Vec<Vec<[[f32; 3]; 3]>> = Vec::new();
    for triangle in triangles {
        let keys = triangle.map(|corner| corner.map(f32::to_bits));
        let mut found: Vec<usize> = keys
            .iter()
            .filter_map(|key| set_of_corner.get(key).copied())
            .collect();
        found.sort_unstable();
        found.dedup();
        let set = match found.split_first() {
            Some((&first, others)) => {
                for &other in others {
                    let moved = std::mem::take(&mut sets[other]);
                    for corner in moved.iter().flatten() {
                        set_of_corner.insert(corner.map(f32::to_bits), first);
                    }
                    sets[first].extend(moved);
                }
                first
            }
            None => {
                sets.push(Vec::new());
                sets.len() - 1
            }
        };
        for key in keys {
            set_of_corner.insert(key, set);
        }
        sets[set].push(triangle);
    }
    sets.iter()
        .filter(|set| !set.is_empty())
        .map(|set| box_of(set))
        .collect()
}

/// The box 12 triangles make: its centre, half extents along its faces'
/// normals and the rotation from those axes to the world's.
fn box_of(triangles: &[[[f32; 3]; 3]]) -> Result<Json> {
    let mut corners: Vec<[f64; 3]> = Vec::new();
    for corner in triangles.iter().flatten() {
        let corner = corner.map(f64::from);
        if !corners.contains(&corner) {
            corners.push(corner);
        }
    }
    let not_a_box = || {
        asset_error(format!(
            "a kill volume of {} triangles and {} corners is not a box",
            triangles.len(),
            corners.len()
        ))
    };
    if triangles.len() != BOX_TRIANGLES || corners.len() != BOX_CORNERS {
        return Err(not_a_box());
    }
    let normals: Vec<[f64; 3]> = triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|corner| corner.map(f64::from));
            unit(cross(sub(b, a), sub(c, a)))
        })
        .collect();
    // The box's axes: for each world axis the face normal nearest to it,
    // pointing along it.
    let mut axes: [[f64; 3]; 3] = std::array::from_fn(|world| {
        let nearest = normals
            .iter()
            .copied()
            .max_by(|a, b| a[world].abs().total_cmp(&b[world].abs()))
            .expect("12 normals");
        nearest.map(|part| part * nearest[world].signum())
    });
    let parallel = |a: [f64; 3], b: [f64; 3]| dot(a, b).abs() > 1.0 - 1e-4;
    let square = (0..3).all(|i| (i + 1..3).all(|j| dot(axes[i], axes[j]).abs() < 1e-4));
    if !square
        || !normals
            .iter()
            .all(|normal| axes.iter().any(|axis| parallel(*normal, *axis)))
    {
        return Err(not_a_box());
    }
    // A rotation, not a mirror.
    axes[2] = cross(axes[0], axes[1]);
    let centre: [f64; 3] = std::array::from_fn(|axis| {
        corners.iter().map(|corner| corner[axis]).sum::<f64>() / BOX_CORNERS as f64
    });
    let half = axes.map(|axis| {
        corners
            .iter()
            .map(|corner| dot(sub(*corner, centre), axis).abs())
            .fold(0.0, f64::max)
    });
    let float = |value: f64| short(value as f32);
    Ok(json!({
        "centre": centre.map(float),
        "half": half.map(float),
        "rotation": rotation(axes).map(float),
    }))
}

/// The unit quaternion `{x, y, z, w}` of the rotation whose matrix has
/// `columns` (an orthonormal, right-handed basis).
fn rotation(columns: [[f64; 3]; 3]) -> [f64; 4] {
    let m = |row: usize, column: usize| columns[column][row];
    let trace = m(0, 0) + m(1, 1) + m(2, 2);
    if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (m(2, 1) - m(1, 2)) / s,
            (m(0, 2) - m(2, 0)) / s,
            (m(1, 0) - m(0, 1)) / s,
            s / 4.0,
        ]
    } else if m(0, 0) > m(1, 1) && m(0, 0) > m(2, 2) {
        let s = (1.0 + m(0, 0) - m(1, 1) - m(2, 2)).sqrt() * 2.0;
        [
            s / 4.0,
            (m(0, 1) + m(1, 0)) / s,
            (m(0, 2) + m(2, 0)) / s,
            (m(2, 1) - m(1, 2)) / s,
        ]
    } else if m(1, 1) > m(2, 2) {
        let s = (1.0 + m(1, 1) - m(0, 0) - m(2, 2)).sqrt() * 2.0;
        [
            (m(0, 1) + m(1, 0)) / s,
            s / 4.0,
            (m(1, 2) + m(2, 1)) / s,
            (m(0, 2) - m(2, 0)) / s,
        ]
    } else {
        let s = (1.0 + m(2, 2) - m(0, 0) - m(1, 1)).sqrt() * 2.0;
        [
            (m(0, 2) + m(2, 0)) / s,
            (m(1, 2) + m(2, 1)) / s,
            s / 4.0,
            (m(1, 0) - m(0, 1)) / s,
        ]
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|axis| a[axis] * b[axis]).sum()
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let length = dot(v, v).sqrt();
    v.map(|part| part / length)
}

/// The damage areas of a map with an area, in placeable order.
fn damage_areas(
    chunks: &[(u64, Vec<u8>)],
    base: usize,
    entities: &[Placed<'_>],
) -> Result<Vec<Json>> {
    let areas = areas(chunks)?;
    let mut out = Vec::new();
    for (number, placed) in entities.iter().enumerate() {
        let Some((stu, root)) = instance(placed, DAMAGE_AREA_DATA) else {
            continue;
        };
        let (Some(found), Some(damage)) = (
            stu.uuid(root + DAMAGE_AREA)
                .and_then(|uuid| areas.get(&uuid)),
            stu.f32(root + DAMAGE),
        ) else {
            continue;
        };
        let boxes = found.only_boxes(&format!("damage area {}", base + number))?;
        let mut area = placeable_entry(base + number, placed);
        area.insert("damage".into(), json!(short(damage)));
        let blocker = stu.u8(root + PLACEMENT_BLOCKER).ok_or_else(|| {
            asset_error(format!(
                "damage area {}: missing placement flag",
                base + number
            ))
        })?;
        area.insert("placement_blocker".into(), json!(blocker != 0));
        area.insert("boxes".into(), json!(boxes));
        out.push(Json::Object(area));
    }
    Ok(out)
}

/// The server-owned placeables of a map that are not on the loading list,
/// in placeable order, each with its definition and its second identifier
/// when it has one (`STU_A3DC6A25` removes the placeables of one: the
/// health packs' `2AB0.01C`), and with its rotation and scale when its
/// definition's model has physics shapes that stop the mover (see the
/// module notes; `models` keeps each definition's shapes).
fn server_placeables(
    install: &Install,
    components: &mut Components,
    models: &mut Models,
    base: usize,
    entities: &[Placed<'_>],
    areas: &HashMap<[u8; 16], Area>,
) -> Result<Vec<Json>> {
    components.load(
        install,
        entities.iter().map(|placed| placed.entity.definition),
    );
    let by_uuid: HashMap<[u8; 16], usize> = entities
        .iter()
        .enumerate()
        .map(|(number, placed)| (placed.entity.uuid(), number))
        .collect();
    let mut out = Vec::new();
    for (number, placed) in entities.iter().enumerate() {
        let entity = &placed.entity;
        if entity.client_id != 0
            || components
                .of(entity.definition)
                .is_some_and(|found| found.contains(&SPAWN) || found.contains(&REQUIRED))
        {
            continue;
        }
        let mut entry = placeable_entry(base + number, placed);
        entry.insert("definition".into(), json!(guid_hex(entity.definition)));
        if entity.second_identifier != 0 {
            entry.insert(
                "second_identifier".into(),
                json!(guid_hex(entity.second_identifier)),
            );
        }
        entry.insert("position".into(), json!(entity.translation.map(short)));
        let found = components.of(entity.definition);
        let receiver = match models.raycast_receivers.entry(entity.definition) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                *entry.insert(raycast_receiver(install, entity.definition)?)
            }
        };
        if receiver != 0 {
            entry.insert("raycast_receiver".into(), json!(guid_hex(receiver)));
        }
        let moving = found.is_some_and(|found| found.contains(&MIRRORED_IDLE_ANIM));
        let posed = found.is_some_and(|found| found.contains(&POSED));
        let state_placed = posed
            || found.is_some_and(|found| STATE_PLACED.iter().any(|class| found.contains(class)));
        // The idle animation poses the animated parts on their bones,
        // where the path (component 98) puts the model when it has one.
        let shapes = placeable_shapes(install, models, entity, moving, posed, state_placed)?;
        if shapes || state_placed {
            entry.insert("rotation".into(), json!(entity.rotation.map(short)));
            entry.insert("scale".into(), json!(entity.scale.map(short)));
            if let Some(look) = props::model_look_override(entity) {
                entry.insert("model_look".into(), json!(guid_hex(look)));
            }
        }
        if found.is_some_and(|found| found.contains(&PATH_FOLLOWER))
            && let Some(path) = follower_path(placed, entities, &by_uuid)
        {
            entry.insert("path".into(), path);
        }
        if let Some(script) = placed_script(&placed.instances) {
            entry.insert("script".into(), script);
        }
        // The area its graphs test bodies against (`STU_73E1C5F0`), named
        // as a spawn room's is. One that isn't boxes only is left out, so
        // the test stays unsupported.
        if let Some(boxes) = instance(placed, TARGET_TAG_DATA)
            .and_then(|(stu, root)| stu.uuid(root + TARGET_AREA))
            .and_then(|area| areas.get(&area))
            .and_then(|area| area.only_boxes("its area").ok())
        {
            entry.insert("boxes".into(), json!(boxes));
        }
        if moving {
            entry.insert("moving".into(), json!(true));
            if let Some((stu, root)) = instance(placed, IDLE_START_DATA) {
                entry.insert(
                    "idle".into(),
                    json!({
                        "start": stu.i32(root + IDLE_START),
                        "rate": stu.f32(root + IDLE_RATE).map(short),
                    }),
                );
            }
        }
        if posed {
            entry.insert("posed".into(), json!(true));
        }
        if state_placed {
            entry.insert("state_placed".into(), json!(true));
            if let Some(track) = crate::objectives::placed_track(placed, base, entities)? {
                entry.insert("track".into(), track);
            }
        }
        let carries = found.is_some_and(|found| {
            found.contains(&PLATFORM) && CARRIED_BY.iter().any(|class| found.contains(class))
        });
        if carries {
            entry.insert(
                "platform".into(),
                json!(short(platform_factor(install, entity.definition)?)),
            );
        }
        out.push(Json::Object(entry));
    }
    Ok(out)
}

/// The definition's receiver GUID, or zero without the component or a
/// receiver reference. Native placement filtering reads this same
/// component-map key and its `m_raycastReceiver` at +16.
pub(crate) fn raycast_receiver(install: &Install, definition: u64) -> Result<u64> {
    let asset = install.stu(definition)?;
    let Some(Stu::Map(entries)) = asset.root().and_then(|root| root.get("m_componentMap")) else {
        return Ok(0);
    };
    let receiver = entries
        .iter()
        .find(|(key, _)| *key == u64::from(RAYCAST_RECEIVER))
        .and_then(|(_, index)| asset.instances.get((*index)?)?.as_ref())
        .and_then(|component| match component.stored(RAYCAST_RECEIVER_GUID) {
            Some(Stu::Guid(receiver)) => Some(*receiver),
            _ => None,
        });
    Ok(receiver.unwrap_or_default())
}

/// The factor of a platform's velocity that the mover standing on it takes
/// (component 77 `STU_FBBC6291` `m_2F528438`; 1 when the definition's
/// component lacks it, as the client takes it, `0x7FF789B6E4E0`).
fn platform_factor(install: &Install, definition: u64) -> Result<f32> {
    let asset = install.stu(definition)?;
    let Some(Stu::Map(entries)) = asset.root().and_then(|root| root.get("m_componentMap")) else {
        return Ok(1.0);
    };
    let factor = entries
        .iter()
        .filter_map(|(_, index)| asset.instances.get((*index)?)?.as_ref())
        .find(|object| object.class == PLATFORM)
        .and_then(|component| match component.stored(PLATFORM_FACTOR) {
            Some(Stu::Float(factor)) => Some(*factor as f32),
            _ => None,
        });
    Ok(factor.unwrap_or(1.0))
}

/// A path follower's path (`0x7FF789AF3BC0`, `0x7FF789AF4210`; see the
/// module notes of `lucy_sim`'s `path_follower`): its instance data's
/// speed, mode, start, pause and turn flag, and its waypoints from the
/// first: each one's cubic to the next (`a`, `b`, `c`, `d`) while it has a
/// next waypoint whose own next exists, and every waypoint's rotation,
/// the last's (the one with no next, or the first one met again) too.
/// None without the instance data or its first waypoint.
fn follower_path(
    placed: &Placed<'_>,
    entities: &[Placed<'_>],
    by_uuid: &HashMap<[u8; 16], usize>,
) -> Option<Json> {
    let (stu, root) = instance(placed, FOLLOWER_DATA)?;
    let path = stu.embedded(root + FOLLOWER_PATH)?;
    let waypoint = |uuid: [u8; 16]| {
        let number = *by_uuid.get(&uuid)?;
        let placed = &entities[number];
        instance(placed, WAYPOINT_DATA).map(|data| (number, placed, data))
    };
    let next = |(stu, root): (StuV1<'_>, usize)| stu.uuid(root + WAYPOINT_NEXT).and_then(waypoint);
    let mut current = waypoint(stu.uuid(path + PATH_START)?)?;
    let mut visited = Vec::new();
    let mut segments = Vec::new();
    let mut rotations = Vec::new();
    if next(current.2).is_some() {
        loop {
            if visited.contains(&current.0) {
                break;
            }
            visited.push(current.0);
            rotations.push(current.1.entity.rotation.map(short));
            let (data, at) = current.2;
            let vector = |k: usize| {
                let at = at + WAYPOINT_CUBIC + 16 * k;
                std::array::from_fn::<f64, 3, _>(|axis| {
                    data.f32(at + 4 * axis).map_or(f64::NAN, short)
                })
            };
            segments.push(json!([vector(0), vector(1), vector(2), vector(3)]));
            let Some(following) = next(current.2) else {
                break;
            };
            current = following;
            if next(current.2).is_none() {
                break;
            }
        }
    }
    rotations.push(current.1.entity.rotation.map(short));
    Some(json!({
        "speed": stu.f32(path + PATH_SPEED).map(short),
        "mode": stu.u32(path + PATH_MODE),
        "offset": stu.f32(path + PATH_OFFSET).map(short),
        "pause": stu.f32(path + PATH_PAUSE).map(short),
        "orient": stu.u8(path + PATH_ORIENT).is_some_and(|flag| flag != 0),
        "segments": segments,
        "rotations": rotations,
    }))
}

/// The server placeable definitions' models (see the module notes), by
/// definition: the shapes (null without any), idle and door animations,
/// and cached receiver GUIDs.
#[derive(Default)]
struct Models {
    shapes: Map<String, Json>,
    queries: Map<String, Json>,
    idle_animations: Map<String, Json>,
    raycast_receivers: HashMap<u64, u64>,
    door_animations: Map<String, Json>,
}

/// Whether a server placeable's definition has static physics shapes that
/// stop the mover, its model's shapes kept in `models` by definition the
/// first time (null when it has none; see the module notes). A `moving`
/// definition's animated shapes name the bone they hang on, and its idle
/// animation goes into the models too ([`idle_animation`]); so do a
/// `posed` one's, with its door animation ([`door_animation`]). A
/// `state_placed` definition without component 39 files category 1 under
/// 0x1000 (game check 2026-11-24, MapMisc: Volskaya's lift `3CD8`).
fn placeable_shapes(
    install: &Install,
    models: &mut Models,
    entity: &crate::map_chunk::Entity<'_>,
    moving: bool,
    posed: bool,
    state_placed: bool,
) -> Result<bool> {
    let definition = entity.definition;
    let look = props::model_look_override(entity);
    let key = match look {
        Some(look) => format!("{}/{}", guid_hex(definition), guid_hex(look)),
        None => guid_hex(definition),
    };
    if let Some(found) = models.shapes.get(&key) {
        return Ok(!found.is_null());
    }
    let queried = props::definition_query_shapes(install, definition, u16::MAX, look)?;
    let Some((model, mut query_parts)) = queried else {
        models.shapes.insert(key, Json::Null);
        return Ok(false);
    };
    // Not modelled for the placeables the server makes: their mover shapes
    // are the static model's.
    query_parts.retain(|part| part.stands != props::Stands::OnceBroken);
    let physical = props::definition_shapes(install, definition, props::MOVER, look)?;
    let parts = physical.map_or_else(Vec::new, |(_, parts)| parts);
    if parts.is_empty() && query_parts.is_empty() {
        models.shapes.insert(key, Json::Null);
        return Ok(false);
    }
    let animated = parts.iter().any(|part| part.category == ANIMATED)
        || query_parts
            .iter()
            .any(|part| part.category == 0 && part.node.is_some());
    let idle = if moving && animated {
        idle_animation(install, definition, model)?
    } else {
        None
    };
    // Junkertown's gates have animated query meshes only: their hulls hang
    // on no node.
    let hangs = |part: &props::ModelPart| part.category == ANIMATED && part.node.is_some();
    let door = if posed && idle.is_none() && (animated || query_parts.iter().any(hangs)) {
        let door = door_animation(install, definition, model)?;
        if door.is_none() {
            eprintln!(
                "door {}: model {} has animated shapes but no open clip; it stays shut",
                guid_hex(definition),
                guid_hex(model)
            );
        }
        door
    } else {
        None
    };
    let skeleton = idle
        .as_ref()
        .or(door.as_ref())
        .map(|(skeleton, _)| skeleton);
    let serialize = |part: &props::ModelPart| {
        let mut json = part_json(part);
        if part.category == 1 && state_placed && !posed {
            json["category"] = json!(ANIMATED);
        }
        let bone = skeleton
            .zip(part.node)
            .and_then(|(skeleton, node)| skeleton.bone(node));
        if let Some(bone) = bone {
            json["bone"] = json!(bone);
        }
        json
    };
    let shapes = parts.iter().map(serialize).collect::<Vec<_>>();
    let queries = query_parts.iter().map(serialize).collect::<Vec<_>>();
    models.queries.insert(key.clone(), Json::from(queries));
    models.shapes.insert(key, Json::from(shapes));
    if let Some((_, animation)) = idle {
        models
            .idle_animations
            .insert(guid_hex(definition), animation);
    } else if let Some((_, animation)) = door {
        models
            .door_animations
            .insert(guid_hex(definition), animation);
    }
    Ok(true)
}

/// A spawn door's animation (a definition with component 39 whose model
/// has animated shapes): its model's skeleton and the keys of the clips
/// its embedded animation game data plays for the open and the close
/// alias ([`DOOR_ALIASES`]: the alias selector's node for the alias, its
/// leaf's record, the record's clip); none without an open clip. The close
/// alias's leaf may name no record (Gibraltar's `26B2`): that door is only
/// ever put back to its rest pose, shut.
fn door_animation(
    install: &Install,
    definition: u64,
    model: u64,
) -> Result<Option<(Skeleton, Json)>> {
    let asset = install.stu(definition)?;
    let Some(data) = asset
        .instances
        .iter()
        .flatten()
        .find(|o| o.class == GAME_DATA)
    else {
        return Ok(None);
    };
    let list = |object: &lucy_stu::Object, hash| match field(object, hash) {
        Some(Stu::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let index = |value: &Stu| match value {
        Stu::Int(value) => usize::try_from(*value).ok(),
        Stu::UInt(value) => usize::try_from(*value).ok(),
        _ => None,
    };
    let nodes = list(data, NODES);
    let records = list(data, RECORDS);
    let clip = |alias: u64| -> Option<u64> {
        let selector = asset
            .resolve(nodes.first()?)
            .filter(|o| o.class == ALIAS_SELECTOR)?;
        let slot = list(selector, SELECTOR_ALIASES).iter().position(|item| {
            asset.resolve(item).and_then(|o| field(o, ALIAS_GUID)) == Some(&Stu::UInt(alias))
        })?;
        let node = index(list(selector, SELECTOR_NODES).get(slot)?)?;
        let leaf = asset
            .resolve(nodes.get(node)?)
            .filter(|o| o.class == LEAF)?;
        let record = asset.resolve(records.get(index(field(leaf, LEAF_RECORD)?)?)?)?;
        match field(record, RECORD_CLIP)? {
            Stu::UInt(clip) | Stu::Guid(clip) => Some(*clip),
            _ => None,
        }
    };
    let Some(open) = clip(DOOR_ALIASES[0]) else {
        return Ok(None);
    };
    let close = clip(DOOR_ALIASES[1]);
    let Some(skeleton) = Skeleton::read(&install.raw(model)?)
        .map_err(|reason| asset_error(format!("{}: {reason}", guid_hex(model))))?
    else {
        return Ok(None);
    };
    let read = |clip: u64| -> Result<animation::Animation> {
        animation::read(&install.raw(clip)?)
            .map_err(|reason| asset_error(format!("{}: {reason}", guid_hex(clip))))
    };
    let close = close.map(read).transpose()?;
    let json = bot_animation::door_rig(&skeleton, &read(open)?, close.as_ref());
    Ok(Some((skeleton, json)))
}

/// A definition's idle animation (its `STUMirroredIdleAnimComponent`): the
/// model's skeleton and the idle clip's keys ([`bot_animation::idle_rig`]),
/// with the loop's length in the client's 30 fps frames (the component's
/// embedded `STUAnimGameData_Animation` `m_8E7A6FDE`); none when the
/// definition, its clip or its model's skeleton lacks a part.
fn idle_animation(
    install: &Install,
    definition: u64,
    model: u64,
) -> Result<Option<(Skeleton, Json)>> {
    let asset = install.stu(definition)?;
    let Some(Stu::Map(entries)) = asset.root().and_then(|root| root.get("m_componentMap")) else {
        return Ok(None);
    };
    let Some(component) = entries
        .iter()
        .filter_map(|(_, index)| asset.instances.get((*index)?)?.as_ref())
        .find(|object| object.class == MIRRORED_IDLE_ANIM)
    else {
        return Ok(None);
    };
    let frames = component
        .stored(IDLE_GAME_DATA)
        .and_then(|data| asset.resolve(data))
        .and_then(|data| match data.stored(IDLE_FRAMES) {
            Some(Stu::UInt(frames)) => Some(*frames),
            _ => None,
        });
    let (Some(Stu::Guid(clip)), Some(frames)) = (component.stored(IDLE_ANIMATION), frames) else {
        return Ok(None);
    };
    let Some(skeleton) = Skeleton::read(&install.raw(model)?)
        .map_err(|reason| asset_error(format!("{}: {reason}", guid_hex(model))))?
    else {
        return Ok(None);
    };
    let animation = animation::read(&install.raw(*clip)?)
        .map_err(|reason| asset_error(format!("{}: {reason}", guid_hex(*clip))))?;
    let mut json = bot_animation::idle_rig(&skeleton, &animation);
    json["frames"] = json!(frames);
    Ok(Some((skeleton, json)))
}

/// A model part as the server reads it: its shape ([`shape_json`]), the
/// category the client files it under, when it stands (left out: until its
/// breakable zone breaks), and its node with that node's place.
pub(crate) fn part_json(part: &props::ModelPart) -> Json {
    let mut json = shape_json(&part.shape);
    json["category"] = json!(part.category);
    match part.stands {
        props::Stands::UntilBroken => {}
        props::Stands::Always => json["stands"] = json!("always"),
        props::Stands::OnceBroken => json["stands"] = json!("once_broken"),
    }
    if let Some(node) = part.node {
        json["node"] = json!(node);
    }
    if let Some((translation, rotation)) = part.node_place {
        json["node_place"] = json!({
            "translation": translation.map(short),
            "rotation": rotation.map(short),
        });
    }
    json
}

/// One model-space physics shape (`crate::props`), as the server reads it
/// (`lucy_sim` `map_areas`): a mesh's holder mask, vertices, triangles
/// `[corners, wings, mask, surface, material]` and native BVH nodes (hex of
/// their 32-byte records, empty when not kept); a polytope's mask, material,
/// surface flags, centroid, vertices, planes, faces and half edges `[twin,
/// origin, face, next]`; a capsule's and a sphere's mask, material, surface
/// flags and geometry. The caller adds the shape's category.
pub(crate) fn shape_json(shape: &Shape) -> Json {
    let points = |points: &[[f32; 3]]| -> Vec<[f64; 3]> {
        points.iter().map(|point| point.map(short)).collect()
    };
    match shape {
        Shape::Mesh(mask, vertices, records, nodes) => json!({
            "kind": "mesh",
            "mask": mask,
            "vertices": points(vertices),
            "triangles": records
                .iter()
                .map(|(corners, mask, surface, material)| {
                    let mut row = corners.map(i64::from).to_vec();
                    row.extend([i64::from(*mask), i64::from(*surface), i64::from(*material)]);
                    row
                })
                .collect::<Vec<_>>(),
            "nodes": nodes.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
        }),
        Shape::Hull(hull) => json!({
            "kind": "hull",
            "mask": hull.mask,
            "material": hull.material,
            "surface_flags": hull.surface_flags,
            "centroid": hull.centroid.map(short),
            "vertices": points(&hull.points),
            "planes": hull.planes.iter().map(|plane| plane.map(short)).collect::<Vec<_>>(),
            "faces": hull.faces,
            "half_edges": hull
                .half
                .iter()
                .map(|[twin, origin, face, next]| [i64::from(*twin as i8), i64::from(*origin), i64::from(*face), i64::from(*next)])
                .collect::<Vec<_>>(),
        }),
        Shape::Capsule(mask, material, surface_flags, a, b, radius) => json!({
            "kind": "capsule",
            "mask": mask,
            "material": material,
            "surface_flags": surface_flags,
            "a": a.map(short),
            "b": b.map(short),
            "radius": short(*radius),
        }),
        Shape::Sphere(mask, material, surface_flags, center, radius) => json!({
            "kind": "sphere",
            "mask": mask,
            "material": material,
            "surface_flags": surface_flags,
            "center": center.map(short),
            "radius": short(*radius),
        }),
    }
}

/// The map's entities with target tags that the server's world holds, in
/// placeable order: those on the loading list and the server-owned ones
/// (client id 0); the client-made rest exists only in the clients. Each
/// with its first identifier, its position and rotation and the tags of its instance
/// data and its definition together (each once, instance tags first).
/// [`server_placeables`] loads the definitions first.
fn tagged(components: &Components, base: usize, entities: &[Placed<'_>]) -> Vec<Json> {
    entities
        .iter()
        .enumerate()
        .filter_map(|(number, placed)| {
            let found = components.of(placed.entity.definition);
            let listed =
                found.is_some_and(|found| found.contains(&SPAWN) || found.contains(&REQUIRED));
            if !listed && placed.entity.client_id != 0 {
                return None;
            }
            let mut tags: Vec<u64> = target_tags(&placed.instances);
            for tag in components.tags(placed.entity.definition) {
                if !tags.contains(tag) {
                    tags.push(*tag);
                }
            }
            if tags.is_empty() {
                return None;
            }
            let mut entry = placeable_entry(base + number, placed);
            entry.insert(
                "position".into(),
                json!(placed.entity.translation.map(short)),
            );
            entry.insert("rotation".into(), json!(placed.entity.rotation.map(short)));
            entry.insert(
                "tags".into(),
                json!(
                    tags.into_iter()
                        .map(|tag| guid_hex(guid_of(tag, TARGET_TAG)))
                        .collect::<Vec<_>>()
                ),
            );
            Some(Json::Object(entry))
        })
        .collect()
}

/// UUIDs of the loading-list and server-owned entity placeables. References
/// to other kinds of placeable (or client-only entities) resolve to no
/// entity in the server's scene.
fn entity_references(components: &Components, base: usize, entities: &[Placed<'_>]) -> Vec<Json> {
    entities
        .iter()
        .enumerate()
        .filter_map(|(number, placed)| {
            let listed = components
                .of(placed.entity.definition)
                .is_some_and(|found| found.contains(&SPAWN) || found.contains(&REQUIRED));
            if !listed && placed.entity.client_id != 0 {
                return None;
            }
            let mut entry = placeable_entry(base + number, placed);
            entry.insert(
                "uuid".into(),
                json!(format!(
                    "{:032x}",
                    u128::from_be_bytes(placed.entity.uuid())
                )),
            );
            Some(Json::Object(entry))
        })
        .collect()
}

/// A placeable's flat index and, when it has one, its first identifier.
fn placeable_entry(flat: usize, placed: &Placed<'_>) -> Map<String, Json> {
    let mut entry = Map::from_iter([("placeable".into(), json!(flat))]);
    if placed.entity.identifier != 0 {
        entry.insert(
            "identifier".into(),
            json!(guid_hex(placed.entity.identifier)),
        );
    }
    entry
}

/// The spawn rooms of a map, in placeable order.
fn spawn_rooms(chunks: &[(u64, Vec<u8>)]) -> Result<Vec<Json>> {
    let (base, entities) = read_map(chunks)?;
    let areas = areas(chunks)?;
    let mut rooms = Vec::new();
    for (number, placed) in entities.iter().enumerate() {
        let graphs = graph_vars(&placed.instances);
        let Some(vars) = graphs.get(&SPAWN_ROOM_GRAPH) else {
            continue;
        };
        let flat = base + number;
        // A room the placeable gives no team gets one from the mode
        // (`0724` parameter `0473`, the PvP mode graphs).
        let team = vars.team(ROOM_TEAM)?.filter(|team| *team >= 0);
        let area = instance(placed, TARGET_TAG_DATA)
            .and_then(|(stu, root)| stu.uuid(root + TARGET_AREA))
            .filter(|uuid| *uuid != [0; 16])
            .ok_or_else(|| asset_error(format!("spawn room {flat} names no area")))?;
        let boxes = areas
            .get(&area)
            .ok_or_else(|| asset_error(format!("spawn room {flat} names a missing area")))?
            .only_boxes(&format!("spawn room {flat}"))?;
        let tags: Vec<String> = target_tags(&placed.instances)
            .into_iter()
            .map(|tag| guid_hex(guid_of(name_index(tag), TARGET_TAG)))
            .collect();
        rooms.push(json!({
            "placeable": flat,
            "team": team,
            "tags": tags,
            "boxes": boxes,
        }));
    }
    Ok(rooms)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 12 triangles of a box turned `turn` radians about y.
    fn turned_box(centre: [f64; 3], half: [f64; 3], turn: f64) -> Vec<[[f32; 3]; 3]> {
        let (sin, cos) = turn.sin_cos();
        let corner = |signs: [f64; 3]| -> [f32; 3] {
            let [x, y, z] = std::array::from_fn(|axis| signs[axis] * half[axis]);
            [
                (centre[0] + cos * x + sin * z) as f32,
                (centre[1] + y) as f32,
                (centre[2] - sin * x + cos * z) as f32,
            ]
        };
        let mut triangles = Vec::new();
        for axis in 0..3 {
            for side in [-1.0, 1.0] {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let at = |a: f64, b: f64| {
                    let mut signs = [0.0; 3];
                    signs[axis] = side;
                    signs[u] = a;
                    signs[v] = b;
                    corner(signs)
                };
                triangles.push([at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0)]);
                triangles.push([at(-1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)]);
            }
        }
        triangles
    }

    fn numbers(value: &Json) -> Vec<f64> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|number| number.as_f64().unwrap())
            .collect()
    }

    /// A slab turned 30° about y (as Gibraltar's are turned 45°) comes back
    /// as its centre, its half extents along its own axes and the quarter
    /// turn's quaternion.
    #[test]
    fn a_kill_volume_is_the_box_its_triangles_make() {
        let slab = box_of(&turned_box(
            [100.0, -15.0, 50.0],
            [40.0, 2.0, 20.0],
            30f64.to_radians(),
        ))
        .unwrap();
        let close = |found: Vec<f64>, wanted: [f64; 3]| {
            found
                .iter()
                .zip(wanted)
                .all(|(found, wanted)| (found - wanted).abs() < 1e-4)
        };
        assert!(
            close(numbers(&slab["centre"]), [100.0, -15.0, 50.0]),
            "{slab}"
        );
        assert!(close(numbers(&slab["half"]), [40.0, 2.0, 20.0]), "{slab}");
        let rotation = numbers(&slab["rotation"]);
        let half_turn = 15f64.to_radians();
        assert!(
            close(rotation[..3].to_vec(), [0.0, half_turn.sin(), 0.0]),
            "{slab}"
        );
        assert!((rotation[3] - half_turn.cos()).abs() < 1e-4, "{slab}");
    }

    /// Triangles that make no box are refused, not guessed at.
    #[test]
    fn a_kill_volume_that_is_not_a_box_is_refused() {
        let mut slab = turned_box([0.0; 3], [1.0, 1.0, 1.0], 0.0);
        slab.pop();
        assert!(box_of(&slab).is_err());
    }

    /// The Range's spawn door `230A` (model `1338`: bones 0, 0x0D, 0x36)
    /// opens with clip `018F` and closes with `01B9` (its embedded alias
    /// selector), and its two hulls hang on the slab 0x0D and the lintel
    /// 0x36.
    #[test]
    #[ignore = "requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
    fn a_spawn_door_plays_its_open_and_close_clips() {
        let install = Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
        let (skeleton, rig) =
            door_animation(&install, 0x0400_0000_0000_230A, 0x0D00_0000_0000_1338)
                .unwrap()
                .unwrap();
        assert_eq!(skeleton.ids, [0, 0x0D, 0x36]);
        let (open, close) = (&rig["open"], &rig["close"]);
        assert_eq!(open["frames"], 61);
        assert_eq!(close["frames"], 60);
        // The slab sinks 12.6 m as the door opens and starts there to close.
        let slab = |clip: &Json, key: usize| {
            clip["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|track| track["bone"] == 1)
                .unwrap()["positions"][key][2]
                .as_f64()
                .unwrap()
        };
        assert_eq!(slab(open, 0), 0.0);
        assert!((slab(close, 0) + 12.642525).abs() < 1e-5);
        let mut models = Models::default();
        let range_entities = install.raw(0x0DD0_000B_0000_0688).unwrap();
        let range_entities = crate::map_chunk::entities(&range_entities).unwrap();
        let door = range_entities
            .iter()
            .find(|entity| entity.definition == 0x0400_0000_0000_230A)
            .expect("the Range has its spawn door");
        assert!(placeable_shapes(&install, &mut models, door, false, true, true).unwrap());
        let bones: Vec<i64> = models.shapes["0x040000000000230A"]
            .as_array()
            .unwrap()
            .iter()
            .map(|shape| shape["bone"].as_i64().unwrap())
            .collect();
        assert_eq!(bones, [2, 1]);
    }

    /// Gibraltar's `26B2` names no close clip: it still opens.
    #[test]
    #[ignore = "requires an Overwatch 1.74 install (LUCY_GAME_DIR)"]
    fn a_door_without_a_close_clip_still_opens() {
        let install = Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
        let door = 0x0400_0000_0000_26B2;
        let (model, _) = props::definition_query_shapes(&install, door, u16::MAX, None)
            .unwrap()
            .unwrap();
        let (_, rig) = door_animation(&install, door, model).unwrap().unwrap();
        assert!(!rig["open"]["tracks"].as_array().unwrap().is_empty());
        assert!(rig["close"].is_null());
    }
}
