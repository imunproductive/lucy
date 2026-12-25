//! Where a map's spawn rooms are and where its bodies die of the
//! environment.
//!
//! Spawn rooms (`game_map_areas_174.json`, the `lucy-assets` derivation
//! `game_map_areas`): each room is a map entity running graph `0D62` with
//! the boxes of the area it names. The mode graph sends each room game
//! message `0724` with three flags; the Practice Range's `13C0` sets all
//! three. The room passes them in `0723` to its team's heroes inside, and
//! the heroes' mode body graph `0C8E` (server-only states) acts on them:
//! - `03D4` (v9014): status `STU_9028E035` type 0 and stack #8271e. Strong
//!   guess: type 0 is invulnerable (game-rules.md 21: "players there are
//!   invulnerable").
//! - `03D5` (v420): `ModifyHealth` of 400 a second with the room as
//!   instigator (game-rules.md 21: 400 HP/s).
//! - `03D3` (v8419, `m_allowHeroSelect`): game message `068A` to the
//!   owner. Hero select itself is gated in the client: H opens it only
//!   while the player entity's component 74 field 6 is set
//!   (`STU_E4C6AAB4`, "You must be in a spawn room to change heroes";
//!   ow1-preservation, `docs/notes/related-projects.md`), and that field is
//!   the server's.
//!
//! The rooms of the other team hurt intruders (`0B7B`, 0C8E st45: 400 a
//! second).
//!
//! The server runs the rooms' `0D62` with the other server placeables
//! (`crate::placed_script`) and hands their `0723` and `0B7B` to the
//! bodies, which run `0C8E` (`crate::body_script::ModeBody`): its status
//! makes the body invulnerable (`vm/statuses.rs`), its `ModifyHealth` heals
//! with the room as instigator (`crate::combat::Combat::modify_health`).
//! The mode graphs that send the rooms `0724` don't run on the server;
//! [`room_holds`] sends it in their place (docs/dev/loose-ends.md). The
//! hero select flag (component 74 field 6) stays the server's own rule:
//! the body's feet in one of its team's rooms ([`in_spawn_room`]).
//!
//! A room the placeable gives a team belongs to it; a room without one gets
//! its team from the mode (`0724` parameter `0473`). Assumption for those:
//! a room belongs to the teams whose current spawn point (the match flow's
//! choice) stands in it.
//!
//! Environmental death, in this order of evidence. Every rule tests the
//! centre of the body's collision capsule (its middle between the lowest and
//! highest points, from the body's mover data and stance: 1.25 m above the
//! feet of a standing 2.0 m hero with a 0.5 m pogo), not its feet: the user
//! saw retail test the body's centre.
//! - Damage areas (`game_map_areas` `damage_areas`: entities with
//!   `STUECDamageAreaInstanceData`, definition `0109`) on the maps that have
//!   them (Ilios, Nepal, Lijiang Tower, Oasis, Eichenwalde, Volskaya, Busan,
//!   Horizon, Junkertown, Blizzard World, Rialto, Castillo, Black Forest,
//!   Necropolis, Petra, ...: see `docs/notes/behavior.md`). Their damage
//!   (`m_B81F7395`) is 100 on most, 9000 on Busan, 9999 on Petra, 0 on a few.
//!   Retail kills any hero at once in the Ilios well or a Lijiang pit, and
//!   those areas have 100, so 100 can't be 100 health a second (a 600 HP
//!   hero would live 6 s): strong guess, the damage is a share of the body's
//!   health in percent, so 100 and more kill at once ([`LETHAL_DAMAGE`]), as
//!   the 9000 and 9999 do whatever it means. A living body whose centre is in
//!   a lethal area of the mode dies. The areas of damage 0 are left out
//!   (assumption: off unless a graph turns them on; no graph does here).
//! - Kill volumes (`game_map_areas` `kill_volumes`): the boxes of the map's
//!   collision that only query category 0x02 meets (`lucy_assets`'
//!   `map_areas` notes), nearly all 4 m thick slabs under a map's drops; 73
//!   of the 95 map records with a header have them, Watchpoint: Gibraltar,
//!   Dorado and Route 66 among the maps without damage areas. Strong guess:
//!   a body that falls off the map dies where it enters one. The slabs are
//!   the only shapes of their own under those drops, a few metres below the
//!   lowest floor (`docs/notes/behavior.md` has the table), and retail
//!   kills there well before the map's lowest triangle (seen in the game).
//!   Not read in the client: which query category 0x02 is. A living body
//!   whose centre is in one dies.
//! - The catch floor, on a map with neither damage areas nor kill volumes.
//!   The Practice Range has none, and its collision has no other volume of
//!   its own. What it has under the playable area are invisible floors of
//!   the world's player clip (triangles with mask [`WORLD_CLIP`], which only
//!   the team proxies 0x08 and 0x10 and category 0x02 meet): a pit floor at
//!   -11 m and the world's bottom at -19.8 m, while the lowest floor a
//!   player walks on is about -5.25 m. Strong guess: such a catch floor is
//!   where retail's environment kills, so a living body that lands on the
//!   highest catch floor dies ([`kill_height`]). The movers stand on the
//!   clip, so the centre never goes below the floor: the body dies when its
//!   centre is no higher above the floor than its centre is above its feet
//!   ([`caught`]). A catch floor is a level, walkable clip triangle of at
//!   least [`CATCH_AREA`] below every spawn point.
//!
//! Not a rule of the game: a safety net. A living body whose centre is
//! [`FALL_LIMIT`] below the map's lowest collision triangle dies, and the
//! server logs a warning with the map and the position, as the map's data
//! then lacks the volume that kills there. The mover stops a falling body
//! 100 m below that triangle (`ABYSS`, `Mover._place` in upstream
//! leafall903/ORPHEUS `mover.py`), so without the net it would stand alive
//! on nothing. The maps the rules above miss (Hollywood, Temple of Anubis,
//! Ecopoint: Antarctica, the menu maps) are closed or never played.
//!
//! Server placeables (`game_map_areas` `server_placeables`): the map's
//! server-owned placeables that are not on the loading list (spawn door
//! barriers, doorway frames, team walls, spawn doors, objective models and
//! other scenery). The client makes a server-owned placeable only when the
//! server creates it, so the scene creates them from the map after the
//! player and the mode. Their scripts (each one's definition, position and
//! statescript instance data, [`PlacedScript`]) run on the server in
//! `crate::placed_script`.
//!
//! Placeable bodies ([`PlaceableBody`]): the client builds the static
//! physics shapes of every server placeable's model when the server
//! creates it, as it builds a client-made prop's, so they stop his mover
//! (and his shots) though the movement cache, which holds the client-made
//! props only, leaves them out. The server puts them in the movers' world
//! as switched groups (`lucy_physics` `ContactWorld::with_switched`),
//! on while the placeable stands (until a script or the mode removes it).
//! Where the client puts each shape (game checks 2026-11-22, the client's
//! physics world on the Practice Range and Hanamura, refs `MapEntities.md`
//! "MapCollision") depends on what poses the model ([`ModelPose`]):
//! - nothing: every shape at the placeable's place times its scale (the
//!   Range's Training Partner console `3963`, one 0x80 mesh, its box within
//!   0.01 m of the client's; Hanamura's `0428`);
//! - an animation component (component 39, `STU_496257B5`; the spawn doors
//!   of graph `0D32`, the Range's `1793` and `230A`, Hanamura's `292C`,
//!   `292B`, `25D7`): component 39 brings component 28, whose movement
//!   state gives the entity's transform; a create without one leaves the
//!   whole model at the world origin, unscaled. The server's create carries
//!   the map's place as that state ([`StatePlace`]: the position on the
//!   1/1024 m grid, the turn as three 16-bit angles), and the shapes stand
//!   there; its animated parts follow the door's clip ([`DoorBody`]);
//! - a movement state alone (component 28 from `STU_E272A026` or
//!   `STU_6235CCE1`, component 34: Volskaya's lift `3CD8`): the same
//!   placement path ([`StatePlace`]), unscaled;
//!
//! Collision-bearing `0D32` doors temporarily receive that state only
//! when the selected runner runs the mode's own graph. Otherwise their
//! root stays at the identity. Every part, including fixed frames, is a
//! kinematic shape so this startup choice updates the same contact and
//! ray worlds already shared with scripts and movers.
//!
//! - an idle animation (`STUMirroredIdleAnimComponent`): the static parts
//!   (category 1 or 0x80) at the placeable's place (Hanamura's `13C7`), the
//!   animated ones (category 0x1000) where the animation puts their bones:
//!   Hanamura's cars `03B6` and `03B7` stand 0.35 m off their bind pose
//!   and bob by centimetres, its truck `03B4` holds another pose. The
//!   server poses them as the client does each tick
//!   ([`crate::idle_animation`]; moving shapes, `lucy_physics`
//!   `ContactWorld::place`);
//! - a path (component 98, `STU_66A032BC`: the Range's platforms `0516`,
//!   Volskaya's and Route 66's flying platforms, Rialto's boats): the whole
//!   model, every shape, where the path puts the placeable at the path
//!   clock ([`crate::path_follower`]), its animated parts then on their
//!   bones as above.
//!
//! The movers' world poses the moving shapes at each command's view time
//! (`PreparedScene::pose_moving_for`; [`MovingBodies`]). A placeable whose
//! definition has component 77 and any of components 28, 39, 27 or 98 is a
//! platform: a mover standing on one of its shapes rides it, in the frame
//! of the shape's node (`lucy_physics` `Platform`, mover `platform`);
//! [`MovingBodies`] gives the movers the platform's frame a tick earlier
//! for its velocity.
//!
//! The shots meet a standing body's shapes of category 1 or 0x80, the
//! categories the client's world ray asks for, where they stand now
//! (`crate::hitscan::PlaceableRays`); a team wall's, which the client takes
//! for one team's viewers only, they don't.
//!
//! Team walls (placeable bodies running `0FA8`): the server placeables
//! running graph `0FA8` (definitions `1C90`, `1C91`) stand in pairs in the
//! PvP spawn doorways, and their models' meshes stop one team's mover each
//! (masks 0x88, 0x90; `lucy_assets` `map_areas`). `0FA8` turns a wall on
//! for the team in its v1777 (the same team as the mask, in every wall's
//! data) with state 3 (remote 1), which begins on game message `0845`
//! when its entry condition `#10768 == (attacking team != #1777)` holds;
//! before the message, and when the condition fails, state 2 (remote 0)
//! runs. State 2 sets `STU_33A46033`'s `m_D82DB14B`, which takes the
//! model's physics shapes out on every client; state 3 leaves it unset, so
//! the wall stands on every client and its mask decides whom it stops
//! (`0x7FF7898093C0` -> `0x7FF789BB8570`; `m_7E42F868` only sets drawing
//! flags of component 1). The server's mover takes a wall while its placed
//! script runs state 3 and is complete, so that the clients get the same
//! state in its frames ([`team_wall_on`]; `lucy_physics`
//! `ContactWorld::switch`). The mode graphs send `0845` (`0F4A` st60,
//! `0D76` st19); the Rust match flow that stands in for the modes left on
//! it doesn't, so there every wall stays off, on the server as on the
//! clients. Under `0F4A` the walls take it, and st5 reads the
//! attacking team from the mode graph's #10795e
//! (`MapEntityWorld::set_mode_variables`; before that the placed scripts
//! read the mode entity's ruleset values only, the attacking team null,
//! and Anubis's defenders' doorway walls stood all match). Measured on
//! Anubis (Practice vs AI): no wall on in assemble, setup or the round.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs, io,
    path::Path,
    sync::Arc,
};

use lucy_content::maps::{GameMap, ObjectiveKind, SpawnChoice};
use lucy_physics::{
    collision::{
        cache::{HalfEdge, Hull, Mesh, Placement as CachePlacement, Shape, Triangle, bvh_nodes},
        index::SceneTriangle,
        scene::{CollisionScene, SceneError, probe_triangles},
    },
    contact::{
        math::ContactFrame,
        mesh::ContactMesh,
        world::{ContactWorldError, Platform, StaticGeometry, StaticShape, compose, scaled_solid},
    },
    mover::platform::PlatformClock,
};
use lucy_script::{
    expr::EntityTransform,
    graph::{GraphBinding, GraphStore},
    map_tags::{MapTags, TaggedEntity},
    placed::{EntityReferences, EntityVolumes, MapEntityWorld, PlacedEntity, Placement},
    track::{Track, TrackPoint, Tracks},
    wire::{Value as ScriptValue, Variables},
};
use lucy_wire::entity::{Movement, NO_INPUT};
use serde::Deserialize;

use crate::{
    bot_animation::{Transform, multiply, rotate},
    door_animation::{DoorClip, DoorPlay, DoorRig, RawDoorRig},
    idle_animation::{IdleMotion, RawIdleRig},
    objective_data::MapObjectives,
    objectives::{Area, CaptureBox},
    path_follower::{PathFollower, RawPath},
};

/// The file in the runtime `data` folder.
pub const FILE: &str = "game_map_areas_174.json";
/// The mask of the world's player clip: it stops category 0x02 and the team
/// proxies 0x08 and 0x10, and nothing else (no shots, no camera).
pub const WORLD_CLIP: u16 = 0x1a;
/// The least area of a catch floor triangle, m²: the Practice Range's are
/// 161 m² and more, the clip ledges of other maps a few dozen at most.
pub const CATCH_AREA: f64 = 100.0;
/// How close above a catch floor the feet count as on it, m.
const CATCH_MARGIN: f64 = 0.1;
/// How far below the map's lowest collision triangle the safety net kills
/// a body's centre, m (module notes). Not from the game.
pub const FALL_LIMIT: f64 = 20.0;
/// The least damage of a damage area that kills: 100 % of the body's
/// health (see the module notes).
pub const LETHAL_DAMAGE: f64 = 100.0;
/// A ground triangle whose surface has this bit is not ground
/// (`lucy_physics::mover::ground::NOT_GROUND`).
const NOT_GROUND: u16 = 1;
/// The team walls' graph and its state that turns a wall on (see the module
/// notes).
const TEAM_WALL_GRAPH: u32 = 0x0FA8;
const TEAM_WALL_ON: u16 = 3;
/// The spawn doors' graph, its states that play the open and the close
/// animation, and the variables their start times read (see
/// [`crate::door_animation`]).
const DOOR_GRAPH: u32 = 0x0D32;
const DOOR_OPEN: u16 = 0;
const DOOR_CLOSE: u16 = 1;
const DOOR_OPEN_AT_ONCE: u32 = 15857;
const DOOR_CLOSE_AT_ONCE: u32 = 15858;
const DOOR_MOVED: u32 = 699;

/// One spawn room: the team the map gives it, if any, and its area.
#[derive(Clone, Debug, PartialEq)]
pub struct SpawnRoom {
    pub placeable: u32,
    pub team: Option<u8>,
    pub boxes: Vec<CaptureBox>,
}

impl SpawnRoom {
    pub fn contains(&self, position: [f64; 3]) -> bool {
        self.boxes.iter().any(|area| area.contains(position))
    }

    /// The room's entity, as the scene creates it
    /// ([`PlacedScript::entity`]).
    pub fn entity(&self) -> u32 {
        0x8000_0000 | self.placeable
    }
}

/// The areas of the map's entities that have one (`STU_73E1C5F0`,
/// `STU_96F571ED`): the spawn rooms', as their `0D62` asks for its own, the
/// capture points', as the capture area aura's `0F00` asks for its point
/// (`lucy_script` `vm/residency.rs`): each point's boxes where its
/// objective stands ([`Area::of_point`]), and the other server placeables'
/// ([`PlacedScript::boxes`]).
pub struct MapVolumes {
    rooms: Arc<[SpawnRoom]>,
    points: Vec<(u32, Area)>,
    /// The server placeables with an area.
    placed: Vec<Arc<PlacedScript>>,
}

impl MapVolumes {
    pub fn new(
        rooms: Arc<[SpawnRoom]>,
        map: &GameMap,
        objectives: &MapObjectives,
        placed: &[Arc<PlacedScript>],
    ) -> Self {
        let points = objectives
            .points
            .iter()
            .map(|point| {
                let at = map
                    .objectives
                    .iter()
                    .find(|objective| objective.placeable == point.placeable)
                    .map_or(point.position, |objective| objective.position);
                (0x8000_0000 | point.placeable, Area::of_point(point, at))
            })
            .collect();
        Self {
            rooms,
            points,
            placed: placed
                .iter()
                .filter(|placed| !placed.boxes.is_empty())
                .map(Arc::clone)
                .collect(),
        }
    }
}

impl EntityVolumes for MapVolumes {
    fn contains(&self, entity: u32, point: [f64; 3]) -> Option<bool> {
        if let Some(room) = self.rooms.iter().find(|room| room.entity() == entity) {
            return Some(room.contains(point));
        }
        self.points
            .iter()
            .find(|(placed, _)| *placed == entity)
            .map(|(_, area)| area.contains(point))
            .or_else(|| {
                let placed = self
                    .placed
                    .iter()
                    .find(|placed| placed.entity() == entity)?;
                Some(placed.boxes.iter().any(|area| area.contains(point)))
            })
    }
}

/// The mode graph's game message to a spawn room (`0724.025`) and its
/// parameters: `03D4` invulnerable, `03D5` heal, `03D3` hero select, `0473`
/// the room's team.
pub const ROOM_MESSAGE: u64 = 0x0240_0000_0000_0724;
const ROOM_INVULNERABLE: u32 = 0x03d4;
const ROOM_HEAL: u32 = 0x03d5;
const ROOM_HERO_SELECT: u32 = 0x03d3;
const ROOM_TEAM: u32 = 0x0473;

/// The mode graph's `0724` for a room it holds (see [`room_holds`]): all
/// three flags on, as every mode graph sends them (`13C0` st9, `0F4A` st23
/// and st90, `0EC2` st97, `0D76`, `0D0B`, `0F60`, `0F73`), and the team it
/// gives the room, if any.
pub fn room_message(team: Option<u8>) -> Variables {
    let mut parameters = Variables::from([
        (ROOM_INVULNERABLE, ScriptValue::Bool(true)),
        (ROOM_HEAL, ScriptValue::Bool(true)),
        (ROOM_HERO_SELECT, ScriptValue::Bool(true)),
    ]);
    if let Some(team) = team {
        parameters.insert(ROOM_TEAM, ScriptValue::Integer(i64::from(team)));
    }
    parameters
}

/// The rooms the mode graph holds its `0724` for now, with the team it
/// gives each (`0473`). Stand-in for the mode graphs, which the server
/// doesn't run (docs/dev/loose-ends.md): a room the map gives a team gets
/// the message with no team (its own `0D62` override names it, as the
/// Practice Range's `13C0` sends it to every entity); a room without one
/// gets the team whose current spawn point (the match flow's `choice`)
/// stands in it, or no team when both teams' do or in a free-for-all; a
/// room that holds no current spawn point gets none (the same rule as
/// [`in_spawn_room`]).
pub fn room_holds(
    rooms: &[SpawnRoom],
    map: &GameMap,
    choice: impl Fn(u8) -> SpawnChoice,
) -> Vec<(u32, Option<u8>)> {
    rooms
        .iter()
        .filter_map(|room| {
            if room.team.is_some() {
                return Some((room.entity(), None));
            }
            let teams: Vec<u8> = (0..2)
                .filter(|&team| {
                    map.spawn_point_in(team, 0, choice(team))
                        .is_some_and(|(at, _)| room.contains(at))
                })
                .collect();
            match teams[..] {
                [] => None,
                [team] if !map.free_for_all => Some((room.entity(), Some(team))),
                _ => Some((room.entity(), None)),
            }
        })
        .collect()
}

/// A damage area of a map (`STUECDamageAreaInstanceData`): its damage and
/// boxes.
#[derive(Clone, Debug, PartialEq)]
pub struct DamageArea {
    pub placeable: u32,
    /// Its first identifier: it exists only in the modes that list it.
    pub identifier: Option<u64>,
    /// `m_B81F7395`: a share of the body's maximum health in percent (see
    /// the module notes).
    pub damage: f64,
    pub boxes: Vec<CaptureBox>,
    /// Native placement-blocker byte, independent of lethal damage.
    pub placement_blocker: bool,
}

impl DamageArea {
    /// Whether it kills what enters it (see the module notes).
    pub fn lethal(&self) -> bool {
        self.damage >= LETHAL_DAMAGE
    }

    pub fn contains(&self, position: [f64; 3]) -> bool {
        self.boxes.iter().any(|area| area.contains(position))
    }
}

/// A server-owned placeable of a map: its flat index and first identifier.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapPlaceable {
    pub placeable: u32,
    pub identifier: Option<u64>,
}

impl MapPlaceable {
    /// Whether the placeable exists in a mode that lists `identifiers`: one
    /// without an identifier exists in every mode.
    pub fn in_mode(&self, identifiers: &BTreeSet<u64>) -> bool {
        self.identifier
            .is_none_or(|identifier| identifiers.contains(&identifier))
    }
}

/// A server placeable's script data: its definition, where the map puts it
/// and its statescript instance data (`lucy_script::placed`).
#[derive(Debug)]
pub struct PlacedScript {
    pub placeable: u32,
    /// The entity definition (`003`).
    pub definition: u64,
    pub position: [f64; 3],
    pub overrides: Vec<GraphBinding>,
    pub extra: Vec<GraphBinding>,
    /// Its definition moves it by an idle animation the client plays (a
    /// `STUMirroredIdleAnimComponent`): the Practice Range's platforms.
    pub moving: bool,
    /// Its second identifier, by which a mode graph removes it
    /// (`STU_A3DC6A25`: Hanamura's health packs carry `2AB0.01C`).
    pub second_identifier: Option<u64>,
    /// Its definition gives it component 28 (`STU_E272A026`,
    /// `STU_6235CCE1`, or component 39): its create carries this place.
    pub state_place: Option<StatePlace>,
    /// The parametric track read by the placeable's own graph.
    pub track: Option<Arc<Track>>,
    /// A collision-bearing `0D32` door whose model is placed only while
    /// the selected runner runs the mode's own graph.
    pub mode_door: bool,
    /// The boxes of the area its target tag data names, none without one:
    /// `0BF9`, on every Assault, Escort and Hybrid map, sends the attackers
    /// outside its area back to their spawn (`05D1`) during setup.
    pub boxes: Vec<CaptureBox>,
}

impl PlacedScript {
    /// The entity the client makes of it: `0x80000000 | flat index`.
    pub fn entity(&self) -> u32 {
        0x8000_0000 | self.placeable
    }

    pub fn placement<'a>(&'a self, references: &'a EntityReferences) -> Placement<'a> {
        Placement {
            entity: self.entity(),
            definition: self.definition,
            position: self.position,
            overrides: &self.overrides,
            extra: &self.extra,
            references,
        }
    }

    /// Where the placeable stands now, as its movement state carries it:
    /// `placed` where its track put it, facing along the track as a payload
    /// or turned as the map turned it ([`Track::facing`]); else the map's
    /// place.
    pub fn state_now(&self, placed: Option<&PlacedEntity>) -> Option<StatePlace> {
        let place = self.state_place?;
        let Some(placed) = placed.filter(|placed| placed.track_distance().is_some()) else {
            return Some(place);
        };
        Some(match placed.facing() {
            Some(facing) => StatePlace::along(placed.position, facing),
            None => StatePlace {
                position: grid(placed.position),
                ..place
            },
        })
    }
}

/// The tracks of `placed`, a map's server placeables in `map`'s mode, by
/// entity: what their graphs run on (`lucy_script::track`). A payload's is
/// its own kind ([`Track::for_payload`]), each checkpoint (a waypoint that
/// is a `Checkpoint` objective of the mode, `2042`) with its order.
pub fn tracks(map: &GameMap, placed: &[Arc<PlacedScript>]) -> Tracks {
    placed
        .iter()
        .filter_map(|placed| {
            let track = placed.track.as_ref()?;
            let payload = map
                .objectives_of(ObjectiveKind::Payload)
                .any(|payload| payload.placeable == placed.placeable);
            let track = if payload {
                Arc::new(track.for_payload(|entity| {
                    map.objectives_of(ObjectiveKind::Checkpoint)
                        .find(|checkpoint| 0x8000_0000 | checkpoint.placeable == entity)
                        .map(|checkpoint| i64::from(checkpoint.order))
                }))
            } else {
                Arc::clone(track)
            };
            Some((placed.entity(), track))
        })
        .collect()
}

/// A position on the 1/1024 m grid of the movement records.
fn grid(position: [f64; 3]) -> [f64; 3] {
    position.map(|axis| (axis * 1024.0).round_ties_even() / 1024.0)
}

/// An angle in radians as a 16-bit word.
fn angle_word(angle: f64) -> i32 {
    let steps = (angle * 32768.0 / std::f64::consts::PI).round() as i64;
    i32::from(steps as u16 as i16)
}

/// Where a placeable with component 28 stands: the map's place as the
/// movement state of its create carries it, the position on the 1/1024 m
/// grid and the turn as three 16-bit angles (see the module notes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatePlace {
    /// Metres, on the grid.
    pub position: [f64; 3],
    /// The turn `Ry(yaw) · Rx(pitch) · Rz(roll)` (refs `Payloads.md`
    /// "ModeGraph5 payload position" §2: yaw 0 along +z, 16384 along +x;
    /// a positive pitch puts the nose down), each angle a 16-bit word.
    pub yaw: i32,
    pub pitch: i32,
    pub roll: i32,
}

impl StatePlace {
    /// The place of a placeable the map puts at `position`, turned by
    /// `rotation` (x, y, z, w).
    pub fn new(position: [f64; 3], rotation: [f32; 4]) -> Self {
        let [x, y, z, w] = rotation.map(f64::from);
        // The turn's matrix entries: forward (column z) and column x's y.
        let forward = [
            2.0 * (x * z + w * y),
            2.0 * (y * z - w * x),
            1.0 - 2.0 * (x * x + y * y),
        ];
        let (right_y, up_y) = (2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z));
        Self {
            roll: angle_word(right_y.atan2(up_y)),
            ..Self::along(position, forward)
        }
    }

    /// The place at `position` facing `forward` (a unit vector), level
    /// across.
    pub fn along(position: [f64; 3], [x, y, z]: [f64; 3]) -> Self {
        Self {
            position: grid(position),
            yaw: angle_word(x.atan2(z)),
            pitch: angle_word((-y).clamp(-1.0, 1.0).asin()),
            roll: 0,
        }
    }

    /// The movement state that puts a placeable here.
    pub fn movement(&self) -> Movement {
        Movement {
            position: self.position,
            yaw: self.yaw,
            euler_pitch: self.pitch,
            euler_roll: self.roll,
            input_frame: Some(NO_INPUT),
            ..Movement::default()
        }
    }

    /// Its frame as the client builds it from the state: each angle word
    /// times 2π/65536 in float (`0x7FF7895AE980`), `Ry · Rx · Rz`.
    pub fn frame(&self) -> ContactFrame {
        let half = |word: i32| f64::from(f32::from(word as u16) * 9.587_38e-5_f32) * 0.5;
        let (yaw, pitch, roll) = (half(self.yaw), half(self.pitch), half(self.roll));
        let turn = multiply(
            multiply(
                [0.0, yaw.sin(), 0.0, yaw.cos()],
                [pitch.sin(), 0.0, 0.0, pitch.cos()],
            ),
            [0.0, 0.0, roll.sin(), roll.cos()],
        );
        ContactFrame {
            translation: self.position.map(|axis| axis as f32),
            rotation: turn.map(|v| v as f32),
        }
    }
}

/// A server placeable whose definition's model has physics shapes that stop
/// the mover (see the module notes): its placeable, where the map puts it,
/// its model's shapes and what keeps it in the movers' world.
#[derive(Debug)]
pub struct PlaceableBody {
    pub placeable: MapPlaceable,
    frame: ContactFrame,
    scale: [f32; 3],
    model: Arc<[ModelShape]>,
    queries: Arc<[ModelShape]>,
    nodes: Arc<[(u32, Option<usize>, ContactFrame)]>,
    /// The definition's `STURayCastReceiverComponent.m_raycastReceiver`
    /// GUID; zero without the component or its receiver reference.
    raycast_receiver: u64,
    /// A team wall (graph `0FA8`): its script turns it on
    /// ([`team_wall_on`]); any other body stands while its placeable does.
    pub team_wall: bool,
    mode_door: bool,
    /// What poses its model on the clients.
    pose: ModelPose,
    /// The path it follows (component 98, [`PathFollower`]): the whole
    /// model goes where the path puts it, its animated parts then on their
    /// bones.
    path: Option<Arc<PathFollower>>,
    track: bool,
    /// The share of its velocity a mover standing on it takes, when it is
    /// a platform the mover rides (component 77 and any of components 28,
    /// 39, 27 or 98; `lucy_physics` `Platform`).
    platform: Option<f32>,
}

/// What poses a placeable's model on the clients, and so its physics
/// (see the module notes).
#[derive(Clone, Debug)]
enum ModelPose {
    /// Nothing but where it stands: the map's place, or a placeable with
    /// component 28's as its create carries it ([`StatePlace`]).
    Placed,
    /// Its idle animation (`STUMirroredIdleAnimComponent`,
    /// [`PlacedScript::moving`]): its animated parts follow the animation
    /// ([`MovingBody`]; none without the definition's idle animation), the
    /// rest stands where the map puts it.
    Idle(Option<IdleMotion>),
    /// A spawn door's animation (component 39 and graph `0D32`): its
    /// animated parts follow the clip its script plays ([`DoorBody`]).
    Door(Option<Arc<DoorRig>>),
}

/// One physics shape of a placeable's model, in model space, with the
/// category the client files it under, the bone of the idle rig it hangs
/// on (when the model has one), and its model node with that node's place
/// in the model (0 and the identity without one).
#[derive(Debug)]
pub(crate) struct ModelShape {
    pub(crate) category: u16,
    pub(crate) stands: Stands,
    bone: Option<usize>,
    pub(crate) node: u32,
    pub(crate) node_place: ContactFrame,
    geometry: ModelGeometry,
}

/// When a shape stands, by the breakable zone of its node (`lucy_assets`
/// `props`).
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stands {
    #[default]
    UntilBroken,
    Always,
    OnceBroken,
}

/// A model shape's geometry; a mesh shared by every placement of the model.
#[derive(Debug)]
enum ModelGeometry {
    Mesh(u16, Arc<Mesh>),
    Solid(Shape),
}

/// The category of a model's animated parts: the client places them where
/// the model's animation puts their bones (see the module notes).
const ANIMATED: u16 = 0x1000;

/// Where the client puts a shape of a placeable's model.
enum ShapePlace {
    /// At this frame times this scale.
    Fixed(ContactFrame, [f32; 3]),
    /// Where the placeable stands now (the map's place, or its path's)
    /// times its scale, moved by its bone's move when it hangs on a bone of
    /// the idle rig ([`MovingBody`]).
    Moving(Option<usize>),
    /// On the door's root, optionally moved by a bone of its rig.
    Door(Option<usize>),
}

impl ModelPose {
    /// Where the client puts `shape` of a model that the map puts at
    /// `frame` times `scale`, on a path or not; `None` for an animated
    /// part of an idle animation the server can't play.
    fn place(
        &self,
        shape: &ModelShape,
        frame: ContactFrame,
        scale: [f32; 3],
        path: bool,
        mode_door: bool,
    ) -> Option<ShapePlace> {
        match self {
            Self::Idle(motion) if shape.category == ANIMATED => motion
                .as_ref()
                .and(shape.bone)
                .map(|bone| ShapePlace::Moving(Some(bone))),
            Self::Door(rig) if mode_door => Some(ShapePlace::Door(
                (shape.category == ANIMATED && rig.is_some())
                    .then_some(shape.bone)
                    .flatten(),
            )),
            Self::Door(_) if shape.category == ANIMATED => {
                shape.bone.map(|bone| ShapePlace::Door(Some(bone)))
            }
            _ if path => Some(ShapePlace::Moving(None)),
            Self::Placed | Self::Idle(_) | Self::Door(_) => Some(ShapePlace::Fixed(frame, scale)),
        }
    }
}

/// The moving shapes of a placeable that follows a path or plays an idle
/// animation: its entity, where the map puts it, its path and animation,
/// and each moving shape's index among its shapes
/// ([`PlaceableBody::shapes`]) with its bone, if any, and its model node.
#[derive(Clone, Debug)]
pub struct MovingBody {
    entity: u32,
    frame: ContactFrame,
    scale: [f32; 3],
    motion: Option<IdleMotion>,
    path: Option<Arc<PathFollower>>,
    parts: Vec<BodyPart>,
    queries: Arc<[ModelShape]>,
    nodes: Arc<[(u32, Option<usize>, ContactFrame)]>,
    /// Server-driven movement records sampled at world time. Kept for
    /// posing at a rider's delayed view time and one tick before it.
    track: Option<Arc<std::sync::Mutex<TrackMotion>>>,
}

/// A bounded history of the exact places sent to clients
/// ([`StatePlace::frame`]).
#[derive(Debug)]
struct TrackMotion {
    places: VecDeque<(f64, ContactFrame)>,
}

impl TrackMotion {
    const CAPACITY: usize = 256;

    fn new(place: ContactFrame) -> Self {
        let mut places = VecDeque::with_capacity(Self::CAPACITY);
        places.push_back((0.0, place));
        Self { places }
    }

    fn record(&mut self, time: f64, place: ContactFrame) {
        if self.places.back().is_some_and(|&(last, _)| last >= time) {
            return;
        }
        if self.places.len() == Self::CAPACITY {
            self.places.pop_front();
        }
        self.places.push_back((time, place));
    }

    /// The place at `time`, between two ticks' a share of the way: the
    /// position along the line, the turn as the normalized blend of the two
    /// (a tick's turn is a fraction of a degree).
    fn at(&self, time: f64) -> ContactFrame {
        let &(mut before, mut place) = self.places.front().expect("the initial place");
        for &(after, next) in self.places.iter().skip(1) {
            if time <= after {
                let share = ((time - before) / (after - before)).clamp(0.0, 1.0) as f32;
                return blend(place, next, share);
            }
            before = after;
            place = next;
        }
        place
    }
}

/// `share` of the way from `from` to `to`.
fn blend(from: ContactFrame, to: ContactFrame, share: f32) -> ContactFrame {
    let translation = std::array::from_fn(|axis| {
        from.translation[axis] + (to.translation[axis] - from.translation[axis]) * share
    });
    if from.rotation == to.rotation {
        return ContactFrame {
            translation,
            rotation: from.rotation,
        };
    }
    let dot: f32 = (0..4).map(|k| from.rotation[k] * to.rotation[k]).sum();
    let toward = share.copysign(dot);
    let turn: [f32; 4] =
        std::array::from_fn(|k| from.rotation[k] * (1.0 - share) + to.rotation[k] * toward);
    let length = turn.iter().map(|part| part * part).sum::<f32>().sqrt();
    ContactFrame {
        translation,
        rotation: turn.map(|part| part / length),
    }
}

impl MovingBody {
    /// Each moving shape's index and frame: the placeable's frame (where
    /// its path puts it at the path clock's `path_time`, or where the map
    /// does), after its bone's move at the idle clock's `idle_time`.
    pub fn frames(&self, idle_time: f32, path_time: f64) -> Vec<(u32, ContactFrame)> {
        self.pose(idle_time, path_time).physical().collect()
    }

    fn pose(&self, idle_time: f32, path_time: f64) -> BodyPose<'_> {
        let moves = self.motion.as_ref().map(|motion| motion.moves(idle_time));
        let (mut translation, mut rotation) = self
            .path
            .as_ref()
            .and_then(|path| path.place(path_time, self.frame.rotation))
            .unwrap_or((self.frame.translation, self.frame.rotation));
        if let Some(track) = &self.track {
            ContactFrame {
                translation,
                rotation,
            } = track
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .at(path_time);
        }
        let base = ContactFrame {
            translation,
            rotation,
        };
        BodyPose::new(
            base,
            self.scale,
            moves,
            &self.parts,
            &self.queries,
            &self.nodes,
        )
    }
}

/// Every part of a mode-controlled door, or only the animated parts of an
/// ungated model: its root, optional rig and each part's optional bone.
#[derive(Clone, Debug)]
pub struct DoorBody {
    frame: ContactFrame,
    rig: Option<Arc<DoorRig>>,
    mode_door: bool,
    parts: Vec<BodyPart>,
    queries: Arc<[ModelShape]>,
    nodes: Arc<[(u32, Option<usize>, ContactFrame)]>,
}

impl DoorBody {
    /// Each part's index and frame while its script plays `play`
    /// ([`door_play`]; none: shut). A gated door without its own mode
    /// runner keeps its whole model at the identity root, as its create
    /// carries no movement state.
    pub fn frames(&self, play: Option<DoorPlay>, place_door: bool) -> Vec<(u32, ContactFrame)> {
        self.pose(play, place_door).physical().collect()
    }

    pub(crate) fn pose(&self, play: Option<DoorPlay>, place_door: bool) -> BodyPose<'_> {
        let moves = self.rig.as_ref().map(|rig| rig.moves(play));
        let frame = if self.mode_door && !place_door {
            ContactFrame::IDENTITY
        } else {
            self.frame
        };
        BodyPose::new(
            frame,
            [1.0; 3],
            moves,
            &self.parts,
            &self.queries,
            &self.nodes,
        )
    }
}

#[derive(Clone, Debug)]
struct BodyPart {
    index: u32,
    bone: Option<usize>,
    node: u32,
}

/// One animation evaluation, shared by mover contacts, native model queries
/// and component-1/model-node frame lookup.
pub struct BodyPose<'a> {
    frame: ContactFrame,
    scale: [f32; 3],
    bones: Vec<(ContactFrame, EntityTransform)>,
    physical: &'a [BodyPart],
    queries: &'a [ModelShape],
    nodes: &'a [(u32, Option<usize>, ContactFrame)],
}

impl<'a> BodyPose<'a> {
    fn new(
        frame: ContactFrame,
        scale: [f32; 3],
        moves: Option<Vec<Transform>>,
        physical: &'a [BodyPart],
        queries: &'a [ModelShape],
        nodes: &'a [(u32, Option<usize>, ContactFrame)],
    ) -> Self {
        let rotation = frame.rotation.map(f64::from);
        let translation = frame.translation.map(f64::from);
        let root = EntityTransform::from_srt(rotation, scale.map(f64::from), translation);
        let bones = moves
            .unwrap_or_default()
            .into_iter()
            .map(|moved| {
                let scaled = std::array::from_fn(|k| moved.translation[k] * f64::from(scale[k]));
                let turned = rotate(rotation, scaled);
                let frame = ContactFrame {
                    translation: std::array::from_fn(|k| (translation[k] + turned[k]) as f32),
                    rotation: multiply(rotation, moved.rotation).map(|v| v as f32),
                };
                let delta = EntityTransform::from_srt(moved.rotation, [1.0; 3], moved.translation);
                (frame, root.then(&delta))
            })
            .collect();
        Self {
            frame,
            scale,
            bones,
            physical,
            queries,
            nodes,
        }
    }

    fn part_frame(&self, bone: Option<usize>) -> ContactFrame {
        bone.and_then(|bone| self.bones.get(bone))
            .map_or(self.frame, |&(frame, _)| frame)
    }

    fn transform(&self, frame: ContactFrame) -> EntityTransform {
        EntityTransform::from_srt(
            frame.rotation.map(f64::from),
            self.scale.map(f64::from),
            frame.translation.map(f64::from),
        )
    }

    pub(crate) fn root(&self) -> EntityTransform {
        self.transform(self.frame)
    }

    pub(crate) fn physical(&self) -> impl Iterator<Item = (u32, ContactFrame)> + '_ {
        self.physical
            .iter()
            .map(|part| (part.index, self.part_frame(part.bone)))
    }

    pub(crate) fn queries(&self) -> impl Iterator<Item = (u32, ContactFrame)> + '_ {
        self.queries.iter().enumerate().map(|(index, shape)| {
            let bone = shape
                .bone
                .filter(|_| shape.category == 0 || shape.category == ANIMATED);
            (index as u32, self.part_frame(bone))
        })
    }

    pub(crate) fn nodes(&self) -> impl Iterator<Item = (u32, EntityTransform)> + '_ {
        self.nodes.iter().map(|&(node, bone, rest)| {
            let posed = bone
                .and_then(|bone| self.bones.get(bone))
                .map_or_else(|| self.root(), |&(_, frame)| frame);
            let rest = EntityTransform::from_srt(
                rest.rotation.map(f64::from),
                [1.0; 3],
                rest.translation.map(f64::from),
            );
            (node, posed.then(&rest))
        })
    }
}

/// The placeables' moving shapes and the clocks the match last posed them
/// at, which the movers ask for their platforms' frames a tick before
/// (`lucy_physics` `PlatformClock`).
#[derive(Debug, Default)]
pub struct MovingBodies {
    bodies: Vec<(usize, MovingBody)>,
    /// The idle and the path clock of the last pose.
    times: std::sync::Mutex<(f32, f64)>,
}

impl MovingBodies {
    /// `bodies`: each moving body by its switched group.
    pub fn new(bodies: Vec<(usize, MovingBody)>) -> Self {
        Self {
            bodies,
            times: std::sync::Mutex::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    /// Keep where the tracks put `placed`'s placeables, as the next movement
    /// packets carry them. Paths and idle animations keep their existing
    /// independent clocks.
    pub fn record_tracks(
        &self,
        placed: &[Arc<PlacedScript>],
        world: Option<&MapEntityWorld>,
        time: f64,
    ) {
        let Some(world) = world else {
            return;
        };
        for (_, body) in &self.bodies {
            if let Some(track) = &body.track
                && let Some(placed) = placed.iter().find(|placed| placed.entity() == body.entity)
                && let Some(place) = placed.state_now(world.entity(body.entity))
            {
                track
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record(time, place.frame());
            }
        }
    }

    /// Tests: the placeable `entity` stands at `place` at `time`.
    #[cfg(test)]
    pub(crate) fn record_place(&self, entity: u32, time: f64, place: StatePlace) {
        let (_, body) = self
            .bodies
            .iter()
            .find(|(_, body)| body.entity == entity)
            .expect("a moving body");
        body.track
            .as_ref()
            .expect("a body on a track")
            .lock()
            .unwrap()
            .record(time, place.frame());
    }

    /// Each body's group and its moving shapes' indexes and frames at the
    /// idle clock's `idle` and the path clock's `path`, which become the
    /// clocks of the poses now.
    pub fn pose(&self, idle: f32, path: f64) -> impl Iterator<Item = (usize, u32, BodyPose<'_>)> {
        *self
            .times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = (idle, path);
        self.bodies
            .iter()
            .map(move |(group, body)| (*group, body.entity, body.pose(idle, path)))
    }
}

impl PlatformClock for MovingBodies {
    /// The platform posed `back` before now on both clocks: its path and
    /// its bones (the client's velocity of a bobbing Range platform has the
    /// bob in it: session `D:/Temp/mm/r2`; with the path alone moving back
    /// the vertical part of the local velocity was 0.1 m/s off).
    fn frame_before(&self, platform: &Platform, back: f32) -> Option<ContactFrame> {
        let (idle, path) = *self
            .times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let body = self
            .bodies
            .iter()
            .map(|(_, body)| body)
            .find(|body| body.entity == platform.entity)?;
        let part = body.parts.iter().find(|part| part.node == platform.node)?;
        let pose = body.pose(idle - back, path - f64::from(back));
        Some(compose(pose.part_frame(part.bone), platform.node_place))
    }
}

impl PlaceableBody {
    /// The entity the client makes of it ([`PlacedScript::entity`]).
    pub fn entity(&self) -> u32 {
        0x8000_0000 | self.placeable.placeable
    }

    /// The definition's receiver GUID, or zero when it has none.
    pub(crate) fn raycast_receiver(&self) -> u64 {
        self.raycast_receiver
    }

    /// Categories in exactly the order of [`Self::shapes`], excluding
    /// model shapes the client does not place.
    pub(crate) fn shape_categories(&self) -> impl Iterator<Item = u16> + '_ {
        self.placed().map(|(shape, _)| shape.category)
    }

    /// Authored query ordinals of exactly the placed mover subset. The two
    /// catalogs retain the same source order, but movement meshes have filtered
    /// and renumbered records, so identity compares their native source records.
    pub(crate) fn shape_query_ordinals(&self) -> impl Iterator<Item = u32> + '_ {
        let mut queries = self.queries.iter().enumerate();
        self.placed().map(move |(shape, _)| {
            let (part, _) = queries
                .find(|(_, query)| shape.same_mover_source(query))
                .expect("a placed mover part retains its authored query source");
            part as u32
        })
    }

    /// Each of its shapes the client places, with where.
    fn placed(&self) -> impl Iterator<Item = (&ModelShape, ShapePlace)> + '_ {
        self.model.iter().filter_map(|shape| {
            let place = self.pose.place(
                shape,
                self.frame,
                self.scale,
                self.path.is_some() || self.track,
                self.mode_door,
            )?;
            Some((shape, place))
        })
    }

    /// Its shapes in the world as the client places them
    /// ([`ModelPose::place`]), each in its frame times its scale as the
    /// movement cache places a prop's (`ContactWorld::from_movement_cache`),
    /// with its triangles for the mover's ground rays as the movement
    /// cache's triangle index keeps a prop's (`StaticShape::with_ground`):
    /// the client's ray meets them, so a mover stands on the face under
    /// its centre, not on what the disc's sweep catches beside it (the
    /// Training Partner console's top, refs `MapEntities.md`
    /// "RangeConsole"). A shape on a path or an animated part of an idle
    /// animation is a moving shape, at the placeable's frame until the
    /// match poses it ([`Self::moving`]). A platform's shapes name it
    /// ([`Platform`]: the entity, the shape's node, that node's place
    /// scaled as the shape).
    pub fn shapes(&self) -> Result<Vec<StaticShape>, ContactWorldError> {
        self.build_shapes(|shape, scale, index| Ok((shape.native(scale)?, index)))
    }

    /// Build existing mover slots directly from the registry's full native
    /// geometry. Ground/platform data still comes from the old mover source.
    pub(crate) fn shapes_with_queries(
        &self,
        queries: &[crate::hitscan::ModelQueryPart],
    ) -> Result<Vec<StaticShape>, ContactWorldError> {
        if self.team_wall {
            return self.shapes();
        }
        let mut ordinals = self.shape_query_ordinals();
        self.build_shapes(|_, _, _| {
            let part = ordinals
                .next()
                .expect("one source ordinal per placed mover");
            let query = &queries[part as usize];
            Ok((query.native.as_ref().clone(), part))
        })
    }

    fn build_shapes(
        &self,
        mut native: impl FnMut(
            &ModelShape,
            [f32; 3],
            u32,
        ) -> Result<(StaticGeometry, u32), ContactWorldError>,
    ) -> Result<Vec<StaticShape>, ContactWorldError> {
        self.placed()
            .enumerate()
            .map(|(index, (shape, place))| {
                let (frame, scale) = match place {
                    ShapePlace::Fixed(frame, scale) => (frame, scale),
                    ShapePlace::Moving(_) | ShapePlace::Door(_) => (self.frame, self.scale),
                };
                let (geometry, part) = native(shape, scale, index as u32)?;
                let placed = shape.placed(geometry, frame, scale, part)?;
                let placed = match self.platform {
                    Some(factor) => placed.on_platform(Platform {
                        entity: self.entity(),
                        node: shape.node,
                        node_place: ContactFrame {
                            translation: std::array::from_fn(|k| {
                                shape.node_place.translation[k] * scale[k]
                            }),
                            rotation: shape.node_place.rotation,
                        },
                        factor,
                    }),
                    None => placed,
                };
                Ok(match place {
                    ShapePlace::Fixed(..) => placed,
                    ShapePlace::Moving(_) | ShapePlace::Door(_) => placed.moving(),
                })
            })
            .collect()
    }

    /// Its moving shapes, when it has any.
    pub fn moving(&self) -> Option<MovingBody> {
        let parts: Vec<BodyPart> = self
            .placed()
            .zip(0..)
            .filter_map(|((shape, place), index)| match place {
                ShapePlace::Moving(bone) => Some(BodyPart {
                    index,
                    bone,
                    node: shape.node,
                }),
                ShapePlace::Fixed(..) | ShapePlace::Door(_) => None,
            })
            .collect();
        let motion = match &self.pose {
            ModelPose::Idle(motion) => motion.clone(),
            ModelPose::Placed | ModelPose::Door(_) => None,
        };
        (!parts.is_empty()
            || (self.path.is_some() || self.track || motion.is_some()) && !self.queries.is_empty())
        .then(|| MovingBody {
            entity: self.entity(),
            frame: self.frame,
            scale: self.scale,
            queries: Arc::clone(&self.queries),
            nodes: Arc::clone(&self.nodes),
            motion,
            path: self.path.clone(),
            track: self
                .track
                .then(|| Arc::new(std::sync::Mutex::new(TrackMotion::new(self.frame)))),
            parts,
        })
    }

    /// Its door parts, including fixed parts whose root the mode runner gates.
    pub fn door(&self) -> Option<DoorBody> {
        let ModelPose::Door(rig) = &self.pose else {
            return None;
        };
        let parts: Vec<BodyPart> = self
            .placed()
            .zip(0..)
            .filter_map(|((shape, place), index)| match place {
                ShapePlace::Door(bone) => Some(BodyPart {
                    index,
                    bone,
                    node: shape.node,
                }),
                _ => None,
            })
            .collect();
        let rig = rig
            .as_ref()
            .filter(|_| {
                parts.iter().any(|part| part.bone.is_some())
                    || self.queries.iter().any(|shape| shape.bone.is_some())
            })
            .cloned();
        (!parts.is_empty() || !self.queries.is_empty()).then_some(DoorBody {
            frame: self.frame,
            queries: Arc::clone(&self.queries),
            nodes: Arc::clone(&self.nodes),
            rig,
            mode_door: self.mode_door,
            parts,
        })
    }

    /// Its fixed shapes of the selected physics category, placed as
    /// [`Self::shapes`] and as the ray cache places a prop's. `None` when
    /// it has none, and for a team wall,
    /// which the client takes for one team's viewers only (see the module
    /// notes).
    pub fn ray_scene(&self, category: u16) -> Result<Option<CollisionScene>, SceneError> {
        if self.team_wall {
            return Ok(None);
        }
        let mut place = None;
        let model: Vec<Shape> = self
            .placed()
            .filter(|(shape, _)| shape.category & category != 0)
            .filter_map(|(shape, at)| match at {
                ShapePlace::Fixed(frame, scale) => {
                    place = Some((frame, scale));
                    Some(shape.cache_shape())
                }
                ShapePlace::Moving(_) | ShapePlace::Door(_) => None,
            })
            .collect();
        let Some((frame, scale)) = place else {
            return Ok(None);
        };
        let placement = CachePlacement {
            model: 0,
            group: 0,
            translation: frame.translation,
            scale,
            rotation: frame.rotation,
        };
        CollisionScene::placed_model(&model, placement).map(Some)
    }

    /// Its moving shapes as the rays meet them
    /// (`crate::hitscan::PlaceableRays`): each one's index among its shapes
    /// ([`Self::shapes`]), category and geometry in that moving shape's
    /// frame (scaled by the placeable's scale; the movers' world gives the
    /// frame). None for a team wall.
    pub fn moving_ray_parts(&self) -> Result<Vec<(u32, u16, CollisionScene)>, SceneError> {
        if self.team_wall {
            return Ok(Vec::new());
        }
        let placement = CachePlacement {
            model: 0,
            group: 0,
            translation: [0.0; 3],
            scale: self.scale,
            rotation: ContactFrame::IDENTITY.rotation,
        };
        self.placed()
            .zip(0..)
            .filter(|((_, place), _)| matches!(place, ShapePlace::Moving(_) | ShapePlace::Door(_)))
            .map(|((shape, _), index)| {
                let scene = CollisionScene::placed_model(&[shape.cache_shape()], placement)?;
                Ok((index, shape.category, scene))
            })
            .collect()
    }

    /// The native model-query pieces, preserving their untriangulated
    /// geometry for placement/ground queries as well as the legacy ray index.
    pub(crate) fn query_parts(
        &self,
        group: usize,
    ) -> io::Result<Vec<crate::hitscan::ModelQueryPart>> {
        if self.team_wall {
            return Ok(Vec::new());
        }
        self.queries
            .iter()
            .enumerate()
            .map(|(index, shape)| {
                shape.query_part(group, self.entity(), index as u32, self.frame, self.scale)
            })
            .collect()
    }

    /// The model's parts as [`Self::query_parts`] numbers them.
    pub(crate) fn query_shapes(&self) -> &[ModelShape] {
        &self.queries
    }

    pub(crate) fn root_pose(&self) -> BodyPose<'_> {
        BodyPose::new(
            self.frame,
            self.scale,
            None,
            &[],
            &self.queries,
            &self.nodes,
        )
    }

    pub(crate) fn part_nodes(&self) -> impl Iterator<Item = u32> + '_ {
        self.placed().map(|(shape, _)| shape.node)
    }
}

impl ModelShape {
    /// The shape, `geometry` as it stands at `frame` times `scale`, for the
    /// movers' world: part `part` of its model, with its triangles for the
    /// mover's ground rays.
    pub(crate) fn placed(
        &self,
        geometry: StaticGeometry,
        frame: ContactFrame,
        scale: [f32; 3],
        part: u32,
    ) -> Result<StaticShape, ContactWorldError> {
        let ground = probe_triangles(&self.cache_shape(), scale)
            .map_err(|_| ContactWorldError::InvalidGeometry)?;
        StaticShape::new(geometry, Some(frame), 0)?
            .with_properties(self.properties().unwrap_or(0))
            .with_body_category(self.category)
            .with_scene_order(part)
            .with_ground(ground)
    }

    fn same_mover_source(&self, other: &Self) -> bool {
        if self.category != other.category
            || self.bone != other.bone
            || self.node != other.node
            || self.node_place != other.node_place
        {
            return false;
        }
        match (&self.geometry, &other.geometry) {
            (ModelGeometry::Solid(a), ModelGeometry::Solid(b)) => a == b,
            (ModelGeometry::Mesh(mask_a, a), ModelGeometry::Mesh(mask_b, b)) => {
                if mask_a != mask_b {
                    return false;
                }
                let mut actual = b.triangles.iter().filter(|face| face.mask & 0x18 != 0);
                for expected in &a.triangles {
                    let Some(face) = actual.next() else {
                        return false;
                    };
                    if expected.mask != face.mask || expected.surface != face.surface {
                        return false;
                    }
                    for (left, right) in expected
                        .corners
                        .into_iter()
                        .zip(face.corners)
                        .chain(expected.wings.into_iter().zip(face.wings))
                    {
                        let point = |mesh: &Mesh, index: i32| {
                            (index >= 0).then(|| mesh.vertices[index as usize].map(f32::to_bits))
                        };
                        if point(a, left) != point(b, right) {
                            return false;
                        }
                    }
                }
                actual.next().is_none()
            }
            _ => false,
        }
    }

    pub(crate) fn from_native(
        category: u16,
        node: u32,
        node_place: ContactFrame,
        shape: RawShape,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            category,
            stands: Stands::default(),
            bone: None,
            node,
            node_place,
            geometry: shape.read()?,
        })
    }

    /// The shape as part `part` of the model of `entity`, which stands at
    /// `frame`, for the scene's queries.
    pub(crate) fn query_part(
        &self,
        group: usize,
        entity: u32,
        part: u32,
        frame: ContactFrame,
        scale: [f32; 3],
    ) -> io::Result<crate::hitscan::ModelQueryPart> {
        let native = Arc::new(self.native(scale).map_err(invalid)?);
        let scene = CollisionScene::placed_model(
            &[self.cache_shape()],
            CachePlacement {
                model: 0,
                group: 0,
                translation: [0.0; 3],
                scale,
                rotation: ContactFrame::IDENTITY.rotation,
            },
        )
        .map_err(invalid)?;
        Ok(crate::hitscan::ModelQueryPart {
            group,
            entity,
            part,
            node: self.node,
            category: self.category,
            frame,
            scene,
            native,
            properties: self.properties(),
        })
    }

    /// A solid's native property dword (low material, high surface flags);
    /// a mesh keeps its words per triangle.
    pub(crate) fn properties(&self) -> Option<u32> {
        match &self.geometry {
            ModelGeometry::Mesh(..) => None,
            ModelGeometry::Solid(solid) => solid.properties(),
        }
    }

    pub(crate) fn native(&self, scale: [f32; 3]) -> Result<StaticGeometry, ContactWorldError> {
        match &self.geometry {
            ModelGeometry::Mesh(mask, mesh) => Ok(StaticGeometry::Mesh(Arc::new(
                ContactMesh::new(Arc::clone(mesh), scale, *mask)?,
            ))),
            ModelGeometry::Solid(solid) => {
                scaled_solid(solid, scale).ok_or(ContactWorldError::InvalidGeometry)
            }
        }
    }
    /// Its geometry as the collision cache keeps a prop's.
    pub(crate) fn cache_shape(&self) -> Shape {
        match &self.geometry {
            ModelGeometry::Mesh(mask, mesh) => Shape::Mesh {
                mask: *mask,
                mesh: Mesh::clone(mesh),
            },
            ModelGeometry::Solid(solid) => solid.clone(),
        }
    }
}

/// Whether a team wall stands in the world now: `0FA8`'s state 3 is active
/// in its placed script (`entity`, none once it is gone), and the script is
/// complete, so its frames tell the clients the same (a script with gaps
/// sends none, `crate::placed_script`, and their walls stay as they were).
pub fn team_wall_on(entity: Option<&PlacedEntity>) -> bool {
    state_active(entity, TEAM_WALL_GRAPH, TEAM_WALL_ON)
}

/// What a spawn door's placed script (`entity`) plays now: of `0D32`'s
/// open (st0) and close (st1) animation states, the one that began last,
/// from its start time (`m_startTime`: the clip's end, unless the door
/// plays the move, `#699` set and `#15857` (open) or `#15858` (close)
/// clear: its start) for as long as it has run since; none before either
/// began, or for an incomplete script (see [`crate::door_animation`]).
pub fn door_play(entity: Option<&PlacedEntity>) -> Option<DoorPlay> {
    let snapshot = entity
        .filter(|entity| entity.complete())
        .and_then(PlacedEntity::snapshot)?;
    let instance = snapshot
        .instances
        .values()
        .find(|instance| instance.graph == DOOR_GRAPH)?;
    let flag = |variable| {
        matches!(
            instance.variables.get(&variable),
            Some(ScriptValue::Bool(true))
        )
    };
    [
        (DOOR_OPEN, DoorClip::Open, DOOR_OPEN_AT_ONCE),
        (DOOR_CLOSE, DoorClip::Close, DOOR_CLOSE_AT_ONCE),
    ]
    .into_iter()
    .filter_map(|(state, clip, at_once)| {
        let state = instance.states.get(&state).filter(|s| s.activation > 0)?;
        Some((state.start_ms, clip, at_once))
    })
    .max_by_key(|&(start_ms, ..)| start_ms)
    .map(|(start_ms, clip, at_once)| DoorPlay {
        clip,
        start: if flag(DOOR_MOVED) && !flag(at_once) {
            0.0
        } else {
            1.0
        },
        elapsed: snapshot.now_ms.saturating_sub(start_ms) as f64 / 1000.0,
    })
}

/// Whether `graph`'s `state` is active in the complete placed script
/// `entity`.
fn state_active(entity: Option<&PlacedEntity>, graph: u32, state: u16) -> bool {
    entity
        .filter(|entity| entity.complete())
        .and_then(PlacedEntity::snapshot)
        .is_some_and(|snapshot| {
            snapshot.instances.values().any(|instance| {
                instance.graph == graph
                    && instance
                        .states
                        .get(&state)
                        .is_some_and(|state| state.active)
            })
        })
}

/// One map's areas.
#[derive(Debug)]
struct MapAreas {
    rooms: Result<Arc<[SpawnRoom]>, String>,
    damage_areas: Vec<DamageArea>,
    server_placeables: Vec<MapPlaceable>,
    /// The server placeables' script data, in the same order.
    scripts: Vec<Arc<PlacedScript>>,
    /// The server placeables whose models stop the mover, in placeable
    /// order.
    bodies: Vec<PlaceableBody>,
    kill_volumes: Arc<[CaptureBox]>,
    placement_kill_plane: Option<f32>,
    /// The entities with target tags, with the placeable each is.
    tagged: Vec<(MapPlaceable, TaggedEntity)>,
    /// Authored UUIDs of the scene's entity placeables, with mode filters.
    references: Vec<(MapPlaceable, [u8; 16])>,
}

/// Every map's spawn rooms, damage areas, server placeables and kill volumes, by
/// map GUID.
#[derive(Debug, Default)]
pub struct MapAreaData {
    maps: HashMap<u64, MapAreas>,
}

#[derive(Deserialize)]
struct RawFile {
    maps: HashMap<String, RawMap>,
    /// Each server placeable definition's physics shapes that stop the
    /// mover, in model space, by definition.
    #[serde(default)]
    models: HashMap<String, Vec<RawModelShape>>,
    /// Native motion-1 model-query and physics pieces, not mover-filtered.
    #[serde(default)]
    query_models: HashMap<String, Vec<RawModelShape>>,
    /// Each idle-animated definition's rig, by definition
    /// ([`crate::idle_animation`]).
    #[serde(default)]
    idle_animations: HashMap<String, RawIdleRig>,
    /// Each spawn door definition's rig, by definition
    /// ([`crate::door_animation`]).
    #[serde(default)]
    door_animations: HashMap<String, RawDoorRig>,
}

#[derive(Deserialize)]
struct RawMap {
    #[serde(default)]
    spawn_rooms: Vec<RawRoom>,
    error: Option<String>,
    #[serde(default)]
    damage_areas: Vec<RawDamageArea>,
    #[serde(default)]
    server_placeables: Vec<RawServerPlaceable>,
    #[serde(default)]
    kill_volumes: Vec<CaptureBox>,
    #[serde(default)]
    tagged: Vec<RawTagged>,
    placement_kill_plane: Option<f32>,
    #[serde(default)]
    entity_references: Vec<RawEntityReference>,
}

#[derive(Deserialize)]
struct RawEntityReference {
    #[serde(flatten)]
    placeable: RawPlaceable,
    uuid: String,
}

#[derive(Deserialize)]
struct RawRoom {
    placeable: u32,
    team: Option<i8>,
    boxes: Vec<CaptureBox>,
}

#[derive(Deserialize)]
struct RawDamageArea {
    #[serde(flatten)]
    placeable: RawPlaceable,
    damage: f64,
    boxes: Vec<CaptureBox>,
    placement_blocker: bool,
}

#[derive(Deserialize)]
struct RawPlaceable {
    placeable: u32,
    identifier: Option<String>,
}

#[derive(Deserialize)]
struct RawServerPlaceable {
    #[serde(flatten)]
    placeable: RawPlaceable,
    #[serde(default)]
    definition: Option<String>,
    model_look: Option<String>,
    #[serde(default)]
    raycast_receiver: Option<String>,
    #[serde(default)]
    position: [f64; 3],
    #[serde(default)]
    script: RawScript,
    #[serde(default)]
    moving: bool,
    /// Its model has the animation component 39.
    #[serde(default)]
    posed: bool,
    /// Its definition gives it component 28: its create carries its place
    /// ([`StatePlace`]).
    #[serde(default)]
    state_placed: bool,
    #[serde(default)]
    second_identifier: Option<String>,
    /// Its rotation and scale, when its definition has `models` shapes.
    #[serde(default)]
    rotation: Option<[f32; 4]>,
    #[serde(default)]
    scale: Option<[f32; 3]>,
    /// Where its idle animation starts and how fast it plays, when its
    /// instance data says (`STU_5AD3B86B`).
    #[serde(default)]
    idle: Option<RawIdleStart>,
    /// The path it follows (component 98), when its instance data names
    /// one ([`PathFollower`]).
    #[serde(default)]
    path: Option<RawPath>,
    /// Native parametric movement, not a client path follower.
    #[serde(default)]
    track: Option<Vec<RawWaypoint>>,
    /// The share of its velocity a mover standing on it takes, when it is
    /// a platform ([`PlaceableBody`]).
    #[serde(default)]
    platform: Option<f32>,
    /// The boxes of the area it names ([`PlacedScript::boxes`]).
    #[serde(default)]
    boxes: Vec<CaptureBox>,
}

/// A waypoint of a track as derived: the cubic's a, b, c to the next one (d
/// is its position) and the segment's stored length, none on the last; the
/// barrier flag.
#[derive(Deserialize)]
struct RawWaypoint {
    placeable: u32,
    position: [f64; 3],
    curve: Option<[[f64; 3]; 3]>,
    length: Option<f64>,
    barrier: bool,
}

/// A placeable's idle animation start, in 30 fps frames, and rate.
#[derive(Deserialize)]
struct RawIdleStart {
    start: i32,
    rate: f32,
}

/// A model's physics shape with the category the client files it under and,
/// for an animated part of an idle-animated model, its bone in the rig.
#[derive(Deserialize)]
pub(crate) struct RawModelShape {
    category: u16,
    #[serde(default)]
    stands: Stands,
    #[serde(default)]
    bone: Option<usize>,
    /// The model node it hangs on, and that node's place in the model.
    #[serde(default)]
    node: Option<u32>,
    #[serde(default)]
    node_place: Option<RawNodePlace>,
    #[serde(flatten)]
    shape: RawShape,
}

impl RawModelShape {
    pub(crate) fn read(self) -> Result<ModelShape, &'static str> {
        let place = self
            .node_place
            .map_or(ContactFrame::IDENTITY, |place| ContactFrame {
                translation: place.translation,
                rotation: place.rotation,
            });
        Ok(ModelShape {
            bone: self.bone,
            stands: self.stands,
            ..ModelShape::from_native(self.category, self.node.unwrap_or(0), place, self.shape)?
        })
    }
}

#[derive(Deserialize)]
struct RawNodePlace {
    translation: [f32; 3],
    rotation: [f32; 4],
}

/// A model's physics shape: a mesh's holder mask, vertices, triangles
/// (corners, wings, mask, surface, material) and native BVH (hex of its
/// 32-byte nodes; empty for the movement parts, whose triangles are
/// filtered); a polytope's mask, material, surface flags, centroid,
/// vertices, planes, faces and half edges (twin, origin, face, next); a
/// capsule's or a sphere's mask, material, surface flags and geometry.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum RawShape {
    Mesh {
        mask: u16,
        vertices: Vec<[f32; 3]>,
        triangles: Vec<[i32; 9]>,
        nodes: String,
    },
    Hull {
        mask: u16,
        material: u16,
        surface_flags: u16,
        centroid: [f32; 3],
        vertices: Vec<[f32; 3]>,
        planes: Vec<[f32; 4]>,
        faces: Vec<u8>,
        half_edges: Vec<[i16; 4]>,
    },
    Capsule {
        mask: u16,
        material: u16,
        surface_flags: u16,
        a: [f32; 3],
        b: [f32; 3],
        radius: f32,
    },
    Sphere {
        mask: u16,
        material: u16,
        surface_flags: u16,
        center: [f32; 3],
        radius: f32,
    },
}

impl RawShape {
    fn read(self) -> Result<ModelGeometry, &'static str> {
        Ok(match self.read_shape()? {
            Shape::Mesh { mask, mesh } => ModelGeometry::Mesh(mask, Arc::new(mesh)),
            solid => ModelGeometry::Solid(solid),
        })
    }

    pub(crate) fn read_shape(self) -> Result<Shape, &'static str> {
        Ok(match self {
            Self::Mesh {
                mask,
                vertices,
                triangles,
                nodes,
            } => {
                let count = vertices.len();
                let vertex = |index: i32| usize::try_from(index).is_ok_and(|index| index < count);
                let word = |value: i32, what| u16::try_from(value).map_err(|_| what);
                let triangles = triangles
                    .into_iter()
                    .map(|[a, b, c, wa, wb, wc, mask, surface, material]| {
                        let (corners, wings) = ([a, b, c], [wa, wb, wc]);
                        if !corners.into_iter().all(vertex)
                            || !wings.into_iter().all(|wing| wing == -1 || vertex(wing))
                        {
                            return Err("a triangle's vertex is out of range");
                        }
                        Ok(Triangle {
                            corners,
                            wings,
                            mask: word(mask, "a triangle's mask")?,
                            surface: word(surface, "a triangle's surface")?,
                            material: word(material, "a triangle's material")?,
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let nodes = (0..nodes.len() / 2)
                    .map(|at| u8::from_str_radix(nodes.get(2 * at..2 * at + 2)?, 16).ok())
                    .collect::<Option<Vec<u8>>>()
                    .filter(|_| nodes.len() % 2 == 0)
                    .ok_or("a mesh's BVH is not hex")?;
                let nodes = bvh_nodes(&nodes, triangles.len())
                    .map_err(|_| "a mesh's BVH is out of range")?;
                Shape::Mesh {
                    mask,
                    // A model part's body category is its placeable's
                    // ([`ModelShape`]), not the raw mesh's.
                    mesh: Mesh {
                        vertices,
                        triangles,
                        nodes,
                        body: 1,
                    },
                }
            }
            Self::Hull {
                mask,
                material,
                surface_flags,
                centroid,
                vertices,
                planes,
                faces,
                half_edges,
            } => {
                let half_edges = half_edges
                    .into_iter()
                    .map(|[twin, origin, face, next]| {
                        let index = |value: i16, count: usize| {
                            u8::try_from(value)
                                .ok()
                                .filter(|value| usize::from(*value) < count)
                        };
                        match (
                            i8::try_from(twin),
                            index(origin, vertices.len()),
                            index(face, planes.len()),
                            index(next, 256),
                        ) {
                            (Ok(twin), Some(origin), Some(face), Some(next)) => Ok(HalfEdge {
                                twin,
                                origin,
                                face,
                                next,
                            }),
                            _ => Err("a polytope's edge is out of range"),
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if faces.len() != planes.len()
                    || faces
                        .iter()
                        .chain(half_edges.iter().map(|edge| &edge.next))
                        .any(|&edge| usize::from(edge) >= half_edges.len())
                {
                    return Err("a polytope's face or edge is out of range");
                }
                Shape::Hull(Hull {
                    body: 1,
                    mask,
                    material,
                    surface_flags,
                    centroid,
                    vertices,
                    planes,
                    faces,
                    half_edges,
                })
            }
            Self::Capsule {
                mask,
                material,
                surface_flags,
                a,
                b,
                radius,
            } => Shape::Capsule {
                body: 1,
                mask,
                material,
                surface_flags,
                a,
                b,
                radius,
            },
            Self::Sphere {
                mask,
                material,
                surface_flags,
                center,
                radius,
            } => Shape::Sphere {
                body: 1,
                mask,
                material,
                surface_flags,
                center,
                radius,
            },
        })
    }
}

#[derive(Default, Deserialize)]
struct RawScript {
    #[serde(default)]
    overrides: Vec<GraphBinding>,
    #[serde(default)]
    extra: Vec<GraphBinding>,
}

#[derive(Deserialize)]
struct RawTagged {
    #[serde(flatten)]
    placeable: RawPlaceable,
    position: [f64; 3],
    rotation: [f64; 4],
    tags: Vec<String>,
}

impl RawPlaceable {
    fn read(self, key: &str) -> io::Result<MapPlaceable> {
        let identifier = self
            .identifier
            .map(|text| {
                u64::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|_| {
                    invalid(format!(
                        "{FILE}: map {key}: placeable {}: identifier {text}",
                        self.placeable
                    ))
                })
            })
            .transpose()?;
        Ok(MapPlaceable {
            placeable: self.placeable,
            identifier,
        })
    }
}

fn check_boxes(boxes: &[CaptureBox], key: &str, what: &str, placeable: u32) -> io::Result<()> {
    for area in boxes {
        area.check()
            .map_err(|error| invalid(format!("{FILE}: map {key}: {what} {placeable}: {error}")))?;
    }
    Ok(())
}

impl MapAreaData {
    /// Read the file from the runtime `data` folder.
    pub fn load(data: &Path) -> io::Result<Self> {
        let path = data.join(FILE);
        let bytes = fs::read(&path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        Self::read(&bytes)
    }

    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        let file: RawFile = serde_json::from_slice(bytes).map_err(invalid)?;
        let definition_of = |key: &str, what: &str| {
            u64::from_str_radix(key.trim_start_matches("0x"), 16)
                .map_err(|_| invalid(format!("{FILE}: {what} key {key}")))
        };
        let mut rigs = HashMap::new();
        for (key, raw) in file.idle_animations {
            let rig = raw
                .rig()
                .map_err(|error| invalid(format!("{FILE}: idle animation {key}: {error}")))?;
            rigs.insert(definition_of(&key, "idle animation")?, Arc::new(rig));
        }
        let mut doors: HashMap<u64, Arc<DoorRig>> = HashMap::new();
        for (key, raw) in file.door_animations {
            let rig = raw
                .rig()
                .map_err(|error| invalid(format!("{FILE}: door animation {key}: {error}")))?;
            doors.insert(definition_of(&key, "door animation")?, Arc::new(rig));
        }
        let mut models = HashMap::new();
        let mut query_models = HashMap::new();
        for (query, table) in [(false, file.models), (true, file.query_models)] {
            for (key, shapes) in table {
                let (definition, look) = match key.split_once('/') {
                    Some((definition, look)) => (
                        definition_of(definition, "model")?,
                        Some(definition_of(look, "model look")?),
                    ),
                    None => (definition_of(&key, "model")?, None),
                };
                let bones = rigs
                    .get(&definition)
                    .map(|rig| rig.bones())
                    .or_else(|| doors.get(&definition).map(|rig| rig.bones()))
                    .unwrap_or(0);
                let shapes = shapes
                    .into_iter()
                    .map(|raw| {
                        if raw.bone.is_some_and(|bone| bone >= bones) {
                            return Err("a shape on a bone its rig hasn't");
                        }
                        raw.read()
                    })
                    .collect::<Result<Arc<[ModelShape]>, &str>>()
                    .map_err(|error| invalid(format!("{FILE}: model {key}: {error}")))?;
                if query {
                    query_models.insert((definition, look), shapes);
                } else {
                    models.insert((definition, look), shapes);
                }
            }
        }
        let empty_model: Arc<[ModelShape]> = Arc::from([]);
        let mut maps = HashMap::new();
        for (key, raw) in file.maps {
            let guid = u64::from_str_radix(key.trim_start_matches("0x"), 16)
                .map_err(|_| invalid(format!("{FILE}: map key {key}")))?;
            let rooms = match raw.error {
                Some(error) => Err(error),
                None => Ok(raw
                    .spawn_rooms
                    .into_iter()
                    .map(|room| {
                        check_boxes(&room.boxes, &key, "room", room.placeable)?;
                        Ok(SpawnRoom {
                            placeable: room.placeable,
                            team: room.team.and_then(|team| u8::try_from(team).ok()),
                            boxes: room.boxes,
                        })
                    })
                    .collect::<io::Result<Arc<[SpawnRoom]>>>()?),
            };
            let damage_areas = raw
                .damage_areas
                .into_iter()
                .map(|area| {
                    let placeable = area.placeable.read(&key)?;
                    check_boxes(&area.boxes, &key, "damage area", placeable.placeable)?;
                    Ok(DamageArea {
                        placeable: placeable.placeable,
                        identifier: placeable.identifier,
                        damage: area.damage,
                        boxes: area.boxes,
                        placement_blocker: area.placement_blocker,
                    })
                })
                .collect::<io::Result<_>>()?;
            let mut server_placeables = Vec::new();
            let mut scripts = Vec::new();
            let mut bodies = Vec::new();
            for mut raw in raw.server_placeables {
                let placeable = raw.placeable.read(&key)?;
                let guid = |what: &str, text: Option<String>| {
                    text.map(|text| {
                        u64::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|_| {
                            invalid(format!(
                                "{FILE}: map {key}: placeable {}: {what} {text}",
                                placeable.placeable
                            ))
                        })
                    })
                    .transpose()
                };
                let definition = guid("definition", raw.definition)?.unwrap_or_default();
                let second_identifier = guid("second identifier", raw.second_identifier)?;
                let raycast_receiver =
                    guid("raycast receiver", raw.raycast_receiver)?.unwrap_or_default();
                let state_place = match (raw.state_placed, raw.rotation) {
                    (false, _) => None,
                    (true, Some(rotation)) => Some(StatePlace::new(raw.position, rotation)),
                    (true, None) => {
                        return Err(invalid(format!(
                            "{FILE}: map {key}: placeable {}: state placed without rotation",
                            placeable.placeable
                        )));
                    }
                };
                let track = raw
                    .track
                    .take()
                    .map(|points| {
                        let points: Vec<_> = points
                            .into_iter()
                            .map(|point| TrackPoint {
                                entity: 0x8000_0000 | point.placeable,
                                position: point.position,
                                curve: point.curve,
                                length: point.length,
                                barrier: point.barrier,
                                objective: None,
                            })
                            .collect();
                        Track::new(&points).map(Arc::new).map_err(|error| {
                            invalid(format!(
                                "{FILE}: map {key}: placeable {}: {error}",
                                placeable.placeable
                            ))
                        })
                    })
                    .transpose()?;
                let look = guid("model look", raw.model_look)?;
                let mode_door = raw.posed
                    && state_place.is_some()
                    && models
                        .get(&(definition, look))
                        .is_some_and(|model| !model.is_empty())
                    && raw
                        .script
                        .overrides
                        .iter()
                        .chain(&raw.script.extra)
                        .any(|binding| binding.graph == Some(DOOR_GRAPH));
                if let Some(model) = models.get(&(definition, look)) {
                    let (Some(rotation), Some(scale)) = (raw.rotation, raw.scale) else {
                        return Err(invalid(format!(
                            "{FILE}: map {key}: placeable {}: shapes without rotation or scale",
                            placeable.placeable
                        )));
                    };
                    let team_wall = raw
                        .script
                        .overrides
                        .iter()
                        .chain(&raw.script.extra)
                        .any(|binding| binding.graph == Some(TEAM_WALL_GRAPH));
                    let path = raw
                        .path
                        .take()
                        .map(|path| path.path().map(Arc::new))
                        .transpose()
                        .map_err(|error| {
                            invalid(format!(
                                "{FILE}: map {key}: placeable {}: {error}",
                                placeable.placeable
                            ))
                        })?;
                    let queries = query_models
                        .get(&(definition, look))
                        .unwrap_or(&empty_model);
                    let mut nodes = BTreeMap::new();
                    for shape in queries.iter().filter(|shape| shape.node != 0) {
                        nodes
                            .entry(shape.node)
                            .or_insert((shape.bone, shape.node_place));
                    }
                    let nodes: Arc<[_]> = nodes
                        .into_iter()
                        .map(|(node, (bone, rest))| (node, bone, rest))
                        .collect();
                    bodies.push(PlaceableBody {
                        placeable,
                        frame: state_place.map_or(
                            ContactFrame {
                                translation: raw.position.map(|axis| axis as f32),
                                rotation,
                            },
                            |place| place.frame(),
                        ),
                        // The movement state carries no scale: the client
                        // keeps such a model unscaled (Anubis's door 971,
                        // map scale 0.5, when its create carried its place;
                        // refs `MapEntities.md` "MapAnim").
                        scale: if state_place.is_some() {
                            [1.0; 3]
                        } else {
                            scale
                        },
                        model: Arc::clone(model),
                        queries: Arc::clone(queries),
                        nodes,
                        raycast_receiver,
                        team_wall,
                        mode_door,
                        pose: match rigs.get(&definition).filter(|_| raw.moving) {
                            _ if mode_door => ModelPose::Door(doors.get(&definition).cloned()),
                            Some(rig) => {
                                let start = raw.idle.as_ref();
                                ModelPose::Idle(Some(IdleMotion {
                                    rig: Arc::clone(rig),
                                    start: start.map_or(0, |idle| idle.start),
                                    rate: start.map_or(1.0, |idle| idle.rate),
                                }))
                            }
                            None if raw.moving => ModelPose::Idle(None),
                            None => match doors.get(&definition).filter(|_| raw.posed) {
                                Some(rig) => ModelPose::Door(Some(Arc::clone(rig))),
                                None => ModelPose::Placed,
                            },
                        },
                        path,
                        track: track.is_some(),
                        platform: raw.platform,
                    });
                }
                check_boxes(&raw.boxes, &key, "placeable", placeable.placeable)?;
                scripts.push(Arc::new(PlacedScript {
                    placeable: placeable.placeable,
                    definition,
                    position: raw.position,
                    overrides: raw.script.overrides,
                    extra: raw.script.extra,
                    moving: raw.moving,
                    second_identifier,
                    state_place,
                    track,
                    mode_door,
                    boxes: raw.boxes,
                }));
                server_placeables.push(placeable);
            }
            for (number, volume) in (0u32..).zip(&raw.kill_volumes) {
                check_boxes(std::slice::from_ref(volume), &key, "kill volume", number)?;
            }
            let mut tagged = Vec::new();
            for raw in raw.tagged {
                let placeable = raw.placeable.read(&key)?;
                let tags = raw
                    .tags
                    .iter()
                    .map(|text| {
                        u64::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|_| {
                            invalid(format!(
                                "{FILE}: map {key}: placeable {}: tag {text}",
                                placeable.placeable
                            ))
                        })
                    })
                    .collect::<io::Result<_>>()?;
                let entity = TaggedEntity {
                    entity: 0x8000_0000 | placeable.placeable,
                    position: raw.position,
                    rotation: raw.rotation,
                    tags,
                };
                tagged.push((placeable, entity));
            }
            let references = raw
                .entity_references
                .into_iter()
                .map(|raw| {
                    let placeable = raw.placeable.read(&key)?;
                    let uuid = u128::from_str_radix(&raw.uuid, 16)
                        .ok()
                        .filter(|_| raw.uuid.len() == 32)
                        .ok_or_else(|| invalid(format!("{FILE}: map {key}: UUID {}", raw.uuid)))?
                        .to_be_bytes();
                    Ok((placeable, uuid))
                })
                .collect::<io::Result<_>>()?;
            maps.insert(
                guid,
                MapAreas {
                    rooms,
                    damage_areas,
                    server_placeables,
                    scripts,
                    bodies,
                    kill_volumes: raw.kill_volumes.into(),
                    placement_kill_plane: raw.placement_kill_plane,
                    tagged,
                    references,
                },
            );
        }
        Ok(Self { maps })
    }

    /// The map's spawn rooms; none when the data has none or its
    /// derivation failed (the reason goes to the log).
    pub fn spawn_rooms(&self, map: &GameMap) -> Arc<[SpawnRoom]> {
        match self.maps.get(&map.map_guid).map(|areas| &areas.rooms) {
            Some(Ok(rooms)) => Arc::clone(rooms),
            Some(Err(error)) => {
                eprintln!("{}: no spawn rooms ({error})", map.name);
                Arc::default()
            }
            None => Arc::default(),
        }
    }

    /// The map's lethal damage areas that exist in a mode that lists
    /// `identifiers`.
    pub fn lethal_areas(&self, map: &GameMap, identifiers: &BTreeSet<u64>) -> Arc<[DamageArea]> {
        self.maps
            .get(&map.map_guid)
            .map(|areas| {
                areas
                    .damage_areas
                    .iter()
                    .filter(|area| {
                        area.lethal()
                            && MapPlaceable {
                                placeable: area.placeable,
                                identifier: area.identifier,
                            }
                            .in_mode(identifiers)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn placement_regions(
        &self,
        map: &GameMap,
        identifiers: &BTreeSet<u64>,
    ) -> Option<Arc<crate::placement_regions::PlacementRegions>> {
        use crate::placement_regions::{PlacementBox, PlacementRegions};
        let areas = self.maps.get(&map.map_guid)?;
        let floor = areas.placement_kill_plane?;
        let regions = areas
            .damage_areas
            .iter()
            .filter(|area| {
                area.placement_blocker
                    && MapPlaceable {
                        placeable: area.placeable,
                        identifier: area.identifier,
                    }
                    .in_mode(identifiers)
            })
            .map(|area| {
                area.boxes
                    .iter()
                    .map(|shape| {
                        PlacementBox::new(
                            shape.centre.map(|x| x as f32),
                            shape.half.map(|x| x as f32),
                            shape.rotation.map(|x| x as f32),
                        )
                    })
                    .collect()
            })
            .collect();
        Some(Arc::new(PlacementRegions::new(floor, regions)))
    }

    /// The script data of the map's server placeables that exist in a mode
    /// that lists `identifiers`, in placeable order.
    pub fn placed_scripts(
        &self,
        map: &GameMap,
        identifiers: &BTreeSet<u64>,
    ) -> Vec<Arc<PlacedScript>> {
        self.maps
            .get(&map.map_guid)
            .map(|areas| {
                areas
                    .server_placeables
                    .iter()
                    .zip(&areas.scripts)
                    .filter(|(placeable, _)| placeable.in_mode(identifiers))
                    .map(|(_, script)| Arc::clone(script))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The map's server placeables whose models stop the mover that exist
    /// in a mode that lists `identifiers`, in placeable order (see the
    /// module notes).
    pub fn placeable_bodies(
        &self,
        map: &GameMap,
        identifiers: &BTreeSet<u64>,
    ) -> Vec<&PlaceableBody> {
        self.maps
            .get(&map.map_guid)
            .map(|areas| {
                areas
                    .bodies
                    .iter()
                    .filter(|body| body.placeable.in_mode(identifiers))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The map's kill volumes (see the module notes).
    pub fn kill_volumes(&self, map: &GameMap) -> Arc<[CaptureBox]> {
        self.maps
            .get(&map.map_guid)
            .map(|areas| Arc::clone(&areas.kill_volumes))
            .unwrap_or_default()
    }

    /// The map's tagged entities that exist in a mode that lists
    /// `identifiers`, for the scene tag queries (`lucy_script::map_tags`;
    /// `graphs` tells which tags bodies may carry).
    pub fn map_tags(
        &self,
        map: &GameMap,
        identifiers: &BTreeSet<u64>,
        graphs: &GraphStore,
    ) -> Arc<MapTags> {
        let entities = self
            .maps
            .get(&map.map_guid)
            .into_iter()
            .flat_map(|areas| &areas.tagged)
            .filter(|(placeable, _)| placeable.in_mode(identifiers))
            .map(|(_, entity)| entity.clone())
            .collect();
        Arc::new(MapTags::new(entities, graphs))
    }

    /// The scene's entity IDs by map placeable UUID, omitting entities
    /// that the mode doesn't create. An unresolved config reference is
    /// null on the client (`STUConfigVarEntityReference`).
    pub fn entity_references(
        &self,
        map: &GameMap,
        identifiers: &BTreeSet<u64>,
    ) -> EntityReferences {
        self.maps
            .get(&map.map_guid)
            .into_iter()
            .flat_map(|areas| &areas.references)
            .filter(|(placeable, _)| placeable.in_mode(identifiers))
            .map(|(placeable, uuid)| (*uuid, 0x8000_0000 | placeable.placeable))
            .collect()
    }
}

/// Whether `position` is in one of `team`'s spawn rooms now: a room the map
/// gives the team, or one without a team that holds the team's current
/// spawn point (see the module notes). `None` when the team has no room at
/// all, so nothing is gated by one.
pub fn in_spawn_room(
    rooms: &[SpawnRoom],
    map: &GameMap,
    team: u8,
    choice: SpawnChoice,
    position: [f64; 3],
) -> Option<bool> {
    let spawn = map.spawn_point_in(team, 0, choice).map(|(at, _)| at);
    let mut theirs = rooms.iter().filter(|room| match room.team {
        Some(owner) => owner == team,
        None => spawn.is_some_and(|spawn| room.contains(spawn)),
    });
    let first = theirs.next()?;
    Some(first.contains(position) || theirs.any(|room| room.contains(position)))
}

/// The height of the map's highest catch floor below `below` (its lowest
/// spawn point), if it has one (see the module notes).
pub fn kill_height<'a>(
    triangles: impl IntoIterator<Item = &'a SceneTriangle>,
    below: f64,
) -> Option<f64> {
    triangles
        .into_iter()
        .filter(|triangle| triangle.mask == WORLD_CLIP && triangle.surface & NOT_GROUND == 0)
        .filter_map(|triangle| {
            let [a, b, c] = triangle.vertices;
            let u: [f64; 3] = std::array::from_fn(|axis| b[axis] - a[axis]);
            let v: [f64; 3] = std::array::from_fn(|axis| c[axis] - a[axis]);
            let normal = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let twice = normal.iter().map(|part| part * part).sum::<f64>().sqrt();
            let level = a[1] == b[1] && b[1] == c[1];
            (level && twice / 2.0 >= CATCH_AREA && a[1] < below).then_some(a[1])
        })
        .max_by(f64::total_cmp)
}

/// Whether a body whose centre is at `y`, `above_feet` over its feet, is
/// on or below the catch floor at `height`.
pub fn caught(height: f64, y: f64, above_feet: f64) -> bool {
    y < height + above_feet + CATCH_MARGIN
}

/// The zones the client's `0x7FF789B2F280` tests a falling ray against
/// (Meteor Strike's floor, `lucy_physics::mover::rise`): the world's
/// kill height (the client's world `+276`; here the catch floor,
/// [`kill_height`], an assumption) and the damage areas (the client keeps
/// those with `m_1BB427AE` set; here the lethal ones, an assumption).
#[derive(Debug)]
pub struct DeathZones {
    pub kill_height: Option<f64>,
    pub areas: std::sync::Arc<[DamageArea]>,
}

impl lucy_physics::mover::DeathZones for DeathZones {
    /// Below the kill height: the start when it is below, else where the
    /// segment crosses it (the start when it is level within 0.004); then
    /// the highest entry into an area's box over that.
    fn entry(&self, start: [f64; 3], end: [f64; 3]) -> Option<[f64; 3]> {
        let mut found = None;
        if let Some(height) = self.kill_height {
            if start[1] < height {
                return Some(start);
            }
            if end[1] < height {
                found = Some(if (start[1] - end[1]).abs() > 0.0040000002 {
                    let share = (height - start[1]) / (end[1] - start[1]);
                    std::array::from_fn(|axis| (end[axis] - start[axis]) * share + start[axis])
                } else {
                    start
                });
            }
        }
        for share in self
            .areas
            .iter()
            .flat_map(|area| &area.boxes)
            .filter_map(|area| area.entry(start, end))
        {
            let point: [f64; 3] =
                std::array::from_fn(|axis| (end[axis] - start[axis]) * share + start[axis]);
            if found.is_none_or(|best: [f64; 3]| point[1] > best[1]) {
                found = Some(point);
            }
        }
        found
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests;
