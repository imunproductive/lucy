//! Load the authorized data needed before the game worker can create a world.
//!
//! Any map of the catalog: its collision comes from the cache folder, built
//! from the install first when a cache is missing or of another version.
//! The legacy ground view uses the movement cache; the existing native world
//! and the shots' ray view share the full, identity-validated ray-cache input.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::Deserialize;

use crate::{
    body_script::{BodyMap, ModeBody, OwnerBodySpawn, PlayerBodyFactory, definition_hero},
    bot_animation::{BotRigCatalog, ScriptAnims},
    bot_script::{BotEvent, BotScripts, BotShot},
    bots::{Bot, BotCatalog},
    combat::{BodyCombat, BotDeath, RespawnTimes},
    controller::Controller,
    hitboxes::HitboxCatalog,
    hitscan::{
        HitShapes, MapContact, ModelQueryPart, PlaceableRays, RAY_PROFILES_FILE, RayProfiles,
        SceneRays,
    },
    map_areas::{self, DamageArea, MapAreaData, PlacedScript, SpawnRoom, Stands},
    map_breakables::{MapBreakableState, MapBreakables, Prop, ZonePart},
    match_flow::{MatchFlow, Mode, Timers},
    messages::Bots,
    mode_graph_values::ModeGraphValues,
    mode_rules_data::{ModeRules, ModeRulesData},
    navigate::PathBudget,
    notices::switch_notices,
    objective_data::{MapObjectives, ObjectiveData},
    objectives::CaptureBox,
    placed_script::PlacedScripts,
    pools::PoolCatalog,
    projectile_flight::{MapShape, WallHit},
    replication::OwnerBodyRuntime,
    scene::{PlayerAppearance, initial_world, mode_ui, placeable_components, placeable_movement},
};
use lucy_content::{
    heroes::{EyeCatalog, Hero, HeroCatalog, SOLDIER},
    maps::{GameMap, GameModes, MODES_FILE, ObjectiveKind, SpawnChoice},
    stats::{BoardStats, PlayerStats, StatRules, StatsCatalog, initial_on_fire},
};
use lucy_core::{bits::BitWriter, guid::parse_guid, tick::TICK_PERIOD};
use lucy_physics::{
    ai_cells::{self, AiCells},
    collision::cache::{
        MAGIC, RayCacheIdentity, VERSION, chunk_guid, read_movement_cache, read_ray_cache,
    },
    collision::index::TriangleIndex,
    collision::scene::CollisionScene,
    contact::cache::CapsulePose,
    contact::world::{ContactWorld, StaticShape},
    mover::Mover,
    mover::ground::{NOT_GROUND, pogo, standing_body},
    mover::platform::PlatformClock,
    mover::settings::{MoverCatalog, MoverSettings},
    nav::{self, Navigation},
};
use lucy_script::{
    codecs::CodecTable,
    graph::GraphStore,
    map_tags::MapTags,
    placed::{DummyChange, EntityVolumes, NextDummy},
    vm::{
        GameMessage, Hardpoints, MapRays, MessageEnd, ParentWrite, ScopeChange, ScopeSource,
        TargetCandidate, Unknowns,
    },
    voice_lines::VoiceLine,
    weapons::PhysicalImpact,
    wire::Variables,
};
use lucy_wire::{
    commands::Command,
    entity::{Component, EntityUpdate, Operation},
};

const MOVER_CATEGORY: u16 = 0x18;

fn mover_category(map: &GameMap, team: u8) -> u16 {
    match (map.free_for_all, team) {
        (false, 0) => 0x08,
        (false, 1) => 0x10,
        _ => MOVER_CATEGORY,
    }
}

/// The hit list of the body definition `body` (the hero's own, or his
/// mech's) on its live pose; None, logged, when it cannot hang there: it
/// keeps its static shapes.
fn hit_rig(
    poses: &Arc<crate::model_pose::body::PoseCatalog>,
    hitboxes: &HitboxCatalog,
    name: &str,
    body: u64,
) -> Option<Arc<crate::model_pose::hit::HitRig>> {
    use crate::model_pose::{body::NATIVE_SWITCHES, hit::HitRig};
    let pose = poses.body(body)?;
    let rig = match (hitboxes.on_bones(body), hitboxes.for_body(body)) {
        (Some(shapes), Some(rest)) => {
            HitRig::new(name, pose, Arc::clone(poses), NATIVE_SWITCHES, shapes, rest)
        }
        _ => Err("no shapes on bones".to_owned()),
    };
    rig.inspect_err(|reason| {
        tracing::warn!(
            target: "lucy::model_pose",
            "{name} {body:016X}: no hit pose ({reason}); shots meet the rest shapes, crouched \
             the capsule"
        );
    })
    .ok()
    .map(Arc::new)
}

/// A model part as the native world's queries meet it: no floor for movers.
fn query_shape(model: &ModelQueryPart) -> io::Result<StaticShape> {
    Ok(
        StaticShape::new(model.native.as_ref().clone(), Some(model.frame), 0)
            .map_err(invalid)?
            .with_properties(model.properties.unwrap_or(0))
            .with_body_category(model.category)
            .with_scene_order(model.part),
    )
}

/// Append native physics parts omitted by the mover subset, without changing
/// any mover's group-local indices. Model-only geometry never enters physics.
/// The returned bindings use authored model-part IDs, not mover-part indices.
fn append_query_shapes(
    groups: &mut [Vec<StaticShape>],
    models: &[ModelQueryPart],
) -> io::Result<Vec<(usize, u32, u32)>> {
    let mut bindings = Vec::new();
    for model in models {
        if model.category == 0
            || model.category == 0x100
            || model.native.mask() & 0x40 == 0
            || model.native.mask() & MOVER_CATEGORY != 0
        {
            continue;
        }
        let members = &mut groups[model.group];
        let index = u32::try_from(members.len()).map_err(invalid)?;
        members.push(query_shape(model)?.moving());
        bindings.push((model.group, model.part, index));
    }
    Ok(bindings)
}

/// The shapes of a breakable prop that only the clients make, as the
/// switched group `group`: its parts for the scene's queries, those with a
/// physics body for the native world, and which part each of the latter is.
#[allow(clippy::type_complexity)]
fn prop_shapes(
    prop: &Prop,
    group: usize,
) -> io::Result<(
    Vec<ModelQueryPart>,
    Vec<StaticShape>,
    Vec<(usize, u32, u32)>,
)> {
    let mut queries = Vec::with_capacity(prop.parts().len());
    let mut shapes = Vec::new();
    let mut bindings = Vec::new();
    for (part, shape) in (0..).zip(prop.parts()) {
        let query = shape.query_part(group, prop.entity, part, prop.frame, prop.scale)?;
        let mask = query.native.mask();
        if !matches!(query.category, 0 | 0x100) && mask & (MOVER_CATEGORY | 0x40) != 0 {
            bindings.push((group, part, shapes.len() as u32));
            shapes.push(if mask & MOVER_CATEGORY != 0 {
                shape
                    .placed(query.native.as_ref().clone(), prop.frame, prop.scale, part)
                    .map_err(invalid)?
            } else {
                query_shape(&query)?
            });
        }
        queries.push(query);
    }
    Ok((queries, shapes, bindings))
}

/// The parts of a model in switched group `group` that its breakable zones
/// change, with the model's entity and each part's node.
fn breaking_parts(
    entity: u32,
    group: usize,
    parts: &[map_areas::ModelShape],
) -> impl Iterator<Item = (u32, u32, ZonePart)> + '_ {
    (0..)
        .zip(parts)
        .filter(|(_, shape)| shape.stands != Stands::Always)
        .map(move |(part, shape)| {
            let on = shape.stands == Stands::OnceBroken;
            (entity, shape.node, ZonePart { group, part, on })
        })
}

/// The body's mover a bot flies on (a knockback, a velocity action), made
/// at its feet and facing as of `tick` when it takes off; none without
/// player collision. The training bots' bodies have a character mover as
/// the heroes' have (`STUCharacterMoverComponent`).
fn bot_mover<'a>(
    contacts: Option<&'a Arc<ContactWorld>>,
    movers: &MoverCatalog,
    map: &GameMap,
    bot: &Bot,
    tick: u32,
) -> impl FnOnce() -> Option<Mover> + 'a {
    let settings = *movers.for_body(Some(bot.spawn.body));
    let category = mover_category(map, bot.spawn.team);
    let (position, yaw) = (bot.position, bot.movement(tick).yaw);
    move || Mover::new(settings, Arc::clone(contacts?), position, yaw, category).ok()
}

/// The floor a walking bot finds, as a mover does: the higher of the map's
/// and the placed models', the map's of equal ones.
fn ground_height<'a>(
    ground: &'a TriangleIndex,
    placed: Option<&'a ContactWorld>,
    category: u16,
) -> impl Fn(f64, f64, f64, f64) -> Option<f64> + 'a {
    move |x, z, top, bottom| {
        let map = ground.ground(x, z, top, bottom, category);
        let placed = placed
            .and_then(|world| world.ground(x, z, top, bottom, category))
            .map(|(hit, _)| hit);
        placed
            .into_iter()
            .chain(map)
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .filter(|hit| hit.surface & NOT_GROUND == 0)
            .map(|hit| hit.y)
    }
}

/// Starts a player body: its hero, its spawn and the map its scripts meet
/// ([`PreparedScene::body_map`]).
type OwnerBodyFactory = dyn Fn(&Hero, OwnerBodySpawn, BodyMap) -> io::Result<Option<Box<dyn OwnerBodyRuntime>>>
    + Send
    + Sync;

type OwnerBodyPrepare =
    dyn Fn(&Hero, u64, Option<OwnerBodySpawn>) -> io::Result<Arc<PlayerBodyFactory>> + Send + Sync;

/// A map's two collision cache files: the movement cache
/// (`lucy_assets::collision_cache`) and the ray cache the shots meet
/// (`lucy_assets::ray_cache`).
pub struct CollisionFiles {
    pub movement: Vec<u8>,
    pub rays: Vec<u8>,
}

/// Builds a map's collision cache files from the install: (map GUID, the
/// server's map name) to the files' bytes.
pub type CollisionBuild = dyn Fn(u64, &str) -> io::Result<CollisionFiles> + Send + Sync;

pub struct SceneAssets {
    collision: PathBuf,
    /// The runtime folder, whose `data/navigation` has each map's AI
    /// navigation (`lucy_physics::nav::file`).
    runtime: PathBuf,
    build_collision: Option<Arc<CollisionBuild>>,
    mode_props: BTreeMap<u64, BTreeSet<u64>>,
    /// What the graph bundles give, loaded with the rest
    /// ([`SceneAssets::load`]) or on first use
    /// ([`SceneAssets::load_deferred`]).
    scripts: OnceLock<Scripts>,
    codecs: Option<Arc<CodecTable>>,
    /// Each mode's owner body factory, made the first time a scene of the
    /// mode is prepared.
    owner_bodies: Mutex<HashMap<u64, Option<Arc<OwnerBodyPrepare>>>>,
    bot_unknowns: Unknowns,
    player_unknowns: Unknowns,
    /// A test's seed for each match's random values
    /// ([`crate::scene::MatchDraws::seeded`]); none: the OS's.
    seed: Option<u64>,
    /// Players' bodies' ultimate generation variables; None: the rulesets'
    /// (`lucy_script::ultimate::generation_variables`).
    ult_generation: Option<lucy_script::wire::Variables>,
    bots: BotCatalog,
    movers: Arc<MoverCatalog>,
    eyes: Arc<EyeCatalog>,
    /// Each body's hit shapes (`game_hitboxes_174.json`).
    hitboxes: Arc<HitboxCatalog>,
    /// The bot bodies' rigs (`game_bot_animation_174.json`).
    bot_rigs: BotRigCatalog,
    /// The compiled gameplay-pose sets (`game_model_pose_174.json.gz`).
    poses: Arc<crate::model_pose::body::PoseCatalog>,
    respawns: RespawnTimes,
    spawn_geometry: Arc<crate::spawn_geometry::SpawnGeometry>,
    stats: Arc<StatsCatalog>,
    /// The stats the server counts (the Tab board's player list).
    board: BoardStats,
    heroes: Arc<HeroCatalog>,
    /// The game modes' teams (`game_modes_174.json`).
    modes: GameModes,
    /// Each map's objective data (`game_objectives_174.json` `maps`).
    objectives: ObjectiveData,
    /// Each ray profile's map mask (`game_ray_profiles_174.json`).
    ray_profiles: Arc<RayProfiles>,
    /// Each map's spawn rooms, damage areas and server placeables
    /// (`game_map_areas_174.json`).
    map_areas: MapAreaData,
    /// Each map's breakable props (`game_map_breakables_174.json`).
    map_breakables: MapBreakables,
}

/// What [`SceneAssets`] has from the graph bundles: most of its load (the
/// two bundles' JSON).
struct Scripts {
    graphs: Arc<GraphStore>,
    bot_graphs: Option<Arc<GraphStore>>,
    pools: Arc<PoolCatalog>,
    /// The match flow's values the graphs and objectives hold.
    mode_rules: ModeRulesData,
    /// The mode graphs' values the match flow uses.
    mode_graph_values: ModeGraphValues,
    /// Each body definition's target tags ([`body_tags`]).
    body_tags: Arc<BodyTags>,
    /// The bots' graphs' states that animate them.
    script_anims: Arc<ScriptAnims>,
}

impl Scripts {
    /// The bot bundle adds the bots' bodies to the hero bundle; the heroes
    /// keep the hero bundle, which has their target tags.
    fn load(data: &Path) -> io::Result<Self> {
        let (graphs, bot_graphs) = GraphStore::load_runtime_pair(
            data,
            "game_graphs_174.json.gz",
            "game_graphs_bots_174.json.gz",
        )?;
        let graphs = Arc::new(graphs);
        let bot_graphs = bot_graphs.map(Arc::new);
        Ok(Self {
            pools: Arc::new(PoolCatalog::from_graphs(&graphs)?),
            mode_rules: ModeRulesData::load(&graphs)?,
            mode_graph_values: ModeGraphValues::read(&graphs)?,
            body_tags: Arc::new(body_tags(&graphs, bot_graphs.as_deref())),
            script_anims: Arc::new(
                bot_graphs
                    .as_deref()
                    .map(ScriptAnims::from_graphs)
                    .unwrap_or_default(),
            ),
            graphs,
            bot_graphs,
        })
    }
}

/// Why the environment kills a body ([`PreparedScene::fell_out`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FellOut {
    /// A damage area, kill volume or catch floor of the map.
    Environment,
    /// The safety net below the whole map: the map's data lacks the volume
    /// that kills there.
    BelowMap,
}

pub struct PreparedScene {
    /// How the players' scripts and the entities they create treat unknown
    /// statescript content ([`SceneAssets::set_player_unknowns`]).
    player_unknowns: Unknowns,
    map: GameMap,
    ground: CollisionScene,
    /// The map's collision as the shots and projectiles meet it: every
    /// category (the ray cache), queried with the volley's ray profile's map
    /// mask ([`PreparedScene::hitscan_wall`]).
    rays: Arc<CollisionScene>,
    /// The server placeables' and breakable props' models the shots meet
    /// while they stand.
    placeable_rays: Arc<PlaceableRays>,
    breakables: MapBreakableState,
    ray_profiles: Arc<RayProfiles>,
    /// The map as every script world's casts meet it.
    map_rays: Arc<dyn MapRays>,
    contacts: Option<Arc<ContactWorld>>,
    controller: Controller,
    mode_ui: BitWriter,
    graphs: Arc<GraphStore>,
    initial_board: Component,
    bots: Vec<Bot>,
    bot_scripts: BotScripts,
    script_anims: Arc<ScriptAnims>,
    movers: Arc<MoverCatalog>,
    eyes: Arc<EyeCatalog>,
    hitboxes: Arc<HitboxCatalog>,
    /// The mode's respawn time for heroes.
    respawn: Duration,
    heroes: Arc<HeroCatalog>,
    pools: Arc<PoolCatalog>,
    stats: Arc<StatsCatalog>,
    board: BoardStats,
    pub owner_body_factory: Option<Arc<OwnerBodyFactory>>,
    owner_body_prepare: Option<Arc<OwnerBodyPrepare>>,
    spawn_geometry: Arc<crate::spawn_geometry::SpawnGeometry>,
    /// The mode posts hero switches in the chat (notices.py).
    switch_notices: bool,
    /// The map's AI navigation, when the data has it (Practice vs AI).
    navigation: Option<Arc<Navigation>>,
    /// The path work the room's walkers share a tick: its bots' walks
    /// ([`Self::step_bots`]) and its AI heroes' ([`Self::path_budget`]).
    paths: PathBudget,
    /// The rules of the mode's match flow.
    mode_rules: ModeRules,
    /// The mode graphs' values the match flow uses.
    mode_graph_values: ModeGraphValues,
    /// The map's objective data.
    objectives: Arc<MapObjectives>,
    /// The map's spawn rooms.
    spawn_rooms: Arc<[SpawnRoom]>,
    /// The areas of the rooms and capture points (`map_areas::MapVolumes`).
    volumes: Arc<dyn EntityVolumes>,
    /// The map's damage areas that kill, in this mode.
    lethal_areas: Arc<[DamageArea]>,
    /// The map's kill volumes (`map_areas` module notes).
    kill_volumes: Arc<[CaptureBox]>,
    /// The map's server placeables in this mode: server-owned placeables
    /// the loading screen doesn't wait for, created after the player and
    /// the mode, with their script data.
    server_placeables: Vec<Arc<PlacedScript>>,
    /// The server placeables a mode graph removed ([`Self::remove_placeables`]).
    removed_placeables: Vec<u32>,
    /// The map's entities with target tags in this mode, which the scene
    /// tag queries find (`map_areas::MapAreaData::map_tags`).
    map_tags: Arc<MapTags>,
    /// Each body definition's target tags ([`body_tags`]).
    body_tags: Arc<BodyTags>,
    /// The server placeables whose models stop the mover: each one's entity
    /// and whether it is a team wall, by its switched group in the contact
    /// world ([`Self::switch_placeable_bodies`]).
    placeable_bodies: Vec<(u32, bool)>,
    /// The moving shapes of the ones that follow a path or play an idle
    /// animation, by switched group ([`Self::pose_moving_bodies`]).
    moving_bodies: Arc<map_areas::MovingBodies>,
    /// All parts of mode-controlled doors and other doors' animated parts,
    /// by switched group, with each door's entity ([`Self::pose_door_bodies`]).
    door_bodies: Vec<(usize, u32, map_areas::DoorBody)>,
    /// The selected runner runs its own mode graph, so collision-bearing
    /// `0D32` doors receive their map placement in both creates and physics.
    mode_doors_placed: AtomicBool,
    /// Their scripts (`placed_script`).
    placed_scripts: PlacedScripts,
    /// Where a falling body dies on a map with neither damage areas nor
    /// kill volumes (`map_areas::kill_height`).
    kill_height: Option<f64>,
    /// [`map_areas::FALL_LIMIT`] below the map's lowest collision triangle:
    /// the safety net under the whole map (`map_areas` module notes).
    safety_net: f64,
    /// The match's value of the mode entity's component 114 field 9
    /// ([`crate::scene::mode_create`]), drawn once per match.
    mode_random: f32,
    /// The match's random table index (`STU_CBF6FF14`), drawn with
    /// `mode_random` ([`crate::scene::MatchDraws`]).
    match_seed: u16,
}

impl SceneAssets {
    /// Every asset a scene needs. The graph bundles are most of the load
    /// (their graphs parse on every thread), so the rest loads on a thread of
    /// its own beside them.
    pub fn load(runtime: impl AsRef<Path>) -> io::Result<Self> {
        let runtime = runtime.as_ref();
        let (scripts, assets) = std::thread::scope(|scope| {
            let assets = scope.spawn(|| Self::load_deferred(runtime));
            let scripts = Scripts::load(&runtime.join("data"));
            (scripts, joined(assets))
        });
        let assets = assets?;
        let _ = assets.scripts.set(scripts?);
        Ok(assets)
    }

    /// The assets without the graph bundles, which load the first time a
    /// scene is prepared or a graph asked for: for a lobby that may never
    /// open a world (27 of the matchmaker's 28 ported tests open none).
    pub fn load_deferred(runtime: impl AsRef<Path>) -> io::Result<Self> {
        let runtime = runtime.as_ref();
        let data = runtime.join("data");
        std::thread::scope(|scope| {
            // The map areas (11 MB of JSON) and the pose sets load beside the
            // rest.
            let map_areas = scope.spawn(|| MapAreaData::load(&data));
            let map_breakables = scope.spawn(|| MapBreakables::load(&data));
            let poses = scope.spawn(|| {
                crate::model_pose::body::PoseCatalog::load(data.join(crate::model_pose::body::PACK))
            });
            let codecs = Some(Arc::new(CodecTable::client()));
            let heroes = HeroCatalog::load(data.join("game_heroes_174.json"))?;
            // A body the movers or eyes don't list is the server's fallback
            // hero's (mover.py `SOLDIER_BODY`).
            let fallback = heroes
                .get(SOLDIER)
                .ok_or_else(|| invalid("the hero catalog has no Soldier: 76"))?
                .body;
            let stats = Arc::new(
                StatsCatalog::load(data.join("game_stats_174.json"))?
                    .with_rules(StatRules::load(data.join("game_stat_rules_174.json"))?),
            );
            let board = stats.board()?;
            let objectives = ObjectiveData::load(&data)?;
            Ok(Self {
                collision: runtime.join("collision"),
                runtime: runtime.to_path_buf(),
                build_collision: None,
                mode_props: read_mode_props(&data.join("collision_props_174.json"))?,
                scripts: OnceLock::new(),
                spawn_geometry: Arc::new(crate::spawn_geometry::SpawnGeometry::load(
                    data.join(crate::spawn_geometry::FILE),
                )?),
                codecs,
                owner_bodies: Mutex::default(),
                bot_unknowns: Unknowns::for_build(),
                player_unknowns: Unknowns::for_build(),
                seed: None,
                ult_generation: None,
                bots: BotCatalog::load(data.join("ai_spawners_174.json"))?,
                movers: Arc::new(MoverCatalog::load(
                    data.join("game_movers_174.json"),
                    fallback,
                )?),
                eyes: Arc::new(EyeCatalog::load(data.join("game_eyes_174.json"), fallback)?),
                hitboxes: Arc::new(HitboxCatalog::load(data.join("game_hitboxes_174.json"))?),
                bot_rigs: BotRigCatalog::load(data.join("game_bot_animation_174.json"))?,
                poses: Arc::new(joined(poses)?),
                respawns: RespawnTimes::load(data.join("game_respawns_174.json"))?,
                stats,
                board,
                heroes: Arc::new(heroes),
                modes: GameModes::load(data.join(MODES_FILE))?,
                objectives,
                ray_profiles: Arc::new(RayProfiles::load(data.join(RAY_PROFILES_FILE))?),
                map_areas: joined(map_areas)?,
                map_breakables: joined(map_breakables)?,
            })
        })
    }

    /// Draw each match's random values from `seed` with its map and
    /// ruleset instead of the OS's, so a test plays the same match each run
    /// ([`crate::scene::MatchDraws`]).
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }

    /// Build missing or outdated collision caches from the install.
    pub fn with_collision_build(mut self, build: Arc<CollisionBuild>) -> Self {
        self.build_collision = Some(build);
        self
    }

    /// Keep the collision caches in `folder` instead of the data's own.
    pub fn with_collision_folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.collision = folder.into();
        self
    }

    /// The graph-bundle part: loaded with the rest, or now when
    /// [`SceneAssets::load_deferred`] left it.
    fn scripts(&self) -> io::Result<&Scripts> {
        if let Some(scripts) = self.scripts.get() {
            return Ok(scripts);
        }
        let scripts = Scripts::load(&self.runtime.join("data"))?;
        Ok(self.scripts.get_or_init(|| scripts))
    }

    /// [`Self::scripts`] for the accessors: assets from
    /// [`SceneAssets::load`] always have them.
    fn loaded_scripts(&self) -> &Scripts {
        self.scripts()
            .unwrap_or_else(|error| panic!("the graph bundles can't be loaded: {error}"))
    }

    pub fn graphs(&self) -> &GraphStore {
        &self.loaded_scripts().graphs
    }

    pub fn heroes(&self) -> &HeroCatalog {
        &self.heroes
    }

    /// The bot graph bundle (`game_graphs_bots_174.json.gz`), when the data
    /// has one: the bots' bodies and their AI spawner graphs.
    pub fn bot_graphs(&self) -> Option<&GraphStore> {
        self.loaded_scripts().bot_graphs.as_deref()
    }

    /// How the bot scripts treat unknown statescript content. By default as
    /// every script does ([`Unknowns::for_build`]); the stock bot graphs
    /// need it tolerated, as the Python reference did.
    pub fn set_bot_unknowns(&mut self, unknowns: Unknowns) {
        self.bot_unknowns = unknowns;
    }

    /// How the players' body scripts treat unknown statescript content. By
    /// default as every script does ([`Unknowns::for_build`]); tests of a
    /// hero whose graphs still have gaps tolerate them as release builds do.
    pub fn set_player_unknowns(&mut self, unknowns: Unknowns) {
        self.player_unknowns = unknowns;
    }

    /// The ultimate generation variables of players' bodies, which `0B8B`
    /// scales its charge by: by default each hero's and mode's ruleset
    /// settings; tests of an ultimate fill it sooner.
    pub fn set_ult_generation(&mut self, variables: lucy_script::wire::Variables) {
        self.ult_generation = Some(variables);
    }

    /// Load the map before handing it to the worker. The render layouts and
    /// graph requirements are checked without blocking a game tick. A map's
    /// collision is built from the install when its caches are missing or
    /// outdated, which can take a while: callers prepare off the game thread
    /// (match.py `_refresh_collision`).
    pub fn prepare(&self, map: GameMap) -> io::Result<PreparedScene> {
        let scripts = self.scripts()?;
        let index = map.map_guid as u32;
        let path = self.collision.join(format!("{index:04X}.col"));
        let rays_path = self.collision.join(format!("{index:04X}.rays.col"));
        self.ensure_collision(&map, [&path, &rays_path])?;
        let cache = read_movement_cache(BufReader::new(File::open(path)?)).map_err(invalid)?;
        for (field, expected) in [("map", map.map_guid), ("chunk", chunk_guid(map.map_guid))] {
            if let Some(value) = cache.header.source.get(field) {
                if value.as_str().and_then(parse_guid) != Some(expected) {
                    return Err(invalid("movement cache identifies a different map"));
                }
            }
        }
        let empty = BTreeSet::new();
        let identifiers = self.mode_props.get(&map.mode_guid).unwrap_or(&empty);
        // The ray cache is of the movement cache's chunk (both are built
        // together).
        let ckey = cache
            .header
            .source
            .get("ckey")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| invalid("movement cache without its chunk's content key"))?
            .to_owned();
        let identity = RayCacheIdentity {
            map_guid: map.map_guid,
            collision_ckey: &ckey,
            placement_ckey: None,
            prop_records_sha256: None,
        };
        // Build the full ray view and consume that same validated input into
        // the canonical native world beside the legacy movement-ground view.
        let bodies = self.map_areas.placeable_bodies(&map, identifiers);
        let placeable_bodies: Vec<(u32, bool)> = bodies
            .iter()
            .map(|body| (body.entity(), body.team_wall))
            .collect();
        let moving_bodies: Vec<(usize, map_areas::MovingBody)> = bodies
            .iter()
            .enumerate()
            .filter_map(|(group, body)| Some((group, body.moving()?)))
            .collect();
        let door_bodies: Vec<(usize, u32, map_areas::DoorBody)> = bodies
            .iter()
            .enumerate()
            .filter_map(|(group, body)| Some((group, body.entity(), body.door()?)))
            .collect();
        let mut body_shapes = Vec::with_capacity(bodies.len());
        let mut model_queries = Vec::new();
        let mut query_bindings = Vec::new();
        for (group, body) in bodies.iter().enumerate() {
            let queries = body.query_parts(group)?;
            let shapes = body.shapes_with_queries(&queries).map_err(invalid)?;
            if !body.team_wall {
                query_bindings.extend(shapes.iter().enumerate().map(|(index, shape)| {
                    (
                        group,
                        shape.model_part().expect("authored mover source"),
                        index as u32,
                    )
                }));
            }
            body_shapes.push(shapes);
            model_queries.extend(queries);
        }
        query_bindings.extend(append_query_shapes(&mut body_shapes, &model_queries)?);
        // The breakable props are in no collision cache: they stand here,
        // on until their zones break.
        let mut breakables = self.map_breakables.prepare(map.map_guid, identifiers);
        let mut prop_receivers = Vec::new();
        let mut breaking: Vec<_> = bodies
            .iter()
            .enumerate()
            .flat_map(|(group, body)| breaking_parts(body.entity(), group, body.query_shapes()))
            .collect();
        for prop in breakables.client_made() {
            breaking.extend(breaking_parts(prop.entity, body_shapes.len(), prop.parts()));
            let (queries, shapes, bindings) = prop_shapes(prop, body_shapes.len())?;
            model_queries.extend(queries);
            body_shapes.push(shapes);
            query_bindings.extend(bindings);
            prop_receivers.push((prop.entity, prop.raycast_receiver));
        }
        let groups = body_shapes.len();
        let breaking: Vec<_> = breaking
            .into_iter()
            .map(|(entity, node, part)| breakables.register(entity, node, part))
            .collect();
        let (ground, contacts, navigation, rays) = std::thread::scope(|scope| {
            let native = scope.spawn(|| {
                let cache = read_ray_cache(BufReader::new(File::open(&rays_path)?), identity)
                    .map_err(invalid)?;
                let rays = CollisionScene::expanded_rays(&cache, identifiers, identity)
                    .map_err(invalid)?;
                let contacts = ContactWorld::from_full_ray_cache(cache, identifiers, identity)
                    .and_then(|world| world.with_switched(body_shapes))
                    .map(Arc::new)
                    .map_err(invalid)?;
                Ok::<_, io::Error>((contacts, rays))
            });
            let ground = CollisionScene::movement_probe(&cache, identifiers).map_err(invalid);
            let navigation = self.navigation(&map);
            let (contacts, rays) = joined(native)?;
            Ok::<_, io::Error>((ground, contacts, navigation, rays))
        })?;
        drop(cache);
        let ground = ground?;
        let query_parts = bodies
            .iter()
            .enumerate()
            .filter(|(_, body)| body.team_wall)
            .flat_map(|(group, body)| {
                let first = contacts.group_shapes(group).start;
                body.shape_categories()
                    .enumerate()
                    .map(move |(index, category)| (first + index as u32, body.entity(), category))
            })
            .collect();
        let receivers = bodies
            .iter()
            .map(|body| (body.entity(), body.raycast_receiver()))
            .chain(prop_receivers)
            .collect();
        let mut placeable_rays = PlaceableRays::new(
            Arc::clone(&contacts),
            Vec::new(),
            Vec::new(),
            model_queries,
            query_parts,
            receivers,
        );
        placeable_rays.bind_query_proxies(query_bindings);
        let placeable_rays = Arc::new(placeable_rays);
        for group in bodies.len()..groups {
            contacts.switch(group, true);
        }
        for ZonePart { group, part, on } in breaking {
            placeable_rays.set_model_part_enabled(group, part, on);
        }
        for (group, body) in bodies.iter().enumerate() {
            let first = contacts.group_shapes(group).start;
            placeable_rays.set_part_nodes(
                body.part_nodes()
                    .enumerate()
                    .map(|(index, node)| (first + index as u32, node)),
            );
            let pose = body.root_pose();
            placeable_rays.pose_frame(body.entity(), None, pose.root());
            for (node, frame) in pose.nodes() {
                placeable_rays.pose_frame(body.entity(), Some(node), frame);
            }
        }
        let contacts = Some(contacts);
        let rays = Arc::new(rays);
        let mut bots = self
            .bots
            .make(map.map_guid, |body| *self.movers.for_body(Some(body)));
        for bot in bots.iter_mut().filter(|bot| !bot.spawn.route.is_empty()) {
            if let Some(world) = &contacts {
                let category = mover_category(&map, bot.spawn.team);
                bot.attach_collision(
                    self.movers.for_body(Some(bot.spawn.body)),
                    Arc::clone(world),
                    category,
                );
            }
            if let Some(navigation) = &navigation {
                bot.attach_navigation(Arc::clone(navigation));
            }
        }
        for bot in &mut bots {
            if let Some(body) = self.bot_rigs.for_body(bot.spawn.body) {
                let fixed = self
                    .hitboxes
                    .for_body(bot.spawn.body)
                    .unwrap_or_else(|| Arc::from([]));
                bot.attach_animation(body, fixed);
            }
        }
        let map_rays = SceneRays::shared(
            &rays,
            &placeable_rays,
            &self.ray_profiles,
            self.map_areas.placement_regions(&map, identifiers),
            &self.spawn_geometry,
        );
        let bot_scripts = BotScripts::new(
            scripts.bot_graphs.clone(),
            self.codecs
                .clone()
                .unwrap_or_else(|| Arc::new(CodecTable::client())),
            self.bot_unknowns,
            &map,
            &bots,
            Arc::clone(&map_rays),
        );
        let controller = Controller::load(
            &scripts.graphs,
            map.mode_guid,
            map.ruleset,
            self.codecs
                .clone()
                .unwrap_or_else(|| Arc::new(CodecTable::client())),
        )?
        .with_unknowns(self.player_unknowns);
        let mode_ui = mode_ui(&scripts.graphs, map.mode_guid, &Variables::new())?;
        let initial_board =
            self.stats
                .component(&PlayerStats::default(), map.mode_guid, None, None);
        let map_mode = map.mode_guid;
        let draws = match self.seed {
            Some(seed) => crate::scene::MatchDraws::seeded(seed, map.map_guid, map.ruleset),
            None => crate::scene::MatchDraws::random(),
        };
        let mode_random = draws.mode_random;
        let mode_rules = scripts
            .mode_rules
            .rules(scripts.graphs.rulesets(), map.mode_guid)?;
        let objectives = self.objectives.map(&map)?;
        let spawn_rooms = self.map_areas.spawn_rooms(&map);
        let lethal_areas = self.map_areas.lethal_areas(&map, identifiers);
        let kill_volumes = self.map_areas.kill_volumes(&map);
        // The client shows a server-owned placeable only once the server
        // creates it.
        let server_placeables = self.map_areas.placed_scripts(&map, identifiers);
        let map_tags = self.map_areas.map_tags(&map, identifiers, &scripts.graphs);
        let lowest_spawn = map
            .spawns
            .iter()
            .chain(map.rooms.iter().map(|room| &room.spawn))
            .map(|spawn| spawn.position[1])
            .min_by(f64::total_cmp);
        let kill_height = lowest_spawn
            .filter(|_| lethal_areas.is_empty() && kill_volumes.is_empty())
            .and_then(|below| map_areas::kill_height(ground.triangles().triangles(), below));
        let safety_net = ground.triangles().lowest() - map_areas::FALL_LIMIT;
        // A mode that plays for objectives needs their data, checked here
        // rather than when the match begins: the flow's points, and the
        // payload's track.
        let tracks = map_areas::tracks(&map, &server_placeables);
        let trackless = map
            .objectives_of(ObjectiveKind::Payload)
            .any(|payload| !tracks.contains_key(&(0x8000_0000 | payload.placeable)));
        if trackless
            || Mode::of(map.mode_guid).is_some_and(Mode::has_objectives)
                && MatchFlow::new(
                    &map,
                    scripts.mode_graph_values,
                    mode_rules,
                    Arc::clone(&objectives),
                    Timers::default(),
                )
                .is_none()
        {
            return Err(invalid(format!(
                "{}: the objective data doesn't fit the map's objectives in mode {:016X}",
                map.name, map.mode_guid
            )));
        }
        let volumes: Arc<dyn EntityVolumes> = Arc::new(map_areas::MapVolumes::new(
            Arc::clone(&spawn_rooms),
            &map,
            &objectives,
            &server_placeables,
        ));
        let placed_scripts = PlacedScripts::new(
            Arc::clone(&scripts.graphs),
            map_mode,
            map.ruleset,
            mode_random,
            server_placeables.clone(),
            Arc::clone(&map_tags),
            self.map_areas.entity_references(&map, identifiers),
            Arc::clone(&map_rays),
            Arc::clone(&volumes),
            (map.map_guid, tracks),
        );
        let mut scene = PreparedScene {
            player_unknowns: self.player_unknowns,
            respawn: self.respawns.for_mode(map.mode_guid),
            map,
            ground,
            rays,
            placeable_rays,
            ray_profiles: Arc::clone(&self.ray_profiles),
            map_rays,
            contacts,
            controller,
            mode_ui,
            graphs: Arc::clone(&scripts.graphs),
            initial_board,
            bots,
            bot_scripts,
            script_anims: Arc::clone(&scripts.script_anims),
            movers: Arc::clone(&self.movers),
            eyes: Arc::clone(&self.eyes),
            hitboxes: Arc::clone(&self.hitboxes),
            heroes: Arc::clone(&self.heroes),
            pools: Arc::clone(&scripts.pools),
            stats: Arc::clone(&self.stats),
            board: self.board,
            owner_body_factory: None,
            owner_body_prepare: None,
            spawn_geometry: Arc::clone(&self.spawn_geometry),
            switch_notices: switch_notices(self.modes.get(map_mode)),
            navigation,
            paths: PathBudget::default(),
            mode_rules,
            mode_graph_values: scripts.mode_graph_values,
            objectives,
            spawn_rooms,
            volumes,
            lethal_areas,
            kill_volumes,
            kill_height,
            safety_net,
            mode_random,
            match_seed: draws.match_seed,
            placed_scripts,
            server_placeables,
            removed_placeables: Vec::new(),
            map_tags,
            body_tags: Arc::clone(&scripts.body_tags),
            placeable_bodies,
            moving_bodies: Arc::new(map_areas::MovingBodies::new(moving_bodies)),
            door_bodies,
            mode_doors_placed: AtomicBool::new(false),
            breakables,
        };
        scene.switch_placeable_bodies();
        scene.pose_moving_bodies(0);
        scene.pose_door_bodies();
        let mut factories = self
            .owner_bodies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scene.owner_body_prepare = factories
            .entry(scene.map.mode_guid)
            .or_insert_with(|| self.prepare_owner_body(scripts, &scene))
            .clone();
        scene.owner_body_factory = scene.owner_body_prepare.as_ref().map(|prepare| {
            let prepare = Arc::clone(prepare);
            Arc::new(move |hero: &Hero, spawn, map| {
                let factory = prepare(hero, hero.body, Some(spawn))?;
                let runtime: Box<dyn OwnerBodyRuntime> =
                    Box::new(factory.start_on(spawn, Some(map))?);
                Ok(Some(runtime))
            }) as Arc<OwnerBodyFactory>
        });
        Ok(scene)
    }

    /// Build the map's caches from the install when either is missing or of
    /// another version, one build at a time (collision.py `_read_cache`).
    /// Without an install the caches must be there already.
    fn ensure_collision(&self, map: &GameMap, paths: [&Path; 2]) -> io::Result<()> {
        let Some(build) = &self.build_collision else {
            return Ok(());
        };
        let ready = || {
            paths
                .iter()
                .all(|path| cache_version(path) == Some(VERSION))
        };
        if ready() {
            return Ok(());
        }
        // One cache build at a time in the process (collision.py
        // `_building`, a module lock), whichever assets ask, and one build of
        // a map at a time across processes (a lock file beside its caches):
        // sets that share a cache folder, as the tests' processes do, build a
        // missing map once rather than each into the same file.
        static BUILDING: Mutex<()> = Mutex::new(());
        let _building = BUILDING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fs::create_dir_all(&self.collision)?;
        let _lock = lock(
            &self
                .collision
                .join(format!("{:04X}.lock", map.map_guid as u32)),
        )?;
        if ready() {
            return Ok(());
        }
        let files = build(map.map_guid, &map.name)?;
        for (path, bytes) in paths.into_iter().zip([files.movement, files.rays]) {
            let temporary = path.with_extension(format!("col.{}.tmp", std::process::id()));
            fs::write(&temporary, bytes)?;
            fs::rename(&temporary, path)?;
        }
        Ok(())
    }

    /// The map's AI navigation, its AI cells attached (walks are searched
    /// over them); none when the data has no file for it, as derivations
    /// before version 7 (`lucy_physics::nav`).
    fn navigation(&self, map: &GameMap) -> Option<Arc<Navigation>> {
        match Navigation::load(nav::file(&self.runtime, map.map_guid)) {
            Ok(navigation) => Some(Arc::new(
                match AiCells::load(ai_cells::file(&self.runtime, map.map_guid)) {
                    Ok(cells) => navigation.with_ai_cells(cells),
                    Err(error) => {
                        eprintln!("{}: no AI cells ({error})", map.name);
                        navigation
                    }
                },
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                eprintln!("{}: no AI navigation ({error})", map.name);
                None
            }
        }
    }

    /// Every hero's owner body script, as Python's `BODY_SCRIPT_HEROES = None`
    /// (`ow174/game/match.py`) runs them all. Each hero's graphs are prepared
    /// the first time someone picks it, with that first spawn as the probe;
    /// a hero whose script can't start gets a body without one.
    fn prepare_owner_body(
        &self,
        scripts: &Scripts,
        scene: &PreparedScene,
    ) -> Option<Arc<OwnerBodyPrepare>> {
        let graphs = Arc::clone(&scripts.graphs);
        let pools = Arc::clone(&scripts.pools);
        let eyes = Arc::clone(&self.eyes);
        let player_unknowns = self.player_unknowns;
        let ult_generation = self.ult_generation.clone();
        let poses = Arc::clone(&self.poses);
        let hitboxes = Arc::clone(&self.hitboxes);
        let pose_source = move |name: &str, body: u64| {
            Some(Arc::new(crate::model_pose::body::PoseSource {
                pose: poses.body(body)?,
                rest: hitboxes.model_frames(body)?,
                catalog: Arc::clone(&poses),
                switches: crate::model_pose::body::NATIVE_SWITCHES,
                hit: hit_rig(&poses, &hitboxes, name, body),
            }))
        };
        let mode = scene.map.mode_guid;
        let ruleset = scene.map.ruleset;
        let mode_body = ModeBody {
            scripts: self
                .modes
                .get(mode)
                .into_iter()
                .flat_map(|mode| &mode.teams)
                .filter_map(|team| {
                    Some((
                        team.team,
                        u32::try_from(team.body? & 0xFFFF_FFFF_FFFF).ok()?,
                    ))
                })
                .collect(),
            // The Range's `13C0` holds its own `06FD` to every body.
            respawn_seconds: self
                .respawns
                .sent(mode)
                .filter(|_| !crate::mode_script::without_flow(mode))
                .map(|time| time.as_secs() as i64),
            team_sizes: crate::instance::team_entries(scene.map()),
        };
        let ready = self
            .codecs
            .clone()
            .ok_or_else(|| "the owner statescript codec table is unavailable".to_owned())
            .and_then(|codecs| {
                let on_fire = initial_on_fire(&scene.initial_board).ok_or_else(|| {
                    "the controller's initial on-fire flag is unavailable".to_owned()
                })?;
                Ok((codecs, on_fire))
            });
        let prepared = Mutex::new(HashMap::new());
        Some(Arc::new(move |hero, definition, probe| {
            let factory = prepared
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry((hero.guid, definition))
                .or_insert_with(|| {
                    let (codecs, on_fire) = ready.clone()?;
                    let factory = PlayerBodyFactory::prepare_definition(
                        Arc::clone(&graphs),
                        codecs,
                        mode,
                        ruleset,
                        hero,
                        definition,
                        pools.hero_pools(hero.guid),
                        on_fire,
                        BodyCombat {
                            eyes: eyes.for_body(definition),
                            pose: pose_source(&hero.name, definition),
                        },
                        player_unknowns,
                        ult_generation.clone(),
                        mode_body.clone(),
                        probe,
                    )
                    .map(Arc::new)
                    .map_err(|error| error.to_string());
                    if let Err(reason) = &factory {
                        eprintln!("{} owner statescript unavailable ({reason})", hero.name);
                    }
                    factory
                })
                .clone()
                .map_err(|reason| io::Error::new(io::ErrorKind::Unsupported, reason))?;
            Ok(factory)
        }))
    }
}

impl PreparedScene {
    pub fn map(&self) -> &GameMap {
        &self.map
    }

    /// Whether the mode posts hero switches in the chat (notices.py).
    pub fn switch_notices(&self) -> bool {
        self.switch_notices
    }

    pub fn movement_ready(&self) -> bool {
        self.contacts.is_some()
    }

    pub(crate) fn movement_index(&self) -> &TriangleIndex {
        self.ground.triangles()
    }

    /// The body's mover at the player's spawn point: the team's `number`-th,
    /// side by side when the team has fewer points (match.py Player.spawn),
    /// in the spawn rooms the match flow names (`GameMap::spawn_point_in`).
    pub(crate) fn player_spawn_mover(
        &self,
        body: u64,
        team: u8,
        number: usize,
        room: SpawnChoice,
    ) -> io::Result<Mover> {
        let (position, yaw) = self
            .map
            .spawn_point_in(team, number, room)
            .ok_or_else(|| invalid("no spawn for the selected hero"))?;
        let yaw = (yaw * 65536.0 / 360.0).round_ties_even() as i32;
        self.player_mover_at(body, team, position, yaw)
    }

    /// The body's mover with its feet at `position`, facing `yaw` (1/65536
    /// turns).
    pub(crate) fn player_mover_at(
        &self,
        body: u64,
        team: u8,
        position: [f64; 3],
        yaw: i32,
    ) -> io::Result<Mover> {
        let contacts = self.contacts.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "the scene has no native player collision",
            )
        })?;
        Mover::new(
            *self.movers.for_body(Some(body)),
            Arc::clone(contacts),
            position,
            yaw,
            mover_category(&self.map, team),
        )
        .map(|mover| {
            mover
                .with_navigation(self.navigation.clone())
                .with_death_zones(Some(Arc::new(map_areas::DeathZones {
                    kill_height: self.kill_height,
                    areas: Arc::clone(&self.lethal_areas),
                })))
                .with_platform_clock(Some(
                    Arc::clone(&self.moving_bodies) as Arc<dyn PlatformClock>
                ))
        })
        .map_err(invalid)
    }

    /// Whether feet at `position` are in one of `team`'s spawn rooms now
    /// (`map_areas::in_spawn_room`); `None` when the team has no room on
    /// the map.
    pub fn in_spawn_room(&self, team: u8, room: SpawnChoice, position: [f64; 3]) -> Option<bool> {
        map_areas::in_spawn_room(&self.spawn_rooms, &self.map, team, room, position)
    }

    /// Whether the environment kills a living body whose capsule centre is
    /// at `centre`, `above_feet` over its feet (`map_areas` module notes):
    /// in a lethal damage area of the mode or a kill volume of the map, on
    /// the catch floor of a map with neither, or in the safety net far
    /// below the whole map.
    pub fn fell_out(&self, centre: [f64; 3], above_feet: f64) -> Option<FellOut> {
        if self.lethal_areas.iter().any(|area| area.contains(centre))
            || self
                .kill_volumes
                .iter()
                .any(|volume| volume.contains(centre))
            || self
                .kill_height
                .is_some_and(|height| map_areas::caught(height, centre[1], above_feet))
        {
            Some(FellOut::Environment)
        } else if centre[1] < self.safety_net {
            Some(FellOut::BelowMap)
        } else {
            None
        }
    }

    /// The height of the map's catch floor, if it has one.
    pub fn kill_height(&self) -> Option<f64> {
        self.kill_height
    }

    /// The player body for `hero`, its scripts meeting this map
    /// ([`Self::body_map`]).
    pub(crate) fn owner_body_runtime(
        &self,
        hero: &Hero,
        spawn: OwnerBodySpawn,
    ) -> io::Result<Option<Box<dyn OwnerBodyRuntime>>> {
        self.owner_body_factory
            .as_ref()
            .map_or(Ok(None), |factory| factory(hero, spawn, self.body_map()))
    }

    /// Adopt an existing actor's live graphs and native facts, using the
    /// actor's actual definition rather than the source hero's default body.
    pub fn adopt_owner_body_runtime(
        &self,
        hero: &Hero,
        spawn: OwnerBodySpawn,
        actor: crate::spawned::Actor,
    ) -> io::Result<Box<dyn OwnerBodyRuntime>> {
        let prepare = self.owner_body_prepare.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "the owner body services are unavailable",
            )
        })?;
        let factory = prepare(hero, actor.creation.definition, None)?;
        Ok(Box::new(factory.adopt_actor(
            spawn,
            actor,
            Some(self.body_map()),
        )?))
    }

    /// The controlled body's hero, separate from the controller's selected
    /// hero. Native definitions without hero metadata inherit their source.
    pub fn owner_body_hero(&self, definition: u64, source_hero: u64) -> io::Result<u64> {
        let body = self
            .graphs
            .bodies()
            .get(&definition)
            .or_else(|| self.graphs.entity_body(definition))
            .ok_or_else(|| invalid("the possessed body definition is unavailable"))?;
        definition_hero(body, source_hero)
    }

    /// The map as a player body's scripts meet it: its collision for their
    /// ray casts, its tagged entities for their tag queries and the areas
    /// of its rooms and capture points.
    pub fn body_map(&self) -> BodyMap {
        BodyMap {
            rays: self.map_rays(),
            tags: self.map_tags(),
            volumes: Arc::clone(&self.volumes),
        }
    }

    /// The map's collision as the scripts' ray casts meet it.
    pub fn map_rays(&self) -> Arc<dyn MapRays> {
        Arc::clone(&self.map_rays)
    }

    /// The map's entities with target tags in this mode, for the scripts'
    /// tag queries.
    pub fn map_tags(&self) -> Arc<MapTags> {
        Arc::clone(&self.map_tags)
    }

    /// The target tags of body definition `body` (a hero's or a bot's);
    /// None when the data doesn't give them.
    pub fn body_tags(&self, body: u64) -> Option<Arc<BTreeSet<u64>>> {
        self.body_tags.get(&body).cloned()
    }

    /// The model hardpoints of body definition `body` in its frame (a
    /// hero's or a bot's, `game_hitboxes_174.json`); None when the data
    /// gives none.
    pub fn body_hardpoints(&self, body: u64) -> Option<Arc<Hardpoints>> {
        self.hitboxes.hardpoints(body)
    }

    /// The single shared skeleton source which places this body's hit shapes.
    pub fn body_model_frames(&self, body: u64) -> Option<Arc<lucy_script::expr::ModelFrames>> {
        self.hitboxes.model_frames(body)
    }

    /// The body's derived first-person profile, without fallback-hero eyes.
    pub(crate) fn body_eyes(&self, body: u64) -> Option<lucy_content::heroes::Eyes> {
        self.eyes.get(body)
    }

    pub fn heroes(&self) -> &HeroCatalog {
        &self.heroes
    }

    /// The mode's respawn time for heroes (combat.py `respawn_seconds`).
    pub fn respawn_time(&self) -> Duration {
        self.respawn
    }

    pub(crate) fn player_unknowns(&self) -> Unknowns {
        self.player_unknowns
    }

    /// The match's value of the mode entity's component 114 field 9, which
    /// `STU_B182C5C9` reads ([`crate::scene::mode_create`]).
    pub fn mode_random(&self) -> f32 {
        self.mode_random
    }

    /// The match's random table index (`STU_CBF6FF14`), drawn once with
    /// [`Self::mode_random`].
    pub fn match_seed(&self) -> u16 {
        self.match_seed
    }

    /// The rules of the mode's match flow (`mode_rules_data`).
    pub fn mode_rules(&self) -> ModeRules {
        self.mode_rules
    }

    /// The map's objective data (`objective_data`).
    pub fn map_objectives(&self) -> Arc<MapObjectives> {
        Arc::clone(&self.objectives)
    }

    /// A body's mover settings.
    pub(crate) fn mover(&self, body: u64) -> &MoverSettings {
        self.movers.for_body(Some(body))
    }

    pub fn pools(&self) -> &PoolCatalog {
        &self.pools
    }

    pub fn controller(&self) -> &Controller {
        &self.controller
    }

    pub fn mode_ui(&self) -> &BitWriter {
        &self.mode_ui
    }

    /// A full frame of the game mode entity carrying the variables the
    /// match flow publishes, such as the clock v1303 (match.py
    /// `_send_countdown`, combat.py `mode_frame`).
    pub fn mode_frame(&self, variables: &Variables) -> io::Result<BitWriter> {
        mode_ui(&self.graphs, self.map.mode_guid, variables)
    }

    /// The map's server placeables in this mode with their script data, in
    /// create order.
    pub fn server_placeables(&self) -> &[Arc<PlacedScript>] {
        &self.server_placeables
    }

    /// The server placeables' scripts.
    pub fn placed_scripts(&self) -> &PlacedScripts {
        &self.placed_scripts
    }

    /// Remove the server placeables whose identifier 2 is `identifier`, as
    /// a mode graph's `STU_A3DC6A25` does (`0CBB` st34: the health packs,
    /// `2AB0.01C`, when the ruleset turns them off): their scripts end, a
    /// client whose world starts later doesn't get them, and each client's
    /// delivery drops what it hasn't sent of them
    /// ([`Self::removed_placeables`]). A client that holds one already
    /// removes it itself when it runs the state.
    pub fn remove_placeables(&mut self, identifier: u64) {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.server_placeables)
            .into_iter()
            .partition(|placed| placed.second_identifier == Some(identifier));
        self.server_placeables = kept;
        for placed in gone {
            self.placed_scripts.remove(placed.entity());
            self.placeable_rays.remove_entity_frames(placed.entity());
            self.removed_placeables.push(placed.entity());
        }
        self.switch_placeable_bodies();
    }

    /// The server placeables removed so far ([`Self::remove_placeables`]).
    pub fn removed_placeables(&self) -> &[u32] {
        &self.removed_placeables
    }

    /// The spawn rooms the mode holds now the mode's message for, in the
    /// mode graph's place (`choice`: each team's current spawn, the match
    /// flow's; [`map_areas::room_holds`]).
    pub fn room_holds(&self, choice: impl Fn(u8) -> SpawnChoice) -> Vec<(u32, Option<u8>)> {
        map_areas::room_holds(&self.spawn_rooms, &self.map, choice)
    }

    /// Start the server placeables' scripts at the first call, give the
    /// spawn rooms `holds` (none where the mode graph sends its `0724`
    /// itself; else [`Self::room_holds`]) the mode's message, then advance
    /// them to `tick`. A placeable that removed itself (a health pack the
    /// ruleset turns off, `0046`) goes as [`Self::remove_placeables`]'
    /// do. The placeables' models then stand as their scripts say
    /// ([`Self::switch_placeable_bodies`]).
    pub fn advance_placed(&mut self, tick: u32, holds: &[(u32, Option<u8>)]) {
        self.placed_scripts.advance(tick, holds);
        self.moving_bodies.record_tracks(
            &self.server_placeables,
            self.placed_scripts.world(),
            f64::from(tick) * TICK_PERIOD.as_secs_f64(),
        );
        let removed = self.placed_scripts.take_removed();
        if !removed.is_empty() {
            self.server_placeables
                .retain(|placed| !removed.contains(&placed.entity()));
            for &entity in &removed {
                self.placeable_rays.remove_entity_frames(entity);
            }
            self.removed_placeables.extend(removed);
        }
        self.switch_placeable_bodies();
        self.pose_moving_bodies(tick);
        self.pose_door_bodies();
    }

    /// Finalize the selected runner's door placement before any creates go.
    /// The shared contact/ray worlds remain the same objects.
    pub(crate) fn set_mode_door_placement(&self, place_doors: bool) {
        self.mode_doors_placed.store(place_doors, Ordering::Relaxed);
        self.pose_door_bodies();
    }

    /// Put each door's parts at their root and, where animated, on the
    /// clip its script plays ([`map_areas::door_play`]).
    fn pose_door_bodies(&self) {
        let Some(contacts) = &self.contacts else {
            return;
        };
        let world = self.placed_scripts.world();
        let place_doors = self.mode_doors_placed.load(Ordering::Relaxed);
        for (group, entity, body) in &self.door_bodies {
            let play = map_areas::door_play(world.and_then(|world| world.entity(*entity)));
            let first = contacts.group_shapes(*group).start;
            let pose = body.pose(play, place_doors);
            let moves = pose.physical().map(|(index, frame)| (first + index, frame));
            contacts
                .place(moves)
                .expect("a door's parts are moving shapes at finite frames");
            self.publish_model_pose(*group, *entity, &pose);
        }
    }

    /// A shot or projectile hit `node` of the placed model `entity`: what it
    /// breaks changes its shapes, for the movers and the next shots.
    pub(crate) fn map_impact(&mut self, entity: u32, node: u32, impact: PhysicalImpact) {
        for ZonePart { group, part, on } in self.breakables.impact(entity, node, impact) {
            self.placeable_rays.set_model_part_enabled(group, part, on);
        }
    }

    /// The alive bits of the map's breakable props, for every client.
    pub fn map_bits(&self) -> Option<lucy_wire::entity::MapBits<'_>> {
        self.breakables.alive()
    }

    /// Turn each server placeable's model on in the movers' world while
    /// its placeable stands (not removed); a team wall only while its
    /// script runs `0FA8`'s state 3 ([`map_areas::team_wall_on`]).
    fn switch_placeable_bodies(&self) {
        let Some(contacts) = &self.contacts else {
            return;
        };
        let world = self.placed_scripts.world();
        for (group, &(entity, team_wall)) in self.placeable_bodies.iter().enumerate() {
            let on = if team_wall {
                map_areas::team_wall_on(world.and_then(|world| world.entity(entity)))
            } else {
                !self.removed_placeables.contains(&entity)
            };
            contacts.switch(group, on);
        }
    }

    /// Put the placeables' moving shapes where a client without view delay
    /// has them at `tick` (the AI and the bots move then; [`idle_clock`]).
    fn pose_moving_bodies(&self, tick: u32) {
        let time = idle_clock(tick);
        self.pose_moving_at(time, f64::from(time));
    }

    /// Put the placeables' moving shapes where a player's client had them
    /// as it predicted `command`: the idle animations at the command's
    /// view time, its frame less its view delay (`Command::view_delay`,
    /// the time of the client's interpolation clock `0x7FF789D287F0`,
    /// which times the idle animations; refs `MapEntities.md` "MapAnim"),
    /// the paths at [`path_clock`].
    pub fn pose_moving_for(&self, command: &Command, quanta: u32) {
        if self.moving_bodies.is_empty() {
            return;
        }
        let frame = f64::from(command.frame) * TICK_PERIOD.as_secs_f64();
        let idle = (frame - command.view_delay(quanta)) as f32;
        self.pose_moving_at(idle, path_clock(command, quanta));
    }

    /// Put the placeables' moving shapes where their idle animations have
    /// them at the idle clock's `idle` and their paths at the path clock's
    /// `path` ([`map_areas::MovingBody`]).
    fn pose_moving_at(&self, idle: f32, path: f64) {
        let Some(contacts) = &self.contacts else {
            return;
        };
        for (group, entity, pose) in self.moving_bodies.pose(idle, path) {
            let first = contacts.group_shapes(group).start;
            let moves = pose.physical().map(|(index, frame)| (first + index, frame));
            contacts
                .place(moves)
                .expect("a moving body's shapes are moving shapes at finite frames");
            self.publish_model_pose(group, entity, &pose);
        }
    }

    fn publish_model_pose(&self, group: usize, entity: u32, pose: &map_areas::BodyPose<'_>) {
        if self.removed_placeables.contains(&entity) {
            return;
        }
        self.placeable_rays
            .pose_models(pose.queries().map(|(part, frame)| (group, part, frame)));
        self.placeable_rays.pose_frame(entity, None, pose.root());
        for (node, frame) in pose.nodes() {
            self.placeable_rays.pose_frame(entity, Some(node), frame);
        }
    }

    /// The server placeables whose models stop the mover: each one's
    /// entity, whether it is a team wall and whether it stands in the
    /// movers' world now.
    pub fn placeable_bodies(&self) -> impl Iterator<Item = (u32, bool, bool)> + '_ {
        self.placeable_bodies
            .iter()
            .enumerate()
            .map(|(group, &(entity, team_wall))| {
                let on = self
                    .contacts
                    .as_ref()
                    .is_some_and(|contacts| contacts.is_on(group));
                (entity, team_wall, on)
            })
    }

    /// The placed scripts' game messages the match hasn't taken yet
    /// ([`Self::take_placed_messages`]).
    pub fn placed_messages(&self) -> &[GameMessage] {
        self.placed_scripts.messages()
    }

    /// The placed scripts' game messages and message ends since the last
    /// call, for the match to route ([`crate::messages`]).
    pub fn take_placed_messages(&mut self) -> (Vec<GameMessage>, Vec<MessageEnd>) {
        self.placed_scripts.take_messages()
    }

    /// The placed scripts' held sends' new parameters since the last call
    /// ([`crate::messages::deliver_updates`]).
    pub fn take_placed_message_updates(&mut self) -> Vec<GameMessage> {
        self.placed_scripts.take_message_updates()
    }

    /// The player and first body the next dummy bot the placed scripts
    /// make gets ([`PlacedScripts::set_next_dummy`]).
    pub fn set_next_dummy(&mut self, next: Option<NextDummy>) {
        self.placed_scripts.set_next_dummy(next);
    }

    /// The dummy bots the placed scripts made or removed since the last
    /// call, for the match to make or remove.
    pub fn take_dummy_changes(&mut self) -> Vec<DummyChange> {
        self.placed_scripts.take_dummy_changes()
    }

    /// The scope instances the placed scripts opened or closed on their
    /// targets since the last call ([`PlacedScripts::take_scope_changes`]).
    pub fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        self.placed_scripts.take_scope_changes()
    }

    /// The match opened a placed script's scope instance
    /// ([`PlacedScripts::scope_opened`]).
    pub fn scope_opened(&mut self, source: ScopeSource, target: u32, instance: u16) {
        self.placed_scripts.scope_opened(source, target, instance);
    }

    /// A player's scope instance set a variable of a placed script's scope
    /// state's instance ([`PlacedScripts::set_parent_variable`]).
    pub fn set_parent_variable(&mut self, write: &ParentWrite) {
        self.placed_scripts.set_parent_variable(write);
    }

    /// The scene's entities that take game messages at world tick `tick`
    /// ([`crate::messages`]): the Training Bots and the placed scripts.
    pub fn message_recipients(&mut self, tick: u32) -> (Bots<'_>, &mut PlacedScripts) {
        (
            Bots {
                scripts: &mut self.bot_scripts,
                tick,
            },
            &mut self.placed_scripts,
        )
    }

    /// The bodies the placeables' target searches can find from now on
    /// (`Combat::target_candidates`).
    pub fn set_placed_target_candidates(&mut self, candidates: &[TargetCandidate]) {
        self.placed_scripts.set_target_candidates(candidates);
    }

    /// Variables of every native Training Bot and map placeable script.
    pub fn entity_variables(&self) -> Vec<(u32, Variables)> {
        let mut variables = self.placed_scripts.entity_variables();
        variables.extend(self.bot_scripts.entity_variables());
        variables
    }

    pub fn set_foreign_variables(&mut self, variables: &Arc<[(u32, Variables)]>) {
        self.bot_scripts.set_foreign_variables(variables);
        self.placed_scripts.set_foreign_variables(variables);
    }

    /// The mode entity's variables as the mode's graph keeps them, for the
    /// placed scripts that read them (`PlacedScripts::set_mode_variables`).
    pub fn set_placed_mode_variables(&mut self, variables: &Variables) {
        self.placed_scripts.set_mode_variables(variables);
    }

    /// The pickups the server placeables hold now (the health packs), for
    /// the bodies' searches ([`PlacedScripts::pickups`]).
    pub fn pickups(&self) -> Vec<lucy_script::vm::Pickup> {
        self.placed_scripts.pickups()
    }

    /// The health changes the server placeables made since the last call
    /// (a health pack's heal), for the match's health code.
    pub fn take_placed_health_changes(&mut self) -> Vec<lucy_script::vm::HealthChange> {
        self.placed_scripts.take_health_changes()
    }

    /// The auras the server placeables put on bodies or took off since the
    /// last call (a capture point's area aura), for the bodies' scripts.
    pub fn take_placed_aura_changes(&mut self) -> Vec<lucy_script::vm::AuraChange> {
        self.placed_scripts.take_auras()
    }

    /// The statescript graphs, for runs outside the scene (the mode graph).
    pub fn shared_graphs(&self) -> Arc<GraphStore> {
        Arc::clone(&self.graphs)
    }

    /// The statescript graphs and the data loaded with them.
    pub fn graphs(&self) -> &GraphStore {
        &self.graphs
    }

    /// The mode graphs' values the match flow uses (the wait after a
    /// round, the overtime fuse, Control's capture times).
    pub fn mode_graph_values(&self) -> ModeGraphValues {
        self.mode_graph_values
    }

    pub fn bots(&self) -> &[Bot] {
        &self.bots
    }

    pub fn bots_mut(&mut self) -> &mut [Bot] {
        &mut self.bots
    }

    /// The living training bots' capsules where they are now, with their
    /// teams and entities (`Bot::capsule`), for the bodies they block
    /// (`replication::blockers`).
    pub fn bot_capsules(&self) -> impl Iterator<Item = (u8, u32, CapsulePose)> + '_ {
        self.bots.iter().filter_map(|bot| {
            let capsule = bot.capsule(self.mover(bot.spawn.body))?;
            Some((bot.spawn.team, bot.entity, capsule))
        })
    }

    /// A bot's body as a target: the capsule of its mover's standing height
    /// and radius (combat.py `_targets`), facing its yaw as the clients see
    /// it, hit by its body's shapes when the data has them: its physics
    /// body's fixed ones ([`crate::hitboxes`]), and with a rig its hit
    /// list's posed this tick ahead of them ([`crate::bot_animation`]).
    pub(crate) fn bot_target(&self, bot: &Bot) -> crate::hitscan::TargetPose {
        Self::target_bot(&self.movers, &self.hitboxes, bot)
    }

    fn target_bot(
        movers: &MoverCatalog,
        hitboxes: &HitboxCatalog,
        bot: &Bot,
    ) -> crate::hitscan::TargetPose {
        let settings = movers.for_body(Some(bot.spawn.body));
        crate::hitscan::TargetPose {
            feet: bot.position,
            height: settings.stand_height,
            radius: settings.stand_radius,
            eye: crate::bots::BOT_EYE,
            yaw: bot.facing(),
            shapes: bot
                .posed_shapes()
                .or_else(|| hitboxes.for_body(bot.spawn.body))
                .map(HitShapes::Placed),
        }
    }

    /// The Tab board catalog (stats.py).
    pub fn stats(&self) -> &StatsCatalog {
        &self.stats
    }

    /// The stats the server counts for each player.
    pub fn board_stats(&self) -> &BoardStats {
        &self.board
    }

    pub(crate) fn spawn_geometry(&self) -> &Arc<crate::spawn_geometry::SpawnGeometry> {
        &self.spawn_geometry
    }

    pub(crate) fn ray_body_mask(&self, profile: Option<u64>) -> u16 {
        self.ray_profiles.body_mask(profile)
    }

    /// The filter bits of the entities a ray of the profile passes
    /// ([`RayProfiles::deny_mask`]).
    pub(crate) fn ray_deny_mask(&self, profile: Option<u64>) -> u64 {
        self.ray_profiles.deny_mask(profile)
    }

    /// A player's body as a target (combat.py `_targets`), with the shapes
    /// of a body the server does not pose: standing, the definition's own
    /// hit shapes in the model's rest pose (`game_hitboxes_174.json`),
    /// turned by the body's yaw (movement units, 65536 a turn); crouched, or
    /// a definition without shapes, a capsule from the feet with the mover's
    /// standing radius (the rest pose cannot follow a crouch), critical from
    /// the eye less 0.2 m. A body with a live pose gets its posed shapes
    /// instead ([`crate::replication::WorldDelivery::combat_target`],
    /// [`crate::model_pose::hit`]).
    pub(crate) fn body_target(
        &self,
        body: u64,
        feet: [f64; 3],
        yaw: i32,
        crouched: bool,
    ) -> crate::hitscan::TargetPose {
        let settings = self.movers.for_body(Some(body));
        crate::hitscan::TargetPose {
            feet,
            height: if crouched {
                settings.crouch_height
            } else {
                settings.stand_height
            },
            radius: settings.stand_radius,
            eye: self.eyes.for_body(body).height(crouched),
            yaw: f64::from(yaw) * std::f64::consts::TAU / 65_536.0,
            shapes: (!crouched)
                .then(|| self.hitboxes.for_body(body))
                .flatten()
                .map(HitShapes::Placed),
        }
    }

    /// How far along a shot or a projectile's sweep the map's collision
    /// first stops it: the ray cache's shapes whose masks share a bit with
    /// the map mask of the volley's ray profile (`profile`, its
    /// `m_C1903771`; [`RayProfiles::map_mask`]). The movement hull alone
    /// let shots through every shape the mover doesn't meet, the visual
    /// detail (refs report `WeaponRays.md`; Python queried the movement
    /// geometry, combat.py `ray_world`).
    pub(crate) fn hitscan_wall(
        &self,
        origin: [f64; 3],
        direction: [f64; 3],
        reach: f64,
        profile: Option<u64>,
    ) -> Result<Option<f64>, lucy_physics::collision::index::IndexError> {
        self.projectile_wall(origin, direction, reach, profile, MapShape::Ray)
            .map(|hit| {
                if let Some(hit) = &hit {
                    tracing::debug!(
                        target: "lucy::hits",
                        ?origin,
                        ?direction,
                        ?profile,
                        distance = hit.distance,
                        point = ?hit.point,
                        "hitscan stopped by map geometry"
                    );
                }
                hit.map(|hit| hit.distance)
            })
    }

    /// [`Self::hitscan_wall`] with the obstacle witness and normal, using
    /// the requested legacy ray, native projectile point or sphere policy.
    pub(crate) fn projectile_wall(
        &self,
        origin: [f64; 3],
        direction: [f64; 3],
        reach: f64,
        profile: Option<u64>,
        shape: MapShape,
    ) -> Result<Option<WallHit>, lucy_physics::collision::index::IndexError> {
        Self::query_projectile(
            &self.rays,
            &self.placeable_rays,
            &self.ray_profiles,
            origin,
            direction,
            reach,
            profile,
            shape,
        )
    }

    /// Borrow the independent query and bot VM fields together. Weapon
    /// predicates can read live bot worlds between collision queries.
    pub(crate) fn projectile_rays_and_bots(
        &mut self,
    ) -> (
        impl crate::projectile_flight::MapRay + '_,
        &mut BotScripts,
        &[Bot],
        impl Fn(&Bot) -> crate::hitscan::TargetPose + '_,
    ) {
        let rays = &self.rays;
        let placeables = &self.placeable_rays;
        let profiles = &self.ray_profiles;
        let movers = &self.movers;
        let hitboxes = &self.hitboxes;
        (
            move |origin, direction, reach, profile, shape| {
                Self::query_projectile(
                    rays, placeables, profiles, origin, direction, reach, profile, shape,
                )
            },
            &mut self.bot_scripts,
            &self.bots,
            move |bot| Self::target_bot(movers, hitboxes, bot),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn query_projectile(
        rays: &CollisionScene,
        placeables: &PlaceableRays,
        profiles: &RayProfiles,
        origin: [f64; 3],
        direction: [f64; 3],
        reach: f64,
        profile: Option<u64>,
        shape: MapShape,
    ) -> Result<Option<WallHit>, lucy_physics::collision::index::IndexError> {
        let mask = profiles.map_mask(profile);
        let body_mask = profiles.body_mask(profile);
        let hit_shapes = profiles.meets_bodies(profile);
        let hit = match shape {
            MapShape::Ray => placeables.cast_ray_contact(
                rays, None, origin, direction, reach, mask, body_mask, hit_shapes,
            ),
            MapShape::ProjectilePoint => placeables.cast_ray_including_origin_contact(
                rays, None, origin, direction, reach, mask, body_mask, hit_shapes,
            ),
            MapShape::Sphere(radius) => {
                let start = origin.map(|component| component as f32);
                let end = std::array::from_fn(|k| (origin[k] + direction[k] * reach) as f32);
                return placeables
                    .sweep_sphere_contact(
                        rays,
                        None,
                        start,
                        end,
                        radius as f32,
                        mask,
                        body_mask,
                        hit_shapes,
                    )
                    .map(|hit| {
                        hit.map(
                            |MapContact {
                                 hit, entity, node, ..
                             }| WallHit {
                                distance: f64::from(hit.fraction) * reach,
                                point: hit.point.map(f64::from),
                                normal: hit.normal.map(f64::from),
                                entity,
                                node,
                            },
                        )
                    });
            }
        };
        hit.map(|hit| {
            hit.map(
                |MapContact {
                     hit, entity, node, ..
                 }| WallHit {
                    distance: hit.distance,
                    point: hit.point,
                    normal: hit.normal,
                    entity,
                    node,
                },
            )
        })
    }

    /// Whether a shot or a projectile's sweep of the volley's ray profile
    /// meets the living bodies ([`RayProfiles::meets_bodies`]): one whose
    /// profile doesn't test the bodies' hit shapes passes them all.
    pub(crate) fn ray_meets_bodies(&self, profile: Option<u64>) -> bool {
        self.ray_profiles.meets_bodies(profile)
    }

    /// The map's AI navigation, if the data has it.
    pub fn navigation(&self) -> Option<&Navigation> {
        self.navigation.as_deref()
    }

    /// The path work the room's walkers share this tick
    /// ([`crate::navigate::PathBudget`]): the bots' walks take theirs first
    /// ([`Self::step_bots`]), the AI heroes the rest.
    pub fn path_budget(&self) -> &PathBudget {
        &self.paths
    }

    /// Whether a hero body `body` (the movers' fallback body when none) of
    /// team `team` walks straight from one floor point to another: its
    /// standing capsule on the map's collision with the team's mask, and
    /// floor under every step ([`crate::navigate::walkable`]); every walk,
    /// without player collision. An AI hero's walks are made with it
    /// ([`crate::ai::Senses::walkable`]).
    pub fn walk_test(
        &self,
        body: Option<u64>,
        team: u8,
    ) -> impl Fn([f64; 3], [f64; 3]) -> bool + '_ {
        let settings = self.movers.for_body(body);
        let category = mover_category(&self.map, team);
        let capsule = self.contacts.as_ref().map(|world| {
            (
                standing_body(settings, Arc::clone(world), [0.0; 3], category),
                pogo(settings, false) as f32,
            )
        });
        let ground = ground_height(self.ground.triangles(), self.contacts.as_deref(), category);
        move |from, to| {
            capsule.as_ref().is_none_or(|(capsule, lift)| {
                crate::navigate::walkable(capsule, *lift, &ground, from, to)
            })
        }
    }

    /// Whether nothing of the map's collision stands between two points,
    /// as a hitscan shot from one to the other sees it (an AI's line of
    /// sight): a shot of a volley that names no ray profile, as most
    /// heroes' main weapons do.
    pub fn line_of_sight(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        let delta = [0, 1, 2].map(|axis| to[axis] - from[axis]);
        let reach = (delta[0].powi(2) + delta[1].powi(2) + delta[2].powi(2)).sqrt();
        if reach < 1e-6 {
            return true;
        }
        let direction = delta.map(|value| value / reach);
        matches!(self.hitscan_wall(from, direction, reach, None), Ok(None))
    }

    /// One more bot gets its script (match.py `update`: one per update,
    /// within the loading window), then the motions the scripts began last
    /// tick (a velocity action, `STU_FF3471E9`) put their bots on their
    /// movers ([`Bot::start_motions`]), the knocked or moved bots fly
    /// ([`Bot::fly`]), the others walk to the point their scripts ask for
    /// (the patrol `0B8E`; a walk that ended goes back to the script, which
    /// takes it when it next runs), and the live ones are posed
    /// ([`crate::bot_animation`]), by what their scripts asked as of their
    /// last run. The living players' bodies (`players`: each one's team,
    /// capsule, where his commands so far left it, and whether it is in
    /// both team categories) block the bots of the other teams
    /// ([`crate::replication::blocks`], [`Bot::set_peers`]).
    pub fn step_bots(&mut self, tick: u32, players: &[(u8, CapsulePose, bool)]) {
        self.bot_scripts.prepare_next(&self.bots, tick);
        let floor = self.ground.triangles();
        let free_for_all = self.map.free_for_all;
        for (slot, bot) in self.bots.iter_mut().enumerate() {
            let team = bot.spawn.team;
            bot.set_peers(
                players
                    .iter()
                    .filter(|&&(player, _, both_teams)| {
                        crate::replication::blocks(free_for_all, team, player, both_teams)
                    })
                    .map(|&(_, capsule, _)| capsule),
            );
            let modifiers = self.bot_scripts.movement_modifiers(slot, bot.entity);
            let motions = self.bot_scripts.take_motions(slot, bot.entity);
            if !motions.is_empty() {
                let mover = bot_mover(self.contacts.as_ref(), &self.movers, &self.map, bot, tick);
                bot.start_motions(motions, tick.saturating_sub(1), mover);
            }
            let requests = self.bot_scripts.take_move_requests(slot, bot.entity, tick);
            if !requests.is_empty() {
                let mover = bot_mover(self.contacts.as_ref(), &self.movers, &self.map, bot, tick);
                bot.prepare_native_motion(tick, mover);
            }
            if let Some((frame, modifiers)) = modifiers {
                bot.track_modifiers(frame, &modifiers);
            }
            let ended = if requests.is_empty() {
                bot.fly(tick, floor);
                Vec::new()
            } else {
                bot.fly_to(tick, floor, &requests)
            };
            for (frame, key, end) in ended {
                self.bot_scripts.finish_move(
                    slot,
                    bot.entity,
                    &requests,
                    key,
                    end == lucy_physics::mover::MoveEnd::Arrived,
                    frame,
                );
            }
            let goal = self.bot_scripts.move_goal(slot, bot.entity);
            bot.face(self.bot_scripts.facing(slot, bot.entity));
            let ended = bot.step(
                tick,
                goal.map(|goal| goal.target),
                ground_height(
                    floor,
                    self.contacts.as_deref(),
                    mover_category(&self.map, bot.spawn.team),
                ),
                &self.paths,
            );
            if let (Some(goal), Some(ended)) = (goal, ended) {
                self.bot_scripts.move_arrived(slot, bot.entity, goal, ended);
            }
            tracing::debug!(
                target: "lucy::bot_pose",
                tick,
                entity = bot.entity,
                position = ?bot.position,
                yaw = bot.yaw,
                goal = ?goal.map(|goal| goal.target),
            );
            if !bot.dead {
                let (arms_forward, anim) = self
                    .bot_scripts
                    .snapshot(slot, bot.entity)
                    .map_or((false, None), |snapshot| {
                        self.script_anims.requests(snapshot)
                    });
                bot.animate(tick, arms_forward, anim);
            }
        }
    }

    /// A knockback on a live bot (an explosion's push,
    /// [`crate::projectile_flight::ProjectileFlight::blast_push`]): it flies
    /// on its body's mover from its next frame on (`tick` is this one), as
    /// a velocity action moves it ([`Self::step_bots`]); `0E8C`'s knockback
    /// anim waits for the ground (#545), so the knockback moves them.
    /// Assumption: nothing in the data spares them. Nothing happens without
    /// player collision.
    pub(crate) fn knock_bot(&mut self, entity: u32, push: [f64; 3], tick: u32) {
        let Some(bot) = self.bots.iter_mut().find(|bot| bot.entity == entity) else {
            return;
        };
        let mover = bot_mover(self.contacts.as_ref(), &self.movers, &self.map, bot, tick);
        bot.knock(push, tick, mover);
    }

    pub(crate) fn knock_bot_force(
        &mut self,
        entity: u32,
        push: [f64; 3],
        speed_cap: f64,
        tick: u32,
    ) {
        if self
            .bot_scripts
            .effects(entity)
            .is_some_and(|effects| effects.invulnerable())
        {
            return;
        }
        let Some(bot) = self
            .bots
            .iter_mut()
            .find(|bot| bot.entity == entity && !bot.dead)
        else {
            return;
        };
        let mover = bot_mover(self.contacts.as_ref(), &self.movers, &self.map, bot, tick);
        bot.knock_force(push, speed_cap, tick, mover);
    }

    pub fn bot_scripts(&self) -> &BotScripts {
        &self.bot_scripts
    }

    /// The bots' scripts, for what tests a bot's graphs at a hit (a combat
    /// modifier's party filter, [`BotScripts::combat_scale`]).
    pub(crate) fn bot_scripts_mut(&mut self) -> &mut BotScripts {
        &mut self.bot_scripts
    }

    /// The world waits until every bot that has a script has started it
    /// (match.py `_spawn_steps`: `not self._pending_bot_scripts`).
    pub fn bot_scripts_ready(&self) -> bool {
        self.bot_scripts.ready()
    }

    /// The firing bots' weapon scripts at this world tick; their shots for
    /// the match to fly (combat.py `_bot_weapons`).
    pub fn bot_weapons(&mut self, tick: u32) -> Vec<BotShot> {
        self.bot_scripts.weapons(&self.bots, tick)
    }

    /// The bodies the bots' target searches can find from now on
    /// (`Combat::target_candidates`).
    pub fn set_bot_target_candidates(&mut self, candidates: &[TargetCandidate]) {
        self.bot_scripts.set_target_candidates(candidates);
    }

    /// A bot was killed: its script's killing hit and death messages
    /// (combat.py `_bot_died`).
    pub fn bot_died(&mut self, death: &BotDeath) {
        self.bot_scripts.died(death, &self.bots);
    }

    /// A bot's pools after a hit it survived or a heal (combat.py
    /// `_sync_body_health`).
    pub fn bot_health(&mut self, entity: u32) {
        self.bot_scripts.health_changed(entity);
    }

    /// A hit the bot survived reaches its script as `0011.025` (its flinch,
    /// then its pain line), after [`Self::bot_health`].
    pub fn bot_hurt(&mut self, entity: u32, damage: &crate::combat::BotDamage) {
        self.bot_scripts.hurt(entity, damage, &self.bots);
    }

    /// An aura comes on the live bot at world tick `tick` or goes off it
    /// (Biotic Grenade's explosion, an ApplyAura).
    pub fn change_bot_aura(&mut self, change: &lucy_script::vm::AuraChange, tick: u32) {
        self.bot_scripts.change_aura(change, tick);
    }

    /// Another body's ability graph played `request.graph` on a live bot
    /// at world tick `tick` (Rocket Punch's `0D07`). Whether a bot took it.
    pub fn play_on_bot(&mut self, request: &lucy_script::vm::PlayRequest, tick: u32) -> bool {
        self.bot_scripts.play_script(request, tick)
    }

    /// The knockbacks the bots' graphs reported since the last call
    /// (`STU_AFBB59E9`).
    pub fn take_bot_knockbacks(&mut self) -> Vec<lucy_script::vm::Knockback> {
        self.bot_scripts.take_knockbacks()
    }

    /// The game messages the bots' graphs sent other entities, for the
    /// room to route ([`crate::messages`]).
    pub fn take_bot_messages(&mut self) -> Vec<lucy_script::vm::GameMessage> {
        self.bot_scripts.take_messages()
    }

    /// Body placements requested by the bots' graphs, for the room to route.
    pub fn take_bot_body_moves(&mut self) -> Vec<lucy_script::vm::BodyMove> {
        self.bot_scripts.take_body_moves()
    }

    /// A graph places the living bot with this current identity, if any.
    pub fn apply_bot_body_move(
        &mut self,
        body_move: &lucy_script::vm::BodyMove,
        tick: u32,
    ) -> bool {
        let Some(bot) = self
            .bots
            .iter_mut()
            .find(|bot| bot.entity == body_move.body)
        else {
            return false;
        };
        let mover = bot_mover(self.contacts.as_ref(), &self.movers, &self.map, bot, tick);
        bot.move_body(body_move, tick, mover)
    }

    /// The aura changes the bots' graphs made since the last call.
    pub fn take_bot_aura_changes(&mut self) -> Vec<lucy_script::vm::AuraChange> {
        self.bot_scripts.take_aura_changes()
    }

    /// The health changes the bots' graphs made since the last call.
    pub fn take_bot_health_changes(&mut self) -> Vec<lucy_script::vm::HealthChange> {
        self.bot_scripts.take_health_changes()
    }

    /// The dead bots' death scripts (combat.py `_advance_bot_death`).
    pub fn advance_bot_deaths(&mut self, tick: u32) {
        self.bot_scripts.advance_deaths(&self.bots, tick);
    }

    /// The live bots' graph events due by this tick (a hit's reaction), and
    /// the voice lines their criteria call for.
    pub fn advance_live_bots(&mut self, tick: u32) {
        self.bot_scripts.advance_live(&self.bots, tick);
    }

    /// The voice lines the bots said since the last call, each with where
    /// its bot stood, for the clients that hear it
    /// ([`VoiceLine::heard`]).
    pub fn take_bot_voices(&mut self) -> Vec<(VoiceLine, [f64; 3])> {
        self.bot_scripts.take_voices()
    }

    pub(crate) fn take_bot_revives(&mut self) -> Vec<(usize, lucy_script::vm::RevivePlacement)> {
        self.bot_scripts.take_revives()
    }

    pub(crate) fn revive_bot_script(&mut self, slot: usize, tick: u32) {
        let bot = &mut self.bots[slot];
        self.bot_scripts.revived(slot, bot, tick);
        let (arms_forward, anim) = self
            .bot_scripts
            .snapshot(slot, bot.entity)
            .map_or((false, None), |snapshot| {
                self.script_anims.requests(snapshot)
            });
        bot.animate(tick, arms_forward, anim);
    }

    /// What the bot scripts produced for the clients since the last call.
    pub fn take_bot_events(&mut self) -> Vec<BotEvent> {
        self.bot_scripts.take_events()
    }

    /// The world a client gets as it starts. A bot whose states hold target
    /// tags carries them in its create as component 76: the client's
    /// create (`0x7FF78969C360`) reads the create's components with the
    /// update reader (`0x7FF78969E5D0`) once the entity's components are
    /// built (`refs/reports/AllyBars.md` "NightBotMotion").
    pub fn initial_world(&self, viewer: &PlayerAppearance<'_>) -> io::Result<Vec<EntityUpdate>> {
        let mut updates = initial_world(
            &self.map,
            viewer,
            self.initial_board.clone(),
            &self.bots,
            self.mode_random,
        )?;
        for update in &mut updates {
            if let (Some((_, tags)), Some(Operation::Create(definition))) =
                (self.bot_scripts.tags(update.entity), &mut update.operation)
            {
                definition.components.push(tags.clone());
            }
        }
        // After the placeables, the player and the mode, before the bots.
        let place_doors = self.mode_doors_placed.load(Ordering::Relaxed);
        let world = self.placed_scripts.world();
        let at = self.map.placeables.len() + 2;
        updates.splice(
            at..at,
            self.server_placeables.iter().map(|placed| EntityUpdate {
                entity: placed.entity(),
                operation: Some(Operation::Placeable(
                    placed.placeable,
                    placeable_components(placed),
                    placeable_movement(
                        placed,
                        world.and_then(|world| world.entity(placed.entity())),
                        place_doors,
                    ),
                )),
                ..EntityUpdate::default()
            }),
        );
        Ok(updates)
    }
}

#[derive(Deserialize)]
struct PropCatalog {
    modes: BTreeMap<String, Vec<String>>,
}

fn read_mode_props(path: &Path) -> io::Result<BTreeMap<u64, BTreeSet<u64>>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let catalog: PropCatalog = serde_json::from_slice(&bytes).map_err(invalid)?;
    let guid = |value: &str| parse_guid(value).ok_or_else(|| invalid("invalid mode prop GUID"));
    catalog
        .modes
        .into_iter()
        .map(|(mode, props)| {
            Ok((
                guid(&mode)?,
                props
                    .iter()
                    .map(|value| guid(value))
                    .collect::<io::Result<_>>()?,
            ))
        })
        .collect()
}

/// Body definition GUID → its target tags.
type BodyTags = HashMap<u64, Arc<BTreeSet<u64>>>;

/// The target tags of every body definition the bundles give them for: the
/// heroes' (hero bundle) and the bots' (bot bundle).
fn body_tags(graphs: &GraphStore, bots: Option<&GraphStore>) -> BodyTags {
    let mut tags = BodyTags::new();
    for store in std::iter::once(graphs).chain(bots) {
        for definitions in [store.bodies(), store.entity_bodies()] {
            for (&guid, body) in definitions {
                if let Some(authored) = body.target_tags.as_ref()
                    && let std::collections::hash_map::Entry::Vacant(entry) = tags.entry(guid)
                {
                    entry.insert(Arc::new(authored.clone()));
                }
            }
        }
    }
    tags
}

/// The version of a collision cache file, `None` when it is none
/// (collision.py `cache_version`).
fn cache_version(path: &Path) -> Option<u32> {
    let mut head = [0; 12];
    File::open(path).ok()?.read_exact(&mut head).ok()?;
    (&head[..8] == MAGIC).then(|| u32::from_le_bytes([head[8], head[9], head[10], head[11]]))
}

/// The time the client's path followers had as it predicted `command`
/// ([`crate::path_follower`]): the command's view time.
fn path_clock(command: &Command, quanta: u32) -> f64 {
    f64::from(command.frame) * TICK_PERIOD.as_secs_f64() - command.view_delay(quanta)
}

/// The clients' idle animation clock at `tick`, in seconds
/// ([`crate::idle_animation`]).
fn idle_clock(tick: u32) -> f32 {
    (f64::from(tick) * TICK_PERIOD.as_secs_f64()) as f32
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// A scoped thread's result; its panic goes on in the caller.
fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Hold the lock file `path` (created if missing) until the returned file is
/// dropped, waiting while another process holds it. The system lets it go
/// when its process ends, however it ends.
// The workspace's `rust-version` predates `File::lock` (1.89), but the
// pinned toolchain (rust-toolchain.toml) has it.
#[allow(clippy::incompatible_msrv)]
fn lock(path: &Path) -> io::Result<File> {
    let file = File::create(path)?;
    file.lock()?;
    Ok(file)
}

/// Builds a map's collision caches from `install`, for tests that prepare
/// a map the runtime pack has no caches for.
#[cfg(test)]
pub(crate) fn install_collision_build(install: PathBuf) -> Arc<CollisionBuild> {
    Arc::new(move |map, name| {
        let opened = lucy_assets::Install::open(&install, "enUS").map_err(io::Error::other)?;
        Ok(CollisionFiles {
            movement: lucy_assets::collision_cache(&opened, map, name)
                .map_err(io::Error::other)?
                .bytes,
            rays: lucy_assets::ray_cache(&opened, map, name)
                .map_err(io::Error::other)?
                .bytes,
        })
    })
}

#[cfg(test)]
mod breakable_tests;
#[cfg(test)]
mod ported_tests;
#[cfg(test)]
mod range_mover_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bots::BOT_ENTITY, instance::RETAIL_QUANTA, scene::team_bit};
    use lucy_content::heroes::SOLDIER;
    use lucy_core::tick::FIRST_TICK;

    /// A player rides Watchpoint: Gibraltar's payload as his client did in
    /// two sessions of 2026-12-23 (`refs/evidence/ModeGraph5`, `escort1` and
    /// `platform1`): his places on the deck in steps of 1/1024 m, where the
    /// client moved him by its own prediction. The servers of that day still
    /// corrected him on slopes, and a corrected place is not the client's.
    ///
    /// In the first the probe's disc holds him (the centre ray finds no
    /// ground where he will be a tick on), and he keeps his place to the
    /// step, down the slopes, up them and at the stop. The test compares
    /// every tick of the stretches without an accepted correction
    /// (`free.py`), by the server log's command frames:
    /// - 4525 to 4853 (0.9 to 10.0 m) and 5210 to 5404 (19.9 to 25.3 m);
    /// - 5999 to 6614 (41.8 m to the checkpoint, and standing there), but
    ///   for 6258 to 6260, where the payload stops: corrected to 1142 high,
    ///   the client had 1140 again a tick on;
    /// - and one that was corrected throughout, 6656 to 6855 (the climb from
    ///   50.1 to 55.7 m): the server put him at (-4, 1152, -2804) each tick,
    ///   and the client predicted (-4, 1140, -2810) from it on all 200.
    ///
    /// Left out are his landing (corrected at 4512 to 4522), 34 m (5542 to
    /// 5967) and 57.5 m (6617 on): there his place carries the server's.
    ///
    /// Each ride starts with him put down on his place, to the step, while
    /// the payload stands; nothing after that is fitted. He is put down on the world's grid, which lies turned to the
    /// deck's and hasn't every place on it: at 5209, where the second
    /// stretch begins, the nearest is a step beside, so it starts at 5210.
    ///
    /// The payload stands each tick where it stood in the match, which it
    /// crossed in whole milliseconds (`setoff.py`): it set off 76 ms, 4.75
    /// ticks, after frame 4487, in which he was put over the deck (his first
    /// falling place is 4488's).
    ///
    /// In the second the ray holds him, and he rides 11 steps higher up the
    /// climb and 12 lower down the slope before it: the deck's way in a
    /// tick. He is compared at six distances of one ride, which lie in
    /// stretches without a correction as well (from frame 5111, 7.27 m). His
    /// velocity stays 0 in both.
    #[test]
    #[ignore = "requires the derived 104319 data and the install"]
    fn a_player_rides_the_payload_as_his_client_did() {
        use lucy_content::maps::MapCatalog;

        const TICK: f64 = 0.016;
        /// The first match's speed, and where its checkpoint held the
        /// payload.
        const SPEED: f64 = 1.733_25;
        const STOP: f64 = 48.974_77;
        /// From which command frame on the payload was how many milliseconds
        /// ahead of its even way.
        const AHEAD: [(u32, i32); 35] = [
            (4582, -1),
            (4695, 0),
            (4707, -1),
            (4720, 0),
            (4726, -1),
            (4744, 0),
            (4754, -1),
            (4794, 0),
            (4807, -1),
            (4814, 0),
            (4824, 1),
            (4825, 0),
            (4885, -1),
            (4889, 0),
            (4906, -1),
            (4915, 0),
            (4932, -1),
            (4942, 0),
            (4955, -1),
            (4966, 0),
            (4978, -1),
            (4991, 0),
            (5005, -1),
            (5014, 0),
            (5106, -1),
            (5135, -2),
            (5148, -3),
            (5161, -4),
            (5173, -5),
            (5193, -6),
            (5220, -7),
            (5290, -8),
            (5525, -7),
            (6222, -8),
            (6223, -7),
        ];
        let after = |milliseconds: i32| SPEED * f64::from(milliseconds) / 1000.0;
        // To the checkpoint: it set off 76 ms after frame 4487.
        let way = |frame: u32| {
            let ahead = AHEAD
                .iter()
                .rev()
                .find(|(from, _)| *from <= frame)
                .map_or(0, |(_, ahead)| *ahead);
            after((frame as i32 - 4487) * 16 - 76 + ahead).min(STOP)
        };
        // And past it.
        let onwards = |frame: u32| {
            STOP + after((frame as i32 - 6656) * 16 + if frame < 6679 { 662 } else { 661 })
        };

        let runtime = lucy_testkit::runtime_dir();
        let assets = SceneAssets::load(&runtime)
            .unwrap()
            .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
        let map = MapCatalog::load(runtime.join("data"))
            .unwrap()
            .game_map(
                0x0800_0000_0000_0184,
                crate::match_flow::ESCORT,
                "Escort",
                false,
                &[6, 6],
            )
            .unwrap();
        let payload = 0x8000_0000
            | map
                .objectives_of(ObjectiveKind::Payload)
                .next()
                .unwrap()
                .placeable;
        let local = |mover: &Mover| {
            mover
                .record()
                .position
                .map(|axis| (axis * 1024.0).round() as i32)
        };
        // Rest him on the standing payload's deck, `steps` from its node,
        // and move it to the next of `distances` each tick: his place at
        // each.
        let ride = |steps: [i32; 3], distances: Vec<f64>| -> Vec<(f64, [i32; 3])> {
            let scene = assets.prepare(map.clone()).unwrap();
            let track =
                Arc::clone(&map_areas::tracks(scene.map(), scene.server_placeables())[&payload]);
            let place = |distance: f64| {
                map_areas::StatePlace::along(track.position(distance), track.direction(distance))
            };
            let mut time = 1.0;
            let start = place(distances[0]);
            // For two ticks, so it has no speed from its spawn's place.
            for _ in 0..2 {
                time += TICK;
                scene.moving_bodies.record_place(payload, time, start);
                scene.pose_moving_at(time as f32, time);
            }
            let deck = scene
                .contacts
                .as_ref()
                .unwrap()
                .shapes()
                .iter()
                .filter_map(|shape| shape.platform())
                .find(|platform| platform.entity == payload && platform.node == 2)
                .unwrap();
            let body = scene.heroes().get(SOLDIER).unwrap().body;
            let tick = |mover: &mut Mover, frame: u32| {
                let command = Command {
                    frame,
                    ..Command::default()
                };
                mover
                    .step(scene.ground.triangles(), command, TICK, |_, _| {})
                    .unwrap();
            };
            let on_deck = deck
                .node_place
                .place(steps.map(|step| step as f32 / 1024.0));
            let feet = start.frame().place(on_deck).map(f64::from);
            let mut mover = scene.player_mover_at(body, 1, feet, 0).unwrap();
            tick(&mut mover, 100);
            let mut ridden = Vec::new();
            for (frame, distance) in (101..).zip(distances) {
                time += TICK;
                scene
                    .moving_bodies
                    .record_place(payload, time, place(distance));
                scene.pose_moving_at(time as f32, time);
                tick(&mut mover, frame);
                let record = mover.record();
                assert_eq!(
                    (record.parent.map(|parent| parent.entity), record.velocity),
                    (Some(payload), [0.0; 3]),
                    "frame {frame}, {distance} m: {record:?}"
                );
                ridden.push((distance, local(&mover)));
            }
            ridden
        };

        let stretches = [
            ([-4, 1138, -2809], (4525..=4853).map(way).collect()),
            ([-4, 1140, -2809], (5210..=5404).map(way).collect()),
            ([-4, 1140, -2810], (5999..=6614).map(way).collect()),
            (
                [-4, 1140, -2810],
                (6656..=6855).map(onwards).collect::<Vec<_>>(),
            ),
        ];
        let changes: Vec<Vec<_>> = stretches
            .into_iter()
            .map(|(steps, distances)| {
                let mut ridden = ride(steps, distances);
                ridden.dedup_by_key(|(_, local)| *local);
                ridden
            })
            .collect();
        assert_eq!(
            changes,
            [
                vec![(way(4525), [-4, 1138, -2809])],
                vec![(way(5210), [-4, 1140, -2809])],
                vec![(way(5999), [-4, 1140, -2810])],
                vec![(onwards(6656), [-4, 1140, -2810])],
            ]
        );

        let places = [
            (13.0, [-7, 1136, -2635]),
            (22.0, [-7, 1140, -2635]),
            (29.7, [-7, 1128, -2633]),
            (45.0, [-7, 1140, -2636]),
            (52.0, [-7, 1151, -2631]),
            (55.0, [-7, 1151, -2631]),
        ];
        let distances = (0..2000).map(|tick| 7.273 + f64::from(tick) * 1.558_06 * TICK);
        let ridden = ride([-7, 1138, -2635], distances.collect());
        assert_eq!(
            places.map(|(at, _)| {
                let (_, local) = ridden.iter().find(|(distance, _)| at <= *distance).unwrap();
                (at, *local)
            }),
            places
        );
    }

    /// The mode graph's tag queries find the map's tagged placeables: on
    /// Hanamura's Assault, `0F4A`'s child `0C8F` lists each team's spawn
    /// points (#8365, #8366), which its spawn picker draws from. Until
    /// `0F4A` writes the teams' spawn tags (#8364e, from the objectives'
    /// #10551, which this world never gets) a query names no any-of tag,
    /// so both lists are every placeable with #11016's tag (`042C`).
    /// `0F4A`'s #12750 (tag `04B3`) is answered, and empty: no placeable of
    /// any map carries `04B3`.
    #[test]
    #[ignore = "requires a derived 104319 pack (just test-game <install>)"]
    fn the_mode_graph_lists_hanamuras_spawn_points() {
        use lucy_content::maps::MapCatalog;
        use lucy_script::{
            mode::{ModePlayer, ModeScript, ModeWorld},
            wire::Value,
        };
        let runtime = lucy_testkit::runtime_dir();
        let data = runtime.join("data");
        let assets = SceneAssets::load(&runtime).unwrap();
        let catalog = MapCatalog::load(&data)
            .unwrap()
            .with_modes(GameModes::load(data.join(MODES_FILE)).unwrap());
        let mode = crate::match_flow::ASSAULT;
        let hanamura = catalog
            .map_catalog()
            .into_iter()
            .find(|listing| listing.name == "Hanamura")
            .unwrap();
        let map = catalog
            .game_map(hanamura.guid, mode, "Assault", false, &[6, 6])
            .unwrap();
        let empty = BTreeSet::new();
        let identifiers = assets.mode_props.get(&mode).unwrap_or(&empty);
        let graphs = Arc::clone(&assets.loaded_scripts().graphs);
        let mut world = ModeWorld::new(Arc::clone(&graphs), mode, Unknowns::Tolerate);
        world.players = (0..2)
            .map(|team| ModePlayer {
                controller: 0x1001 + team as u32,
                bodies: lucy_script::expr::BodyPossession::default(),
                hero: None,
                team,
            })
            .collect();
        world.team_sizes = vec![(0, 6), (1, 6)];
        world.ready = true;
        let tags = assets.map_areas.map_tags(&map, identifiers, &graphs);
        world.map_tags = Some(Arc::clone(&tags));
        let mut script = ModeScript::start(world, 0x0f4a, 1).unwrap();
        let entities = |value: Option<&Value>| match value {
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| match item {
                    Value::Entity(entity) => *entity,
                    other => panic!("{other:?}"),
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut spawns = [Vec::new(), Vec::new()];
        for frame in 2..3000 {
            script.advance(frame).unwrap();
            let snapshot = script.snapshot().unwrap();
            if let Some(picker) = snapshot.instances.values().find(|i| i.graph == 0x0c8f) {
                spawns = [8365, 8366].map(|var| entities(picker.variables.get(&var)));
                if spawns.iter().all(|list| !list.is_empty()) {
                    break;
                }
            }
        }
        let snapshot = script.snapshot().unwrap();
        assert_eq!(
            snapshot.instances[&1].variables.get(&12750),
            Some(&Value::Array(Vec::new()))
        );
        assert_eq!(snapshot.variables.get(&8364), None);
        let every = tags.placed_with_tag(0x0d60_0000_0000_042c);
        assert!(!every.is_empty());
        assert_eq!(spawns, [every.clone(), every]);
    }

    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
    fn stock_heroes_attach_their_authored_owner_scripts() {
        let runtime = lucy_testkit::runtime_dir();
        let assets = SceneAssets::load(runtime).unwrap();
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        assert!(scene.movement_ready());
        // Not only Soldier: 76 (`stock_soldier_plays_a_scripted_session`) has
        // an owner script: Pharah's starts with no unknown content.
        let pharah = scene.heroes().find_hero("Pharah").unwrap();
        let spawn = OwnerBodySpawn {
            slot: 0,
            controller: 0xa000_0100,
            entity: 0xa000_0101,
            body_filter: team_bit(0).unwrap(),
            frame: FIRST_TICK,
            pose: scene
                .player_spawn_mover(pharah.body, 0, 0, SpawnChoice::First)
                .unwrap()
                .pose(),
            quanta: RETAIL_QUANTA,
            mode_random: scene.mode_random(),
            ai: None,
            respawn_held: false,
        };
        assert!(
            scene.owner_body_runtime(pharah, spawn).unwrap().is_some(),
            "the stock Pharah owner script did not start"
        );
    }

    /// The client builds a gun only when its definition is preloaded, and the
    /// captured preload list has none, so the guns come from the weapon
    /// scripts. Five weapon scripts build no cosmetic (AipNooBest's table
    /// agrees); those heroes' arms or bodies are the weapon.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
    fn the_weapon_scripts_name_the_guns_to_preload() {
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let graphs = assets.graphs();
        let guns = graphs.weapon_cosmetics();
        assert!(guns.contains(&0x0400_0000_0000_04bf), "Soldier: 76's rifle");
        let gunless: Vec<_> = graphs
            .bodies()
            .values()
            .filter(|body| body.hero.is_some() && body.weapons.iter().any(Option::is_some))
            .filter(|body| graphs.body_weapon_cosmetics(body).next().is_none())
            .map(|body| body.name.as_str())
            .collect();
        assert_eq!(
            gunless,
            ["Bastion", "Doomfist", "Moira", "Wrecking Ball", "Echo"]
        );
    }

    /// Soldier: 76 through the server's own path, frame by frame: empty the
    /// rifle into its reload, then move, sprint, crouch, Helix and melee. Every
    /// frame must run without a gap and encode for the owner and observers.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
    fn stock_soldier_plays_a_scripted_session() {
        use crate::replication::BodyStep;
        use lucy_script::snapshot::View;
        use lucy_wire::commands::Command;

        const PRIMARY: u32 = 0x1;
        const SECONDARY: u32 = 0x2;
        const SPRINT: u32 = 0x8;
        const CROUCH: u32 = 0x80;
        const MELEE: u32 = 0x800;

        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        let hero = scene.heroes().get(SOLDIER).unwrap();
        let mover = scene
            .player_spawn_mover(hero.body, 0, 0, SpawnChoice::First)
            .unwrap();
        let spawn = OwnerBodySpawn {
            slot: 0,
            controller: 0xa000_0100,
            entity: 0xa000_0101,
            body_filter: team_bit(0).unwrap(),
            frame: FIRST_TICK,
            pose: mover.pose(),
            quanta: RETAIL_QUANTA,
            mode_random: scene.mode_random(),
            ai: None,
            respawn_held: false,
        };
        let mut runtime = scene.owner_body_runtime(hero, spawn).unwrap().unwrap();
        // (frames, forward throttle, buttons held)
        let script: [(u32, i8, u32); 10] = [
            (30, 0, 0),
            (300, 0, PRIMARY),
            (200, 0, 0),
            (60, 127, 0),
            (60, 127, SPRINT),
            (30, 0, CROUCH),
            (30, 0, 0),
            (2, 0, SECONDARY),
            (60, 0, 0),
            (2, 0, MELEE),
        ];
        let mut frame = spawn.frame;
        let mut shots = 0;
        for (frames, forward, buttons) in script {
            for _ in 0..frames {
                frame += 1;
                let command = Command {
                    frame,
                    forward,
                    buttons,
                    ..Command::default()
                };
                runtime.advance(command, &mover, BodyStep::Posed).unwrap();
                shots += runtime.take_shots(Some(command), &mover).len();
                let snapshot = runtime.snapshot().unwrap();
                assert!(
                    snapshot.diagnostics.is_empty(),
                    "frame {frame}: {:?}",
                    snapshot.diagnostics
                );
                let encoder = runtime.encoder();
                for view in [View::Owner, View::Observer] {
                    let projected = encoder.project(snapshot, view).unwrap();
                    encoder.full(&projected).unwrap();
                }
            }
        }
        // Every shot of the session, Helix included; a change here means
        // the weapons' timing changed. Quick melee is no shot: its graph
        // (`0043`) strikes only the bodies its search finds, and this world
        // lists none.
        assert_eq!(shots, 31);
        let snapshot = runtime.snapshot().unwrap();
        let assumed: Vec<_> = snapshot
            .assumptions
            .iter()
            .map(|item| {
                (
                    item.site.graph,
                    item.site.node,
                    item.class.as_str(),
                    item.answer,
                )
            })
            .collect();
        // The answers the server gives without knowing they are right, as the
        // Python reference did (docs/notes/behavior.md). Each one is a known
        // difference to check with the client.
        assert_eq!(
            assumed,
            [
                (0x01ca, Some(126), "STU_ED45C5E8", "no entities"),
                (0x0255, Some(40), "STU_E9694EFD", "no-op"),
                (
                    0x0043,
                    Some(11),
                    "STUStatescriptStateTrackTargets bodies",
                    "finds no targets (the world lists none)"
                ),
                (0x0043, Some(9), "STU_23A00A53", "no effect"),
                (
                    0x0043,
                    Some(10),
                    "STUStatescriptStateModifyHealth m_B12BFE8B",
                    "not read"
                ),
                (
                    0x0043,
                    Some(43),
                    "STUStatescriptStatePhysicsExplosion",
                    "no effect"
                ),
                (
                    0x0043,
                    Some(38),
                    "STU_54FEB21C",
                    "the server finishes it after m_ED97A97C s"
                ),
                (0x0043, Some(24), "STU_B5C87F3D", "no effect"),
                // st19's end begins st0.
                (0x0043, Some(0), "STU_23A00A53", "no effect"),
            ],
            "{} assumptions",
            assumed.len()
        );
        // The one typed-pair value (05AD's message table) encodes with the
        // rest of the frames; no expression map is left.
        let tables: Vec<_> = snapshot
            .instances
            .values()
            .flat_map(|instance| {
                instance
                    .variables
                    .iter()
                    .filter(|(_, value)| {
                        matches!(
                            value,
                            lucy_script::wire::Value::Map(_) | lucy_script::wire::Value::Pairs(_)
                        )
                    })
                    .map(|(&variable, _)| (instance.graph, variable))
            })
            .collect();
        assert_eq!(tables, [(0x05ad, 29859)]);
    }

    /// Soldier: 76's Biotic Field (ABILITY_2, graph `0257`): 0.65 s after
    /// the cast its target search (st6, node 11) counts the living allies
    /// within 10 m of a point a metre over his feet, himself left out, into
    /// #1192, and the transition plug ends it at once (its criteria is the
    /// client's). An allied bot 3 m away counts; the caster, an enemy bot
    /// 2 m away and an ally 30 m away don't. Every frame encodes for the
    /// owner and observers.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
    fn the_biotic_field_counts_the_allies_near_its_caster() {
        use crate::replication::BodyStep;
        use lucy_script::{
            snapshot::View,
            vm::{StateKind, TargetCandidate},
            wire::Value,
        };
        use lucy_wire::commands::Command;

        /// tests/test_game_projectiles.py `ABILITY_2`: 0257 st0's button.
        const ABILITY_2: u32 = 0x10;
        const FIELD_COUNT: u32 = 1192;
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        let hero = scene.heroes().get(SOLDIER).unwrap();
        let mover = scene
            .player_spawn_mover(hero.body, 0, 0, SpawnChoice::First)
            .unwrap();
        let spawn = OwnerBodySpawn {
            slot: 0,
            controller: 0xa000_0100,
            entity: 0xa000_0101,
            body_filter: team_bit(0).unwrap(),
            frame: FIRST_TICK,
            pose: mover.pose(),
            quanta: RETAIL_QUANTA,
            mode_random: scene.mode_random(),
            ai: None,
            respawn_held: false,
        };
        let [x, y, z] = spawn.pose.position;
        let body = |entity, team, dx: f64| TargetCandidate {
            published_hero: None,
            entity,
            velocity: None,
            possession: lucy_script::expr::BodyPossession::same(Some(entity)),
            team: Some(team),
            dead: false,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::Hero,
                0x80_0000 << team,
                false,
            ),
            controller: None,
            player: None,
            ai: false,
            ai_control: None,
            feet: [x + dx, y, z],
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
        let count = |candidates: &[TargetCandidate]| {
            let mut runtime = scene.owner_body_runtime(hero, spawn).unwrap().unwrap();
            runtime.set_target_candidates(candidates);
            let buttons = std::iter::repeat_n(0, 30)
                .chain([ABILITY_2])
                .chain(std::iter::repeat_n(0, 120));
            for (frame, buttons) in (spawn.frame + 1..).zip(buttons) {
                let command = Command {
                    frame,
                    buttons,
                    ..Command::default()
                };
                runtime.advance(command, &mover, BodyStep::Posed).unwrap();
                runtime.take_shots(Some(command), &mover);
                let snapshot = runtime.snapshot().unwrap();
                assert!(
                    snapshot.diagnostics.is_empty(),
                    "{:?}",
                    snapshot.diagnostics
                );
                let encoder = runtime.encoder();
                for view in [View::Owner, View::Observer] {
                    encoder
                        .full(&encoder.project(snapshot, view).unwrap())
                        .unwrap();
                }
            }
            let snapshot = runtime.snapshot().unwrap();
            let field = snapshot
                .instances
                .values()
                .find(|instance| instance.graph == 0x0257)
                .unwrap();
            let search = &field.states[&6];
            assert_eq!(search.kind, StateKind::TrackTargets);
            assert_eq!((search.active, search.activation), (false, 1));
            // The client's line of sight (`m_95FFC3C5`) is cast against the
            // map now (`vm/targets.rs`, 2026-11-19): the bodies in the open
            // are seen by its 0.3-height ray, with no assumption.
            assert!(!snapshot.assumptions.iter().any(|item| {
                (item.site.graph, item.site.node, item.answer)
                    == (0x0257, Some(11), "no line-of-sight test")
            }));
            field.variables.get(&FIELD_COUNT).cloned()
        };
        let caster = body(spawn.entity, 0, 0.0);
        let enemy = body(BOT_ENTITY, 1, 2.0);
        let far = body(BOT_ENTITY + 1, 0, 30.0);
        let ally = body(BOT_ENTITY + 2, 0, 3.0);
        assert_eq!(
            count(&[caster.clone(), enemy.clone(), far.clone()]),
            Some(Value::Integer(0))
        );
        assert_eq!(count(&[caster, enemy, far, ally]), Some(Value::Integer(1)));
    }

    /// Soldier: 76's quick melee (`0043`) as the server runs it, looking
    /// down an eighth of a turn: its search's sphere, 1.5 m along the aim
    /// from his eye, reaches his own capsule and an ally's beside him, yet
    /// a swing at nothing changes no health; a swing with an enemy bot in
    /// front strikes the bot alone, once, for 30 from the swinger.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
    fn quick_melee_strikes_the_enemy_in_front_never_the_swinger() {
        use crate::{combat::PosedShot, replication::BodyStep};
        use lucy_script::vm::TargetCandidate;
        use lucy_wire::commands::Command;

        const MELEE: u32 = 0x800;
        /// An eighth of a turn down.
        const PITCH: i32 = 8192;
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        let hero = scene.heroes().get(SOLDIER).unwrap();
        let mover = scene
            .player_spawn_mover(hero.body, 0, 0, SpawnChoice::First)
            .unwrap();
        let spawn = OwnerBodySpawn {
            slot: 0,
            controller: 0xa000_0100,
            entity: 0xa000_0101,
            body_filter: team_bit(0).unwrap(),
            frame: FIRST_TICK,
            pose: mover.pose(),
            quanta: RETAIL_QUANTA,
            mode_random: scene.mode_random(),
            ai: None,
            respawn_held: false,
        };
        let [x, y, z] = spawn.pose.position;
        // Yaw 0 looks along +z.
        let body = |entity, team, [dx, dz]: [f64; 2]| TargetCandidate {
            published_hero: None,
            entity,
            velocity: None,
            possession: lucy_script::expr::BodyPossession::same(Some(entity)),
            team: Some(team),
            dead: false,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::Hero,
                0x80_0000 << team,
                false,
            ),
            controller: None,
            player: None,
            ai: false,
            ai_control: None,
            feet: [x + dx, y, z + dz],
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
        let swing = |candidates: &[TargetCandidate]| {
            let mut runtime = scene.owner_body_runtime(hero, spawn).unwrap().unwrap();
            runtime.set_target_candidates(candidates);
            let buttons = std::iter::repeat_n(0, 30)
                .chain(std::iter::repeat_n(MELEE, 2))
                .chain(std::iter::repeat_n(0, 90));
            let mut struck = Vec::new();
            for (frame, buttons) in (spawn.frame + 1..).zip(buttons) {
                let command = Command {
                    frame,
                    buttons,
                    pitch: PITCH,
                    ..Command::default()
                };
                runtime.advance(command, &mover, BodyStep::Posed).unwrap();
                for shot in runtime.take_shots(Some(command), &mover) {
                    if let PosedShot::Health(change) = shot {
                        struck.push((change.target, change.instigator, change.amount, change.heal));
                    }
                }
                let snapshot = runtime.snapshot().unwrap();
                assert!(
                    snapshot.diagnostics.is_empty(),
                    "{:?}",
                    snapshot.diagnostics
                );
            }
            let snapshot = runtime.snapshot().unwrap();
            let melee = snapshot
                .instances
                .values()
                .find(|instance| instance.graph == 0x0043)
                .unwrap();
            assert_eq!(melee.states[&5].activation, 1, "the swing searched once");
            struck
        };
        // Bodies on all four sides, so one stands where he looks whichever
        // way the spawn turns him.
        let around = |first: u32, team, reach: f64| {
            [[0.0, reach], [0.0, -reach], [reach, 0.0], [-reach, 0.0]]
                .into_iter()
                .zip(first..)
                .map(move |(offset, entity)| body(entity, team, offset))
        };
        let swinger = body(spawn.entity, 0, [0.0, 0.0]);
        let mut bodies: Vec<_> = std::iter::once(swinger)
            .chain(around(BOT_ENTITY, 0, 1.2))
            .collect();
        assert!(
            swing(&bodies).is_empty(),
            "a swing at nothing strikes no one"
        );
        bodies.extend(around(BOT_ENTITY + 4, 1, 1.5));
        let struck = swing(&bodies);
        assert_eq!(struck.len(), 1, "{struck:x?}");
        let (target, instigator, amount, heal) = struck[0];
        assert!((BOT_ENTITY + 4..BOT_ENTITY + 8).contains(&target));
        assert_eq!((instigator, amount, heal), (spawn.entity, 30.0, false));
    }

    /// Quick melee strikes the enemy where the swinger's client showed him
    /// (`0043` st5 rewinds, `m_1C2A9945`): four enemy players stand 1.5 m
    /// round Soldier: 76 (one where he looks, whichever way the spawn turns
    /// him) and run off at 12 m/s ten frames before he swings. His commands
    /// drew the world 200 ms (12.5 frames) back, so his search, rewound by
    /// the match's history of them, finds the one he faced and strikes
    /// him, though the match has them all 3.5 m away or more by then. The
    /// same swing without the history strikes nobody.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
    fn quick_melee_strikes_the_enemy_where_the_swinger_saw_him() {
        use crate::{
            combat::{Combat, PlayerTarget, PosedShot},
            replication::BodyStep,
        };
        use lucy_wire::commands::Command;

        const MELEE: u32 = 0x800;
        /// An eighth of a turn down.
        const PITCH: i32 = 8192;
        /// The client's view delay, in ms.
        const VIEW_DELAY: u16 = 200;
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        let hero = scene.heroes().get(SOLDIER).unwrap();
        let mover = scene
            .player_spawn_mover(hero.body, 0, 0, SpawnChoice::First)
            .unwrap();
        let spawn = OwnerBodySpawn {
            slot: 0,
            controller: 0xa000_0100,
            entity: 0xa000_0101,
            body_filter: team_bit(0).unwrap(),
            frame: FIRST_TICK,
            pose: mover.pose(),
            quanta: RETAIL_QUANTA,
            mode_random: scene.mode_random(),
            ai: None,
            respawn_held: false,
        };
        let swing_frame = spawn.frame + 31;
        let enemies: Vec<u32> = (2..6).map(|slot| 0xa000_0001 | slot << 8).collect();
        let [x, y, z] = spawn.pose.position;
        let player = |body, team, [dx, dz]: [f64; 2]| PlayerTarget {
            published_hero: None,
            body,
            owner: body & !0xff,
            possession: lucy_script::expr::BodyPossession::same(Some(body)),
            velocity: None,
            team,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::Hero,
                0x80_0000 << team,
                false,
            ),
            pose: scene.body_target(hero.body, [x + dx, y, z + dz], 0, false),
            eye_position: None,
            dead: false,
            health: None,
            hardpoints: None,
            model_frames: None,
            tags: None,
            ai: None,
            dealt: Vec::new(),
            movement_parent: None,
        };
        // Yaw 0 looks along +z.
        let players = |frame: u32| {
            let off = frame.saturating_sub(swing_frame - 10);
            let reach = 1.5 + 0.2 * f64::from(off);
            let around = [[0.0, 1.0], [0.0, -1.0], [1.0, 0.0], [-1.0, 0.0]];
            std::iter::once(player(spawn.entity, 0, [0.0; 2]))
                .chain(
                    around
                        .into_iter()
                        .zip(&enemies)
                        .map(|([dx, dz], &body)| player(body, 1, [dx * reach, dz * reach])),
                )
                .collect::<Vec<_>>()
        };
        let swing = |rewound: bool| {
            let mut combat = Combat::new(&scene);
            let mut runtime = scene.owner_body_runtime(hero, spawn).unwrap().unwrap();
            let buttons = std::iter::repeat_n(0, 30)
                .chain(std::iter::repeat_n(MELEE, 2))
                .chain(std::iter::repeat_n(0, 30));
            let mut struck = Vec::new();
            for (frame, buttons) in (spawn.frame + 1..).zip(buttons) {
                // The match records where the bodies are, then runs the
                // command (`GameService::update_combat`, `advance_input`).
                combat.record_poses(&scene, &players(frame), frame);
                runtime.set_target_candidates(&combat.target_candidates(&scene));
                let command = Command {
                    frame,
                    buttons,
                    pitch: PITCH,
                    extra: VIEW_DELAY,
                    ..Command::default()
                };
                if rewound {
                    runtime.see_targets(&combat.rewind(&scene, RETAIL_QUANTA), &command);
                }
                runtime.advance(command, &mover, BodyStep::Posed).unwrap();
                for shot in runtime.take_shots(Some(command), &mover) {
                    if let PosedShot::Health(change) = shot {
                        struck.push((change.target, change.instigator, change.amount));
                    }
                }
            }
            struck
        };
        let struck = swing(true);
        assert_eq!(struck.len(), 1, "{struck:x?}");
        let (target, instigator, amount) = struck[0];
        assert!(enemies.contains(&target), "{target:x}");
        assert_eq!((instigator, amount), (spawn.entity, 30.0));
        assert!(swing(false).is_empty(), "now they are out of reach");
    }

    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack"]
    fn elevated_practice_patrols_reach_their_hints_without_crossing_walls() {
        let runtime = lucy_testkit::runtime_dir();
        let mut assets = SceneAssets::load(runtime).unwrap();
        assets.set_bot_unknowns(Unknowns::Tolerate);
        let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
        assert_eq!(scene.bots().len(), 15);
        // Every Practice Range bot body has a graph in the bot bundle.
        assert!(assets.bot_graphs().is_some());
        assert_eq!(scene.bot_scripts().pending(), 15);
        let bots = [BOT_ENTITY + 4, BOT_ENTITY + 9];
        let mut previous = bots.map(|entity| {
            scene
                .bots()
                .iter()
                .find(|bot| bot.entity == entity)
                .unwrap()
                .position
        });
        let goals = [[3, 4], [0, 1]];
        let mut visited = [0; 2];
        for tick in 1001..=2900 {
            scene.step_bots(tick, &[]);
            // The patrol graphs ask for the walks (`0B8E`).
            scene.advance_live_bots(tick);
            for (slot, entity) in bots.into_iter().enumerate() {
                let bot = scene
                    .bots()
                    .iter()
                    .find(|bot| bot.entity == entity)
                    .unwrap();
                let before = previous[slot];
                previous[slot] = bot.position;
                let delta =
                    std::array::from_fn::<_, 3, _>(|axis| bot.position[axis] - before[axis]);
                let length = delta[0].hypot(delta[1]).hypot(delta[2]);
                if length > 0.001 {
                    let origin = [before[0], before[1] + 1.05, before[2]];
                    let category = mover_category(scene.map(), bot.spawn.team);
                    let hit = scene
                        .ground
                        .cast_ray(origin, delta.map(|axis| axis / length), length, category)
                        .unwrap();
                    assert!(
                        hit.is_none_or(|hit| hit.normal[1].abs() >= 0.1),
                        "bot {entity:x} crossed a wall at {tick}: {before:?} -> {:?}, {hit:?}",
                        bot.position
                    );
                }
                if let Some(&index) = goals[slot].get(visited[slot]) {
                    let hint = bot.spawn.route[index];
                    if (bot.position[0] - hint[0]).hypot(bot.position[2] - hint[2]) < 0.06
                        && (bot.position[1] - hint[1]).abs() < 0.15
                    {
                        visited[slot] += 1;
                    }
                }
            }
        }
        assert_eq!(visited, [2; 2], "last positions {previous:?}");
    }

    /// A Practice Range wall of the visual detail (mask `0x04C0`, 10 m above
    /// the spawn): a shot along its normal meets it 1 m out, where the
    /// movement geometry, which the shots met before, has nothing within 3 m.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range scene"]
    fn a_shot_meets_range_detail_the_movement_geometry_lacks() {
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        let centre = [55.025_806_427, 11.672_472_954, 41.542_596_181];
        let normal = [-0.985_830_895, 0.0, 0.167_742_206];
        let origin = [0, 1, 2].map(|axis| centre[axis] + normal[axis]);
        let back = normal.map(|axis| -axis);
        let shot = scene
            .hitscan_wall(origin, back, 3.0, None)
            .unwrap()
            .unwrap();
        assert!((shot - 1.0).abs() < 1e-6, "{shot}");
        let movement = scene
            .ground
            .cast_ray(origin, back, 3.0, MOVER_CATEGORY)
            .unwrap();
        assert!(movement.is_none(), "{movement:?}");
    }

    /// A standing hero is hit by his own shapes, turned by his yaw, as his
    /// client tests its model's (the Training Partner's "hitboxes are
    /// definitely wrong", user, 2026-11-20): a level shot 0.35 m beside
    /// Tracer's head passes her, where the 0.5 m capsule took it; one at
    /// her head (1.52 m) is critical; one at Mercy's chest (1.3 m) is not,
    /// where the capsule's head line (eye 1.45 less 0.2) made it critical.
    /// Turned a quarter (16384, facing +x), her hand 0.45 m out at her side
    /// swings along the shot's line and the shot passes. Crouched, the
    /// capsule stays.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range scene"]
    fn a_standing_hero_is_hit_by_his_own_shapes() {
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        let hero = |name| scene.heroes().find_hero(name).unwrap();
        let feet = [0.0, 0.0, 10.0];
        // Where a level shot along +z from (x, y, 0) enters, and whether
        // it is critical.
        let shot = |pose: &crate::hitscan::TargetPose, x: f64, y: f64| {
            let (distance, entered) = pose.entry([x, y, 0.0], [0.0, 0.0, 1.0], 100.0, 0.0)?;
            Some((distance, pose.head(entered, y)))
        };
        let tracer = scene.body_target(hero("Tracer").body, feet, 0, false);
        assert!(tracer.shapes.is_some());
        assert_eq!(shot(&tracer, 0.35, 1.5), None);
        assert!(shot(&tracer, 0.0, 1.52).unwrap().1);
        let mercy = scene.body_target(hero("Mercy").body, feet, 0, false);
        assert!(!shot(&mercy, 0.0, 1.3).unwrap().1);
        assert!(shot(&tracer, 0.45, 0.97).is_some(), "her hand");
        let turned = scene.body_target(hero("Tracer").body, feet, 16_384, false);
        assert_eq!(shot(&turned, 0.45, 0.97), None);
        let crouched = scene.body_target(hero("Tracer").body, feet, 0, true);
        assert!(crouched.shapes.is_none());
        assert!(shot(&crouched, 0.35, 1.0).is_some());
    }

    /// Every hero has a hit pose of his own standing, crouched and in the
    /// air, his standing head within 0.2 m of his eye height, which is
    /// another field of the body (`game_eyes_174.json`).
    #[test]
    #[ignore = "requires derived 104319 game data"]
    fn every_hero_is_hit_in_a_pose_of_his_own() {
        use crate::model_pose::body::{NATIVE_SWITCHES, PoseSource, PoseTick};
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        for hero in assets.heroes().heroes() {
            let rest = assets.hitboxes.for_body(hero.body).unwrap();
            for flags in [0, 2, 0x405] {
                let mut body = PoseSource {
                    catalog: Arc::clone(&assets.poses),
                    pose: assets.poses.body(hero.body).unwrap(),
                    rest: assets.hitboxes.model_frames(hero.body).unwrap(),
                    switches: NATIVE_SWITCHES,
                    hit: hit_rig(&assets.poses, &assets.hitboxes, &hero.name, hero.body),
                }
                .start()
                .unwrap();
                for frame in 1000..1040 {
                    let (mut movement, mut terrain) = crate::model_pose::tests::standing(frame);
                    movement.last_input_frame = 0;
                    movement.flags = flags;
                    terrain.flags = flags;
                    body.tick(PoseTick {
                        frame,
                        movement,
                        terrain,
                        scene: None,
                        events: &[],
                        categories: [0; 3],
                    });
                }
                let shapes = body.hit_pose().unwrap().shapes();
                assert_ne!(shapes, Some(&*rest), "{} {flags:#x}", hero.name);
                if flags == 0 {
                    let head = shapes
                        .unwrap()
                        .iter()
                        .filter(|shape| shape.critical)
                        .map(|shape| shape.a[1])
                        .fold(f64::NEG_INFINITY, f64::max);
                    let eye = assets.eyes.for_body(hero.body).standing;
                    assert!((head - eye).abs() < 0.2, "{}: {head} {eye}", hero.name);
                }
            }
        }
    }

    /// Widowmaker's Grappling Hook (`005A` st0, ray profile `0018.097`,
    /// map mask `0x0040` as the client loads it) cast straight up the
    /// Practice Range spawn passes the `0x1B9F` plane at y 11.2633 (a
    /// player clip: it stops her body, not the hook) and meets the `0x04C0`
    /// ceiling at y 12.6617. Measured in the game (2026-11-19): the
    /// client's cast end wrote (54.5654, 12.6617, 43.9388) from this origin
    /// and way; the server, casting with `0x1FDF`, stopped at the clip and
    /// pulled her client there (refs report `Grapple.md` "DayGrapple2").
    /// A shot without a profile takes `0001`, which stores no `m_category`
    /// either: its derived mask is `hitscan::DEFAULT_MAP_MASK`, and it passes the
    /// clip as the hook does. `0001`'s rays test the bodies' hit shapes
    /// (`m_0220680A` 9, `hitscan::DEFAULT_MEETS_BODIES`); the hook's don't
    /// (it stores none), so it passes the bodies too.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range scene"]
    fn the_grappling_hook_and_profileless_shots_pass_the_range_spawns_player_clip() {
        const HOOK_PROFILE: u64 = 0x0690_0000_0000_0018;
        const SHOT_PROFILE: u64 = 0x0690_0000_0000_0001;
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        assert_eq!(
            assets.ray_profiles.map_mask(Some(SHOT_PROFILE)),
            crate::hitscan::DEFAULT_MAP_MASK
        );
        assert_eq!(
            assets.ray_profiles.meets_bodies(Some(SHOT_PROFILE)),
            crate::hitscan::DEFAULT_MEETS_BODIES
        );
        assert!(!assets.ray_profiles.meets_bodies(Some(HOOK_PROFILE)));
        // `0001` passes the dead and the ones with a status, the projectiles'
        // `0002` and the hook only the latter, `0016` nobody.
        let deny = |profile| assets.ray_profiles.deny_mask(Some(profile));
        assert_eq!(deny(SHOT_PROFILE), crate::hitscan::DEFAULT_DENY_MASK);
        assert_eq!(deny(0x0690_0000_0000_0002), crate::scene::SHIELDED);
        assert_eq!(deny(HOOK_PROFILE), crate::scene::SHIELDED);
        assert_eq!(deny(0x0690_0000_0000_0016), 0);
        let scene = assets.prepare(GameMap::practice_range()).unwrap();
        let origin = [54.565_429_687_5, 2.5, 42.147_460_937_5];
        let way = [0.0, 0.984_815_180_301_666_3, 0.173_606_216_901_201_22];
        let client = [54.5654, 12.6617, 43.9388];
        for profile in [Some(HOOK_PROFILE), None] {
            let hit = scene
                .map_rays()
                .cast(None, origin, way, 20.0, profile)
                .unwrap()
                .unwrap();
            assert!(
                (0..3).all(|axis| (hit.point[axis] - client[axis]).abs() < 1e-3),
                "{profile:?}: {hit:?}"
            );
        }
        // The clip is there, and stops a ray of the class defaults' mask.
        let clip = scene
            .rays
            .cast_ray(origin, way, 20.0, 0x1FDF)
            .unwrap()
            .unwrap();
        assert_eq!(clip.mask, 0x1B9F);
        assert!((clip.point[1] - 11.2633).abs() < 1e-3, "{clip:?}");
    }

    /// Tactical Visor in the Practice Range as the match runs it: Soldier:
    /// 76 stands on the walk below the spawn, 10 m from the Training Bot
    /// `80008805`, looking 6° beside it, with a full meter; ABILITY_3 begins
    /// `0259`'s ultimate, whose search st7 aims its cone at his heading and
    /// pitch (`-STU_40AC5AE4(owner())`, which the server answered with
    /// nothing before: the cone field failed and the search found no
    /// target) and finds the bot among the match's listed bodies.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range pack"]
    fn the_visor_finds_a_range_bot_beside_the_aim() {
        use crate::{
            combat::{Combat, PlayerTarget},
            replication::BodyStep,
        };
        use lucy_script::wire::{Value as ScriptValue, Variables};
        use lucy_wire::commands::Command;
        const ABILITY_3: u32 = 0x20;
        let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        assets.set_bot_unknowns(Unknowns::Tolerate);
        let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
        let hero = scene.heroes().get(SOLDIER).unwrap();
        let feet = [44.76, 2.0, 20.8];
        let bot = &scene.bots()[5];
        let (target, [bx, _, bz]) = (bot.entity, bot.position);
        assert_eq!(target, BOT_ENTITY + 5);
        let yaw = (((bx - feet[0]).atan2(bz - feet[2]) + 6f64.to_radians()) * 65536.0
            / std::f64::consts::TAU) as i32;
        let mover = scene.player_mover_at(hero.body, 0, feet, yaw).unwrap();
        let spawn = OwnerBodySpawn {
            slot: 0,
            controller: 0xa000_0100,
            entity: 0xa000_0101,
            body_filter: team_bit(0).unwrap(),
            frame: FIRST_TICK,
            pose: mover.pose(),
            quanta: RETAIL_QUANTA,
            mode_random: scene.mode_random(),
            ai: None,
            respawn_held: false,
        };
        let mut combat = Combat::new(&scene);
        let mut runtime = scene.owner_body_runtime(hero, spawn).unwrap().unwrap();
        // The game identifier every new body gets (`01C7` turns #2426e on),
        // and a full meter.
        runtime
            .receive_message(
                0,
                0x0240_0000_0000_002d,
                Variables::from([(0x29, ScriptValue::Asset(0))]),
            )
            .unwrap();
        runtime
            .set_entity_variables(&Variables::from([(342, ScriptValue::Float(2310.0))]))
            .unwrap();
        let me = PlayerTarget {
            published_hero: None,
            body: spawn.entity,
            owner: spawn.controller,
            possession: lucy_script::expr::BodyPossession::same(Some(spawn.entity)),
            velocity: None,
            team: 0,
            filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
            pose: scene.body_target(hero.body, feet, yaw, false),
            eye_position: None,
            dead: false,
            health: None,
            hardpoints: scene.body_hardpoints(hero.body),
            model_frames: scene.body_model_frames(hero.body),
            tags: scene.body_tags(hero.body),
            ai: None,
            dealt: Vec::new(),
            movement_parent: None,
        };
        // The visor's search begins about 1.2 s after the press.
        for frame in spawn.frame + 1..spawn.frame + 120 {
            scene.step_bots(frame, &[]);
            combat.record_poses(&scene, std::slice::from_ref(&me), frame);
            runtime.set_target_candidates(&combat.target_candidates(&scene));
            let command = Command {
                frame,
                buttons: if frame == spawn.frame + 30 {
                    ABILITY_3
                } else {
                    0
                },
                yaw,
                ..Command::default()
            };
            runtime.see_targets(&combat.rewind(&scene, RETAIL_QUANTA), &command);
            runtime.advance(command, &mover, BodyStep::Posed).unwrap();
        }
        let snapshot = runtime.snapshot().unwrap();
        let Some(ScriptValue::Array(found)) = snapshot.variables.get(&2337) else {
            panic!("no visor targets: {:#?}", snapshot.assumptions);
        };
        assert!(
            found.contains(&ScriptValue::Entity(target)),
            "{found:x?} {:#?}",
            snapshot.assumptions
        );
    }
}
