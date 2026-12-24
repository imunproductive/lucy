//! Prepared owner statescript for a live body in build 104319.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};

use serde_json::Value as Json;

use crate::{
    combat::{BodyCombat, DeathCamera, PosedHitscan, PosedProjectile, PosedShot, TargetRewind},
    hitscan::aim_direction,
    instance::RETAIL_QUANTA,
    others::ObserverActivity,
    pools::{BODY_GRAPH, FALLBACK_POOLS, HealthPools},
    projectiles::{ProjectileLeases, local_prediction, predicted_sync, projectiles_per_shot},
    replication::{BodyStep, OwnerBodyRuntime, RESPAWN_READY, hero_setting_variables},
    scene::target_tags_component,
    weapon_spread::{fan_directions, lifted, ring_directions, shot_directions, shot_seed},
};
use lucy_content::{hero_settings::HeroSettings, heroes::Hero};
#[cfg(any(test, feature = "fixtures"))]
use lucy_content::{heroes::SOLDIER, maps::PRACTICE_RANGE_MODE};
use lucy_core::guid::parse_guid;
use lucy_physics::{mover::Mover, mover::modifiers::MovementModifiers};
use lucy_script::{
    ai_definitions::AiControl,
    codecs::CodecTable,
    expr::{EntityRelation, EvalError, Scope, Variable, team_from_filter, to_float},
    graph::{GraphStore, Node},
    map_tags::MapTags,
    placed::{DummyChange, EntityVolumes, NextDummy},
    player::{MODE_OVERTIME, PlayerWorld},
    snapshot::{SnapshotEncoder, View},
    timeline::FRAME_MS,
    vitals::Vitals,
    vm::{
        AssistLink, AuraChange, BodyEffects, BodyVelocity, Component, DOWNED, GameMessage,
        Knockback, MAX_INIT_WORK, MapRays, MessageEnd, Motion, MoveRequest, ParentWrite, Pickup,
        PlayRequest, RaisedCriteria, Root, Scaled, ScopeChange, ScopeSource, ShotEvent, Site,
        Snapshot, StateKind, TargetCandidate, TrackedStat, Unknowns, World,
    },
    voice_lines::VoiceLine,
    weapons::{
        ActorRadii, DamageTags, ExpiryVolley, HitDefinition, ProjectileBallistics,
        ProjectileImpactSpawn, contact_map_radius, launch_direction, launch_lift, pellet_fan,
        pellet_rings, ray_profile,
    },
    wire::{Value, Variables},
};
use lucy_wire::{
    commands::Command,
    entity::{Component as EntityComponent, GAME_MODE_ENTITY, Movement, MovementParent},
};

/// The body's dead flag (`lucy_script::bot::DEAD_FLAG`, entity variable #478).
const DEAD_FLAG: u32 = lucy_script::bot::DEAD_FLAG;
/// The native that answers the body's move-speed scale.
const SPEED_SCALE: &str = "STU_ED807E07";

/// The map a player body's scripts meet: its collision for their ray casts
/// and its tagged placeables for their tag queries.
#[derive(Clone)]
pub struct BodyMap {
    pub rays: Arc<dyn MapRays>,
    pub tags: Arc<MapTags>,
    /// The areas of the map's rooms and capture points
    /// ([`crate::map_areas::MapVolumes`]).
    pub volumes: Arc<dyn EntityVolumes>,
}

/// The mode graph's message that tells a body its respawn time (`06FD.025`),
/// and its seconds parameter (`00B7`).
const RESPAWN_MESSAGE: u64 = 0x0240_0000_0000_06fd;
const RESPAWN_SECONDS: u32 = 0x00b7;

#[derive(Clone, Copy)]
pub struct OwnerBodySpawn {
    pub controller: u32,
    pub entity: u32,
    pub body_filter: u64,
    pub slot: u8,
    pub frame: u32,
    pub pose: Movement,
    pub quanta: u32,
    /// The match's value of the mode entity's component 114 field 9
    /// ([`crate::scene::mode_create`]), which the mode body script `0C8E`
    /// reads (`STU_B182C5C9`).
    pub mode_random: f32,
    /// The AI entity that possesses an AI hero's body (none for a human's):
    /// the body's graphs read their AI damage from its profile.
    pub ai: Option<AiControl>,
    /// The mode graph holds `06FD` to every entity now (`ModeRunner::held`),
    /// so the body takes it from there and the factory leaves its copy
    /// ([`ModeBody::respawn_seconds`]) out.
    pub respawn_held: bool,
}

/// What the game mode adds to each player body: its team's body script
/// and the respawn time the mode graph tells it.
///
/// Retail: each team of a mode (`0C5` `m_teams`) names a graph every body
/// of the team runs, `m_bodyScript` (`0C8E` for the PvP modes and the
/// Practice Range `005A`). The mode graph (`13C0`, `0F4A`, `0EC2`) sends
/// every player body `06FD.025` with the respawn seconds (`00B7`) from a
/// SendGameMessage state (`STU_38EE1100`, `13C0` st15) that runs the whole
/// match. `0C8E` waits for that message (st2) before it watches the dead
/// flag #478 (st0), and on death counts the respawn time down in #384
/// (ChaseVar st1) with the HUD stacks #6034 (seconds) and #6036 (share
/// left). See `D:/Work/Coding/refs/reports/DeathCam.md`.
///
/// Where the server runs the mode graph (the Practice Range's `13C0`,
/// `crate::mode_script`), it holds `06FD` to every entity and the room
/// gives it to each body once (`crate::messages::deliver_held`). Where it
/// doesn't (every PvP mode today, their gaps, `lucy_script::mode`), the
/// body takes `06FD` from the mode as it starts. Either way the body counts
/// its respawn once its mode script took `06FD`. Assumptions: the mode body
/// script is the body's last root instance, after the hero's weapons (the
/// instance order retail uses is not known); the stand-in `06FD` comes on
/// the body's first frame, with `00B7` alone (`13C0` sends only that;
/// `0F4A`'s other parameters are left out).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModeBody {
    /// `m_bodyScript` by team (`TeamIndex`, as the body's filter bits give
    /// it).
    pub scripts: BTreeMap<i64, u32>,
    /// The seconds of the mode graph's `06FD.025` the body takes as it
    /// starts, in the place of a mode graph the server doesn't run; none
    /// where it runs it (`SceneAssets::prepare_owner_body`).
    pub respawn_seconds: Option<i64>,
    /// The game struct's team entries (team, size; `instance::team_entries`),
    /// which `STU_D289FA32` reads.
    pub team_sizes: Vec<(u8, u8)>,
}

pub struct PlayerBodyFactory {
    graphs: Arc<GraphStore>,
    codecs: Arc<CodecTable>,
    mode: u64,
    ruleset: u64,
    hero: u64,
    definition: u64,
    hero_body: bool,
    roots: Vec<Root>,
    variables: Variables,
    pools: Option<HealthPools>,
    target_tags: Option<BTreeSet<u64>>,
    controller_on_fire: bool,
    combat: BodyCombat,
    unknowns: Unknowns,
    mode_body: ModeBody,
}

pub(crate) fn definition_hero(
    body: &lucy_script::graph::Body,
    source_hero: u64,
) -> io::Result<u64> {
    body.hero.as_deref().map_or(Ok(source_hero), |hero| {
        parse_guid(hero).ok_or_else(|| unsupported("the body definition has an invalid hero GUID"))
    })
}

/// Native hero inputs shared by ordinary creation and graph-created forms.
/// These are not graph state: 0B8B and the hero's graphs only read them.
pub(crate) fn extend_native_hero_variables(
    variables: &mut Variables,
    graphs: &GraphStore,
    hero: u64,
    mode: u64,
    ruleset: u64,
    ult_generation: Option<Variables>,
) {
    if let Some(values) = ult_generation {
        variables.extend(values);
    } else {
        variables.extend(lucy_script::ultimate::generation_variables(|key| {
            graphs.ruleset_value(key, hero, mode, ruleset)
        }));
    }
    variables.extend(
        hero_setting_variables(&HeroSettings::default(), hero)
            .filter(|(_, value)| *value != Value::Null),
    );
}

impl PlayerBodyFactory {
    #[cfg(any(test, feature = "fixtures"))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        graphs: Arc<GraphStore>,
        codecs: Arc<CodecTable>,
        mode: u64,
        ruleset: u64,
        hero: &Hero,
        pools: Option<HealthPools>,
        controller_on_fire: bool,
        combat: BodyCombat,
        unknowns: Unknowns,
        ult_generation: Option<Variables>,
        mode_body: ModeBody,
        probe: OwnerBodySpawn,
    ) -> io::Result<Self> {
        Self::prepare_definition(
            graphs,
            codecs,
            mode,
            ruleset,
            hero,
            hero.body,
            pools,
            controller_on_fire,
            combat,
            unknowns,
            ult_generation,
            mode_body,
            Some(probe),
        )
    }

    /// Prepare native services for this definition without probing when
    /// adopting an already running actor. Native definitions may inherit
    /// their hero from the graph that created them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_definition(
        graphs: Arc<GraphStore>,
        codecs: Arc<CodecTable>,
        mode: u64,
        ruleset: u64,
        hero: &Hero,
        definition: u64,
        pools: Option<HealthPools>,
        controller_on_fire: bool,
        combat: BodyCombat,
        unknowns: Unknowns,
        ult_generation: Option<Variables>,
        mode_body: ModeBody,
        probe: Option<OwnerBodySpawn>,
    ) -> io::Result<Self> {
        let body = graphs
            .bodies()
            .get(&definition)
            .or_else(|| graphs.entity_body(definition))
            .ok_or_else(|| unsupported("the body definition is absent from the graph bundle"))?;
        let hero_guid = definition_hero(body, hero.guid)?;
        let hero_body = body.hero_body;
        let roots = lucy_script::vm::player_roots(body, &graphs).map_err(unsupported)?;
        let health = pools.unwrap_or(FALLBACK_POOLS).total();
        let mut variables = lucy_script::vm::player_entity_variables(body, health, health);
        extend_native_hero_variables(
            &mut variables,
            &graphs,
            hero_guid,
            mode,
            ruleset,
            ult_generation,
        );
        let target_tags = body.target_tags.clone();
        let mut factory = Self {
            graphs,
            codecs,
            mode,
            ruleset,
            hero: hero_guid,
            definition,
            hero_body,
            roots,
            variables,
            pools,
            target_tags,
            controller_on_fire,
            combat,
            unknowns,
            mode_body,
        };
        // A mode body script the server can't run (refused content in a
        // debug build) leaves the body without it, as a mode graph that
        // doesn't run whole leaves the mode entity to the match flow
        // (`crate::mode_script`).
        let Some(probe) = probe else {
            return Ok(factory);
        };
        if let Err(error) = factory.probe(probe) {
            if factory.mode_body.scripts.is_empty() {
                return Err(error);
            }
            eprintln!(
                "mode {mode:016X}: {} runs without the mode body scripts {:04X?} ({error})",
                hero.name,
                factory.mode_body.scripts.values().collect::<Vec<_>>()
            );
            factory.mode_body = ModeBody {
                team_sizes: std::mem::take(&mut factory.mode_body.team_sizes),
                ..ModeBody::default()
            };
            factory.probe(probe)?;
        }
        Ok(factory)
    }

    /// Start a body and project its first owner frame, as the server would.
    fn probe(&self, spawn: OwnerBodySpawn) -> io::Result<()> {
        let runtime = self.start(spawn)?;
        let encoder = runtime.encoder();
        let snapshot = runtime
            .snapshot()
            .expect("successful body startup has a snapshot");
        let projected = encoder
            .project(snapshot, View::Owner)
            .map_err(unsupported)?;
        encoder.full(&projected).map_err(unsupported)?;
        Ok(())
    }

    pub fn start(&self, spawn: OwnerBodySpawn) -> io::Result<PlayerBodyRuntime> {
        self.start_on(spawn, None)
    }

    /// [`Self::start`] on a map whose collision the body's ray casts meet
    /// and whose tagged placeables its tag queries find (none: no map).
    pub fn start_on(
        &self,
        spawn: OwnerBodySpawn,
        map: Option<BodyMap>,
    ) -> io::Result<PlayerBodyRuntime> {
        if spawn.quanta != RETAIL_QUANTA {
            return Err(unsupported("the owner VM requires the 16 ms retail clock"));
        }
        let has_authored_pools = self.roots.iter().any(|root| root.graph == BODY_GRAPH);
        let mut world = PlayerWorld::new(
            Arc::clone(&self.graphs),
            spawn.controller,
            spawn.entity,
            spawn.body_filter,
            self.mode,
            self.hero,
        );
        world.ruleset = self.ruleset;
        world.body = Some(self.definition);
        world.ai = spawn.ai;
        world.position = spawn.pose.position;
        world.mode_random = Some(spawn.mode_random);
        if let Some(map) = map {
            world.map_rays = Some(map.rays);
            world.map_tags = Some(map.tags);
            world.volumes = Some(map.volumes);
        }
        world.movement = spawn.pose;
        // A new mover's (`Mover::speed_scale`): no move yet.
        world.speed_scale = Some(1.0);
        world.knockback_scale = Some(1.0);
        // A new body stands: its eye before the first move (graphs that
        // start a search from it at once, Wrecking Ball's `1566` st9).
        world.eye_height = Some(self.combat.eyes.height(false));
        if !has_authored_pools {
            world.vitals = self.pools.unwrap_or(FALLBACK_POOLS).vitals();
        }
        world.pool_types_known = self.pools.is_some() || has_authored_pools;
        world.target_tags = self.target_tags.clone();
        world.controller_on_fire = self.controller_on_fire;
        world.unknowns = self.unknowns;
        world.team_sizes = self.mode_body.team_sizes.clone();
        let team = team_from_filter(spawn.body_filter);
        let mut roots = self.roots.clone();
        let mode_script = self.mode_body.scripts.get(&team).copied();
        if let Some(graph) = mode_script {
            let id = roots.last().map_or(Some(1), |root| root.id.checked_add(1));
            let id = id.ok_or_else(|| unsupported("no instance id left for the mode body"))?;
            roots.push(Root::new(id, graph));
        }
        // A custom match's ruleset values, which the client's graphs read
        // only as the body's entity variables
        // (`GraphStore::body_variables`).
        let mut variables = self.variables.clone();
        variables.extend(self.graphs.body_variables(
            self.ruleset,
            self.hero,
            u8::try_from(team).ok(),
        ));
        let pose = self
            .combat
            .pose
            .as_ref()
            .and_then(|source| match source.start() {
                Ok(pose) => Some(pose),
                Err(reason) => {
                    tracing::warn!(target: "lucy::model_pose", "{source:?}: no live pose ({reason:?})");
                    None
                }
            });
        let mut component = Component::start_with(
            Arc::clone(&self.graphs),
            spawn.entity,
            variables,
            roots,
            spawn.frame,
            &mut world,
            MAX_INIT_WORK,
            pose.is_some(),
        )
        .map_err(unsupported)?;
        component
            .advance_frame(spawn.frame, &mut world)
            .map_err(unsupported)?;
        let seconds = self
            .mode_body
            .respawn_seconds
            .filter(|_| !spawn.respawn_held);
        let counted = mode_script.zip(seconds);
        if let Some((_, seconds)) = counted {
            component
                .receive_message(
                    0,
                    RESPAWN_MESSAGE,
                    Variables::from([(RESPAWN_SECONDS, Value::Integer(seconds))]),
                    &mut world,
                )
                .map_err(unsupported)?;
        }
        // The mode body script counts the respawn once it took `06FD`.
        let respawn_counter = mode_script.is_some_and(|graph| {
            self.graphs
                .graph(graph)
                .is_some_and(|graph| graph.sends_message(RESPAWN_READY))
        });
        world.vitals.clear_changed();
        self.finish(
            component,
            world,
            spawn,
            respawn_counter,
            counted.is_some() && respawn_counter,
            pose,
        )
    }

    /// Transfer the exact live VM and world without resetting actor roots,
    /// variables or pools. Hero forms acquire their mode graph once.
    pub(crate) fn adopt_actor(
        &self,
        mut spawn: OwnerBodySpawn,
        actor: crate::spawned::Actor,
        map: Option<BodyMap>,
    ) -> io::Result<PlayerBodyRuntime> {
        if spawn.quanta != RETAIL_QUANTA {
            return Err(unsupported("the owner VM requires the 16 ms retail clock"));
        }
        if actor.entity != spawn.entity || actor.creation.definition != self.definition {
            return Err(unsupported(
                "the live actor does not match its owner body definition",
            ));
        }
        let (mut component, mut world) = actor.into_parts();
        let actor_frame = u32::try_from(component.now_ms() / FRAME_MS)
            .map_err(|_| unsupported("the actor clock exceeds the owner frame range"))?;
        world.controller = spawn.controller;
        world.ai = spawn.ai;
        world.body_filter = spawn.body_filter;
        world.body = Some(self.definition);
        world.hero = self.hero;
        world.unknowns = self.unknowns;
        world.controller_on_fire = self.controller_on_fire;
        if self.hero_body {
            world.team_sizes = self.mode_body.team_sizes.clone();
        }
        world.position = spawn.pose.position;
        world.movement = spawn.pose;
        if let Some(map) = map {
            world.map_rays = Some(map.rays);
            world.map_tags = Some(map.tags);
            world.volumes = Some(map.volumes);
        }
        world.speed_scale.get_or_insert(1.0);
        world.knockback_scale.get_or_insert(1.0);
        world.eye_height = Some(self.combat.eyes.height(spawn.pose.flags & 2 != 0));
        // Catch up only when the owner's input clock is ahead. Advancing
        // retains instance ids and original state start timestamps.
        if spawn.frame > actor_frame {
            component
                .advance_frame(spawn.frame, &mut world)
                .map_err(unsupported)?;
        }
        spawn.frame = u32::try_from(component.now_ms() / FRAME_MS)
            .map_err(|_| unsupported("the actor clock exceeds the owner frame range"))?;
        if self.hero_body {
            let team = team_from_filter(world.body_filter);
            if let Some(&graph) = self.mode_body.scripts.get(&team) {
                let running = component.snapshot().is_some_and(|snapshot| {
                    snapshot
                        .instances
                        .values()
                        .any(|instance| instance.graph == graph)
                });
                if !running {
                    component
                        .add_instance(graph, Variables::new(), &mut world)
                        .map_err(unsupported)?
                        .ok_or_else(|| {
                            unsupported("the hero form's mode body graph did not start")
                        })?;
                    component.run_now(&mut world).map_err(unsupported)?;
                }
            }
        }
        // Its component recorded no animation plays from its start, so it
        // has no live model pose: hits meet its definition's rest pose.
        self.finish(component, world, spawn, false, false, None)
    }

    fn finish(
        &self,
        mut component: Component,
        mut world: PlayerWorld,
        spawn: OwnerBodySpawn,
        respawn_counter: bool,
        counts_respawn: bool,
        pose: Option<crate::model_pose::body::BodyPose>,
    ) -> io::Result<PlayerBodyRuntime> {
        let modifiers = component
            .movement_modifiers(&mut world)
            .map_err(unsupported)?;
        let leases = ProjectileLeases::from_authored(
            &self.graphs,
            component
                .snapshot()
                .ok_or_else(|| unsupported("the live body has no snapshot"))?,
            spawn.slot,
            spawn.frame,
            |instance, raw, config| {
                component.evaluate_state_config(instance, raw, config, &mut world)
            },
        )?;
        let runtime = PlayerBodyRuntime {
            component,
            world,
            codecs: Arc::clone(&self.codecs),
            modifiers,
            leases,
            frame: spawn.frame,
            combat: self.combat.clone(),
            respawn_counter,
            counts_respawn,
            pose,
            recall_vitals: None,
        };
        runtime.log_assumptions();
        Ok(runtime)
    }
}

/// The native movement facts the pose updater reads (`B72A50` position,
/// `B73D60` velocity, `B72760` rotation, `B71F70` pitch), from the mover's
/// record. Assumptions, all recorded in `docs/notes/behavior.md`: no
/// movement time scale (1), surface type 0, the rotation the record's yaw
/// (the heroes' bodies do not pitch or roll), the world velocity for the
/// animation velocity, no platform composition.
fn pose_movement(
    mover: &Mover,
    frame: u32,
) -> (
    crate::model_pose::biped::MovementInput,
    crate::model_pose::terrain::MovementInput,
) {
    let record = mover.record();
    let pose = mover.pose();
    let half = (record.yaw as u16 as f64) * std::f64::consts::PI / 65_536.0;
    let rotation = [0.0, half.sin() as f32, 0.0, half.cos() as f32];
    let position = [
        pose.position[0] as f32,
        pose.position[1] as f32,
        pose.position[2] as f32,
        0.0,
    ];
    let velocity = [
        pose.velocity[0] as f32,
        pose.velocity[1] as f32,
        pose.velocity[2] as f32,
        0.0,
    ];
    let parent = record.parent.map_or(0, |parent| parent.entity);
    let frame = record.frame.unwrap_or(frame);
    let movement = crate::model_pose::biped::MovementInput {
        frame,
        flags: record.flags,
        time_scale: 1.0,
        encoded_pitch: record.pitch as i16,
        movement_rotation: rotation,
        resolved_rotation: rotation,
        animation_velocity: velocity,
        world_velocity: velocity,
        position,
        input: record.throttles,
        secondary_input: record.input_throttles,
        last_input_frame: record.input_frame.unwrap_or(frame),
        parent_identity: parent,
        platform_transform: None,
        field_208: 0,
        vertical_velocity: record.velocity[1] as f32,
        gravity_scale: record.gravity as f32,
        surface_type: 0,
    };
    let terrain = crate::model_pose::terrain::MovementInput {
        quaternion: rotation,
        position,
        velocity,
        flags: record.flags,
        time_scale: 1.0,
        parent,
        stored_vertical_velocity: record.velocity[1] as f32,
        gravity_scale: record.gravity as f32,
        surface_type: 0,
    };
    (movement, terrain)
}

/// Every assumption once per server run, as the Python reference warned
/// once: the answers the server gives without knowing they are right,
/// including, in release builds, the graph content it tolerates.
pub(crate) fn log_assumption(graph: u32, node: Option<u16>, class: &str, answer: &str) {
    use std::{
        collections::{HashMap, HashSet},
        sync::{LazyLock, Mutex},
    };
    /// Graph, node and class of each assumption already logged.
    type Logged = HashMap<(u32, Option<u16>), HashSet<String>>;
    static LOGGED: LazyLock<Mutex<Logged>> = LazyLock::new(Mutex::default);
    let mut logged = LOGGED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let classes = logged.entry((graph, node)).or_default();
    if !classes.contains(class) {
        classes.insert(class.to_owned());
        eprintln!("statescript graph {graph:04X} node {node:?}: {class} -> {answer}");
    }
}

/// The directions of a shot's `count` projectiles or pellets around
/// `direction` as its launch lays them out on the client: rings
/// (`weapon_spread::ring_directions`; their jitter and an unset roll draw
/// from the tables at the shot's reconstructed seed) or a fan
/// (`weapon_spread::fan_directions`), for a volley of several a shot; else
/// none.
fn launch_layout(
    shot: &ShotEvent,
    node: &Node,
    direction: [f64; 3],
    count: u8,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<Vec<[f64; 3]>>, EvalError> {
    if let Some(rings) = pellet_rings(node, &mut evaluate)? {
        if rings.jitter != 0.0 || rings.roll.is_none() {
            log_assumption(
                shot.graph,
                Some(node.pos),
                "STU_613BDDB0",
                "ring jitter and roll seeded from the body, instance, state and counter",
            );
        }
        let base = shot_seed(shot, node.state.unwrap_or_default());
        return Ok(Some(ring_directions(
            direction,
            count,
            &rings,
            base,
            shot.ordinal,
        )));
    }
    Ok(pellet_fan(node, &mut evaluate)?
        .filter(|_| count > 1)
        .map(|(width, turn)| fan_directions(direction, count, width, turn)))
}

pub struct PlayerBodyRuntime {
    component: Component,
    world: PlayerWorld,
    codecs: Arc<CodecTable>,
    modifiers: Option<MovementModifiers>,
    leases: ProjectileLeases,
    frame: u32,
    /// The body's eyes and the Biotic Field.
    combat: BodyCombat,
    /// Its mode body script counts a respawn and sends `0685` once it took
    /// `06FD` (`counts_respawn`, from then on).
    respawn_counter: bool,
    counts_respawn: bool,
    /// The body's live gameplay pose ([`crate::model_pose::body`]).
    pose: Option<crate::model_pose::body::BodyPose>,
    /// The body's health while a movement recorder runs, which Recall restores.
    recall_vitals: Option<recall::RecallVitals>,
}

impl PlayerBodyRuntime {
    /// One command frame of the body's pose: the StateAnim plays and ends
    /// its graphs just ran, then the native updater and publication.
    fn tick_pose(&mut self, frame: u32, mover: &Mover) {
        let events = self.component.take_animation_events();
        let Some(pose) = self.pose.as_mut() else {
            return;
        };
        let (movement, terrain) = pose_movement(mover, frame);
        let categories =
            crate::model_pose::body::CATEGORY_VARIABLES.map(|id| self.component.entity_asset(id));
        pose.tick(crate::model_pose::body::PoseTick {
            frame,
            movement,
            terrain,
            scene: Some(mover.contacts()),
            events: &events,
            categories,
        });
        if tracing::enabled!(target: "lucy::pose", tracing::Level::DEBUG) {
            let record = mover.record();
            let yaw = f64::from(record.yaw as u16) * std::f64::consts::TAU / 65_536.0;
            let (sin, cos) = yaw.sin_cos();
            let root = lucy_script::expr::EntityTransform {
                rows: [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
                translation: mover.pose().position,
            };
            let shield = pose.frames().frame(root, Some(140), None);
            let arm = pose.frames().frame(root, Some(44), None);
            let cells: Vec<_> = pose.cells().iter().map(|cell| cell.unwrap_or(0)).collect();
            tracing::debug!(
                target: "lucy::pose",
                frame,
                events = events.len(),
                node140 = ?shield.map(|frame| (frame.rows, frame.translation)),
                node44 = ?arm.map(|frame| (frame.rows, frame.translation)),
                node28 = ?pose.frames().frame(root, Some(28), None).map(|frame| frame.translation),
                categories = ?categories,
                cells = ?cells,
                rows = ?pose.request_rows(),
                "pose"
            );
        }
    }

    fn log_assumptions(&self) {
        for item in self
            .component
            .snapshot()
            .into_iter()
            .flat_map(|snapshot| &snapshot.assumptions)
        {
            log_assumption(item.site.graph, item.site.node, &item.class, item.answer);
        }
        for item in self
            .component
            .snapshot()
            .into_iter()
            .flat_map(|snapshot| &snapshot.diagnostics)
        {
            if let lucy_script::vm::Issue::UnsupportedField(field) = &item.issue {
                log_assumption(
                    item.site.graph,
                    item.site.node,
                    field,
                    "unsupported field; see statescript diagnostic",
                );
            }
        }
    }

    /// `velocity` is the vector the movement state stores, `pose`'s the
    /// body's in the world ([`BodyVelocity`]).
    fn positioned(
        &mut self,
        pose: Movement,
        velocity: [f64; 3],
        parent: Option<MovementParent>,
        fresh: bool,
    ) {
        self.world.position = pose.position;
        self.world.velocity = velocity;
        // Its own body, as the target searches see it, stands where it moved.
        let entity = self.world.entity;
        if let Some(own) = self
            .world
            .targets
            .iter_mut()
            .flatten()
            .find(|candidate| candidate.entity == entity)
        {
            own.feet = pose.position;
            own.movement_parent = parent.map(|parent| parent.entity);
            own.velocity = Some(BodyVelocity {
                world: pose.velocity,
                stored: velocity,
            });
        }
        // Command gaps and timer advances retain the last movement record.
        self.world.movement_fresh = fresh;
        if fresh {
            self.world.movement = pose;
            self.record_recall_health();
        }
        // The native relationship is the mover's current parent even
        // when a timer-only advance retains the previous movement sample.
        self.world.movement.parent = parent;
    }
}

impl OwnerBodyRuntime for PlayerBodyRuntime {
    fn passes_weapon_filter(
        &mut self,
        shot: &ShotEvent,
        path: lucy_script::weapons::HitFilterPath,
        candidate: u32,
    ) -> bool {
        match self
            .component
            .passes_weapon_filter(shot, path, candidate, &mut self.world)
        {
            Ok(passes) => passes,
            Err(error) => {
                tracing::debug!(target: "lucy::hits", ?shot, candidate, ?path,
                    %error, "weapon target predicate unavailable");
                false
            }
        }
    }

    fn vitals(&self) -> Option<&Vitals> {
        Some(&self.world.vitals)
    }

    fn eye_position(&self) -> Option<[f64; 3]> {
        self.world
            .eye(
                Site {
                    entity: self.world.entity,
                    instance: 0,
                    graph: 0,
                    node: None,
                },
                self.world.entity,
            )
            .map(|(point, _)| point)
    }

    fn filter_word(&self) -> Option<u64> {
        Some(self.world.body_filter)
    }

    fn take_health_update(&mut self) -> Option<EntityComponent> {
        let vitals = &mut self.world.vitals;
        if !vitals.has_changed() {
            return None;
        }
        vitals.clear_changed();
        Some(vitals.cumulative_component())
    }

    fn placed(&mut self, pose: Movement) -> io::Result<()> {
        self.positioned(pose, pose.velocity, pose.parent, true);
        self.component.placed(&mut self.world).map_err(unsupported)
    }

    fn take_target_tags_update(&mut self) -> Option<EntityComponent> {
        self.world
            .take_target_tag_change()
            .map(|lists| target_tags_component(&lists))
    }

    fn snapshot(&self) -> Option<&Snapshot> {
        self.component.snapshot()
    }

    fn encoder(&self) -> SnapshotEncoder<'_> {
        SnapshotEncoder::new(&self.world.graphs, &self.codecs).with_unknowns(self.world.unknowns())
    }

    fn advance(&mut self, command: Command, mover: &Mover, step: BodyStep) -> io::Result<()> {
        if command.frame <= self.frame
            || (step != BodyStep::UnposedTimer && command.frame != self.frame.saturating_add(1))
        {
            return Err(unsupported(
                "the owner VM frame is outside the command sequence",
            ));
        }
        let record = mover.record();
        self.positioned(
            mover.pose(),
            record.velocity,
            record.parent,
            step == BodyStep::Posed,
        );
        self.world.model_lift = mover.model_lift();
        let speed_scale = Some(mover.speed_scale());
        let speed_changed = self.world.speed_scale != speed_scale;
        self.world.speed_scale = speed_scale;
        self.world.knockback_scale = Some(mover.knockback_scale());
        self.world.trial = Some(mover.trial());
        self.world.eye_height = Some(self.combat.eyes.height(mover.crouched()));
        // The client's speed-scale native (`Eval_STU_ED807E07`
        // 0x7FF789BE3570) makes the state that evaluates it a dependent of
        // the mover (kind 17, `0x7FF789AEBA60`): a stack of it takes the
        // new scale when the mover's changes (Rocket Punch `#9339`, its wall
        // check's distance, during the dash).
        if speed_changed {
            self.component
                .natives_changed(&[SPEED_SCALE], &mut self.world)
                .map_err(unsupported)?;
        }
        if step == BodyStep::UnposedTimer {
            self.component
                .advance_frame(command.frame, &mut self.world)
                .map_err(unsupported)?;
        } else {
            self.world.throttles = [command.right, command.forward];
            self.component
                .advance_command(command, &mut self.world)
                .map_err(unsupported)?;
            self.modifiers = self
                .component
                .movement_modifiers(&mut self.world)
                .map_err(unsupported)?;
        }
        self.frame = command.frame;
        self.tick_pose(command.frame, mover);
        self.record_recall_health();
        self.apply_recall_health_motions(mover)?;
        self.log_assumptions();
        Ok(())
    }

    fn model_frames(&self) -> Option<Arc<lucy_script::expr::ModelFrames>> {
        self.pose.as_ref().map(|pose| Arc::clone(pose.frames()))
    }

    fn hit_pose(&self) -> Option<&Arc<crate::model_pose::hit::HitPose>> {
        self.pose.as_ref()?.hit_pose()
    }

    fn frame_ms(&self) -> u32 {
        FRAME_MS as u32
    }

    fn observer_activity(&self) -> Option<ObserverActivity> {
        let snapshot = self.component.snapshot()?;
        Some(ObserverActivity::of(
            snapshot,
            &self.world.graphs,
            &self.codecs,
        ))
    }

    fn movement_modifiers(&self) -> Option<&MovementModifiers> {
        self.modifiers.as_ref()
    }

    fn owner_needs_records(&self) -> bool {
        self.component.snapshot().is_some_and(|snapshot| {
            crate::replication::server_shows_owner_movement(
                snapshot,
                &self.world.graphs,
                self.modifiers.as_ref(),
            )
        })
    }

    fn projectile_leases(&self) -> Option<&ProjectileLeases> {
        (!self.leases.blocks().is_empty()).then_some(&self.leases)
    }

    fn vitals_mut(&mut self) -> Option<&mut Vitals> {
        Some(&mut self.world.vitals)
    }

    /// driver.py `BodyScript.set_health`: the pools' entity variables
    /// ([`lucy_script::vitals::HEALTH_VARIABLES`]), and a body with nothing
    /// left is dead to its own script (the client's LogicalButton takes no presses). A body
    /// that dies also raises its dead flag #478: no graph writes it, and
    /// the graphs that show a body to others read it (`0D24`'s health bar
    /// and name tag, `01CF`), so the server sets it as it does for a dying
    /// bot. Clearing it on revival lets `01CB` end its death-camera subgraph
    /// and `0C8E` return to its living path, on the existing instances.
    fn health_changed(&mut self) -> io::Result<()> {
        self.record_recall_health();
        for (variable, value) in self.world.vitals.health_variables() {
            self.component
                .set_entity_variable(variable, Value::Float(value), &mut self.world)
                .map_err(unsupported)?;
        }
        let dead = self.world.vitals.total() <= 0.0;
        if dead || self.component.owner_dead() {
            self.component
                .set_entity_variable(DEAD_FLAG, Value::Bool(dead), &mut self.world)
                .map_err(unsupported)?;
        }
        self.component.set_owner_dead(dead);
        if let Some(downed) = self.world.effects.downed(&self.world.vitals) {
            self.component
                .set_entity_variable(DOWNED, Value::Bool(downed), &mut self.world)
                .map_err(unsupported)?;
        }
        self.component
            .health_changed(&mut self.world)
            .map_err(unsupported)
    }

    fn change_aura(&mut self, change: &AuraChange) -> io::Result<()> {
        self.component
            .change_aura(change, &mut self.world)
            .map_err(unsupported)?;
        self.log_assumptions();
        Ok(())
    }

    fn take_aura_changes(&mut self) -> Vec<AuraChange> {
        self.world.take_aura_changes()
    }

    fn change_scope(&mut self, change: &ScopeChange) -> io::Result<Option<u16>> {
        let opened = self
            .component
            .change_scope(change, &mut self.world)
            .map_err(unsupported)?;
        self.log_assumptions();
        Ok(opened)
    }

    fn set_ability_cooldown(&mut self, button: i64, value: f64) -> io::Result<()> {
        self.component
            .set_ability_cooldown(button, value, &mut self.world)
            .map_err(unsupported)?;
        self.log_assumptions();
        Ok(())
    }

    fn ability_cooldown(&self, button: i64) -> f64 {
        self.component.ability_cooldown(button).unwrap_or(0.0)
    }

    fn entity_variable(&self, id: u32) -> Value {
        self.component
            .resolved_variable(
                0,
                Variable {
                    scope: Scope::Entity,
                    id,
                },
            )
            .unwrap_or(Value::Null)
    }

    fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        self.world.take_scope_changes()
    }

    fn scope_opened(&mut self, source: ScopeSource, target: u32, instance: u16) {
        self.component.scope_opened(source, target, instance);
    }

    fn take_play_requests(&mut self) -> Vec<PlayRequest> {
        self.world.take_play_requests()
    }

    fn take_entity_changes(&mut self) -> Vec<lucy_script::player::EntityChange> {
        self.world.take_entity_changes()
    }

    fn take_possession_changes(&mut self) -> Vec<lucy_script::vm::PossessionChange> {
        self.world.take_possession_changes()
    }

    fn set_possession_bodies(
        &mut self,
        bodies: lucy_script::expr::BodyPossession,
    ) -> io::Result<()> {
        if self.world.bodies == Some(bodies) {
            return Ok(());
        }
        self.world.bodies = Some(bodies);
        self.component
            .natives_changed(
                &[
                    "STU_F7262B36",
                    "STU_DB742151",
                    "STU_0AC15F78",
                    "STU_00707E1E",
                    "STU_69DBE90D",
                ],
                &mut self.world,
            )
            .and_then(|()| self.component.run_now(&mut self.world))
            .map_err(unsupported)
    }

    fn play_script(&mut self, request: &PlayRequest) -> io::Result<bool> {
        self.component
            .play_script(request, &mut self.world)
            .map_err(unsupported)?;
        // The played graph's movement mods (Press Button `1381`'s jump
        // intent) for the mover (`WorldDelivery::play_on_body`).
        self.modifiers = self
            .component
            .movement_modifiers(&mut self.world)
            .map_err(unsupported)?;
        self.log_assumptions();
        Ok(true)
    }

    fn publish_projectile_output(&mut self, shot: ShotEvent, entity: u32) -> io::Result<bool> {
        self.component
            .publish_projectile_entity_output(shot, entity, &mut self.world)
            .map_err(unsupported)
    }

    fn projectile_output_due(&self, shot: &ShotEvent) -> bool {
        self.component.has_projectile_entity_output(shot)
    }

    fn take_knockbacks(&mut self) -> Vec<Knockback> {
        self.world.take_knockbacks()
    }

    fn take_parent_writes(&mut self) -> Vec<ParentWrite> {
        self.world.take_parent_writes()
    }

    fn take_body_moves(&mut self) -> Vec<lucy_script::vm::BodyMove> {
        self.world.take_body_moves()
    }

    fn set_next_dummy(&mut self, next: Option<NextDummy>) {
        self.world.next_dummy = next;
    }

    fn take_dummy_changes(&mut self) -> Vec<DummyChange> {
        self.world.take_dummy_changes()
    }

    fn effects(&self) -> Option<&BodyEffects> {
        Some(&self.world.effects)
    }

    fn attachment(&self) -> Option<lucy_script::vm::ModelAttachment> {
        self.component.native_attachment().copied()
    }

    /// Its graphs' modifiers, their party filters tested on `other` by the
    /// body's VM (Deflect's `03A3` st59: the attacker in front of Genji).
    fn combat_scale(&mut self, kind: u64, tags: &mut DamageTags, other: u32) -> Scaled {
        let passed = self.component.passed_party_filters(
            &mut self.world,
            |world| &world.effects,
            kind,
            other,
        );
        self.world.effects.scale(kind, tags, &passed)
    }

    fn assists(&self) -> Vec<AssistLink> {
        let now = self.component.now_ms();
        self.world.effects.assists(now).cloned().collect()
    }

    fn receive_message(
        &mut self,
        sender: u32,
        message: u64,
        parameters: Variables,
    ) -> io::Result<usize> {
        let entries = self
            .component
            .receive_message(sender, message, parameters, &mut self.world)
            .map_err(unsupported)?;
        self.counts_respawn |= message == RESPAWN_MESSAGE && self.respawn_counter;
        self.log_assumptions();
        Ok(entries)
    }

    fn end_message(&mut self, sender: u32, message: u64) -> io::Result<()> {
        self.component
            .end_message(sender, message, &mut self.world)
            .map_err(unsupported)?;
        self.log_assumptions();
        Ok(())
    }

    fn take_messages(&mut self) -> Vec<GameMessage> {
        self.world.take_messages()
    }

    fn take_message_ends(&mut self) -> Vec<MessageEnd> {
        self.world.take_message_ends()
    }

    fn take_message_updates(&mut self) -> Vec<GameMessage> {
        self.world.take_message_updates()
    }

    fn held_sends(&self) -> Vec<MessageEnd> {
        self.component.held_sends()
    }

    fn take_revive(&mut self) -> bool {
        self.world.take_revive()
    }

    fn set_victim_tags(&mut self, victim: u32, tags: BTreeSet<u64>) {
        self.world.victim_tags = Some((victim, tags));
    }

    fn take_criteria(&mut self) -> Vec<RaisedCriteria> {
        self.world.take_criteria()
    }

    fn answer_criteria(&mut self, raised: RaisedCriteria, tick: u32) -> Option<VoiceLine> {
        self.world.answer_criteria(raised, tick)
    }

    fn take_voices(&mut self) -> Vec<VoiceLine> {
        self.world.take_voices()
    }

    fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        self.world.take_tracked_stats()
    }

    fn take_environment_credits(&mut self) -> Vec<lucy_script::vm::EnvironmentCredit> {
        self.world.take_environment_credits()
    }

    fn take_move_requests(&mut self, frame: u32) -> Vec<MoveRequest> {
        self.component.take_move_requests(frame)
    }

    /// match.py `body_command`: the move's end is due at the frame's time.
    fn finish_move(&mut self, request: MoveRequest, arrived: bool, frame: u32) -> io::Result<()> {
        let due = u64::from(frame) * FRAME_MS;
        let delay = due.saturating_sub(self.component.now_ms());
        self.component
            .finish_move(
                request.instance,
                request.raw_state,
                arrived,
                delay,
                &mut self.world,
            )
            .map_err(unsupported)
    }

    fn take_motions(&mut self) -> Vec<Motion> {
        self.component.take_motions()
    }

    fn set_target_candidates(&mut self, candidates: &[TargetCandidate]) {
        let targets = self.world.targets.get_or_insert_with(Vec::new);
        targets.clear();
        targets.extend_from_slice(candidates);
    }

    fn set_pickups(&mut self, pickups: &[Pickup]) {
        self.world.pickups = Some(pickups.to_vec());
    }

    fn set_map_variables(&mut self, variables: &Arc<[(u32, Variables)]>) -> io::Result<()> {
        if self
            .world
            .map_variables
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, variables))
        {
            return Ok(());
        }
        let previous = self.world.install_foreign_snapshot(variables);
        self.component
            .foreign_snapshot_changed(
                previous.as_deref().unwrap_or(&[]),
                variables,
                &mut self.world,
            )
            .map_err(unsupported)
    }

    fn set_cosmetics(&mut self, cosmetics: lucy_script::wheel::Cosmetics) {
        self.world.cosmetics = cosmetics;
    }

    /// The killer's possessor as the body's graphs would ask it
    /// (`STU_DB742151`): its own controller (an AI hero's AI entity) for a
    /// self-kill, else the controller the match lists for the killing body.
    fn death_camera(&mut self, killer: u32) -> Option<DeathCamera> {
        let site = Site {
            entity: self.world.entity,
            instance: 0,
            graph: 0,
            node: None,
        };
        let killer_controller = self
            .world
            .related_entity(site, EntityRelation::Controller, killer)
            .unwrap_or(0);
        Some(DeathCamera {
            killer_controller,
            position: self.world.position,
        })
    }

    fn see_targets(&mut self, rewind: &TargetRewind<'_>, command: &Command) {
        rewind.seen(command, self.world.seen.get_or_insert_with(Vec::new));
    }

    /// A changed variable (a hero setting, a kept ultimate charge) queues a
    /// re-evaluation of the states that watch it (`01CF` st115/st116, `0B8B`
    /// st6), which runs now, so the next frame carries the result.
    fn set_entity_variables(&mut self, variables: &Variables) -> io::Result<()> {
        for (&id, value) in variables {
            self.component
                .set_entity_variable(id, value.clone(), &mut self.world)
                .map_err(unsupported)?;
        }
        self.component.run_now(&mut self.world).map_err(unsupported)
    }

    fn counts_respawn(&self) -> bool {
        self.counts_respawn
    }

    fn set_mode_overtime(&mut self, overtime: bool) -> io::Result<()> {
        self.world.mode_overtime = overtime;
        self.component
            .foreign_variable_changed(GAME_MODE_ENTITY, MODE_OVERTIME, &mut self.world)
            .map_err(unsupported)?;
        self.component.run_now(&mut self.world).map_err(unsupported)
    }

    fn take_shots(&mut self, command: Option<Command>, mover: &Mover) -> Vec<PosedShot> {
        // Its graphs' health changes (quick melee `0043` st4), as its shots
        // only once its script is complete.
        let health: Vec<_> = self
            .world
            .take_health_changes()
            .into_iter()
            .map(PosedShot::Health)
            .collect();
        let Some(shots) = self.component.take_shots() else {
            return Vec::new();
        };
        let Some(command) = command else {
            return health;
        };
        let [x, y, z] = mover.pose().position;
        let origin = [x, y + self.combat.eyes.height(mover.crouched()), z];
        let aim = aim_direction(&command);
        let mut posed: Vec<_> = shots
            .into_iter()
            .filter_map(|shot| {
                let node = self.component.shot_node(&shot)?;
                let mut evaluate = |config: &Json| {
                    self.component
                        .evaluate_shot_config(&shot, config, &mut self.world)
                };
                // The volley's own direction replaces the aim where its
                // launch gives one (the Tactical Visor's target), as the
                // shooter's client aims it; a launch the server can't
                // evaluate keeps the aim.
                let aim = launch_direction(node, &mut evaluate)
                    .ok()
                    .flatten()
                    .unwrap_or(aim);
                // The volley's growing spread turns the aim, each pellet its
                // own way (a guessed seed; `weapon_spread::shot_directions`).
                let pellets = projectiles_per_shot(node, &mut evaluate).ok()?;
                let mut spreads = shot_directions(&shot, node, aim, pellets, &mut evaluate).ok()?;
                let spread = spreads[0];
                // Every direction the shot leaves along takes its launch's
                // lift last (`weapon_spread::lifted`).
                let lift = launch_lift(node, &mut evaluate).ok()?;
                let log_spread = || {
                    if spreads.iter().any(|&spread| spread != aim) {
                        log_assumption(
                            shot.graph,
                            Some(node.pos),
                            "STU_239B571E",
                            "spread seeded from the body, instance, state and counter",
                        );
                    }
                };
                let speed = node.field("m_projectileSpeed").unwrap_or(&Json::Null);
                if !speed.is_null() && to_float(&evaluate(speed).ok()?) != 0.0 {
                    let projectiles = pellets;
                    let ballistics = ProjectileBallistics::from_authored(node, &mut evaluate)
                        .inspect_err(|error| {
                            log_assumption(
                                shot.graph,
                                Some(node.pos),
                                &error.to_string(),
                                "unsupported shot configuration; projectile not launched",
                            );
                        })
                        .ok()??;
                    // The native burst seed names the parent projectile,
                    // not the shooter's body. Capture the evaluated child
                    // config and canonical predicted identity together.
                    let expiry_volley =
                        match ExpiryVolley::from_authored(node, &mut evaluate).ok()? {
                            Some(volley) => Some((
                                self.leases.entity(ballistics.definition?, shot.frame, 0)?,
                                volley,
                            )),
                            None => None,
                        };
                    for class in &ballistics.unmodelled {
                        log_assumption(shot.graph, None, class, "flies as if it weren't there");
                    }
                    // projectiles.py `fired`: the owner's client shoots a
                    // networked, predicted volley's projectile under its
                    // body's lease, and the server confirms and releases it;
                    // combat.py `_shoot`: any other flies only for its damage.
                    // The volley's aim id (`m_aimID`) changes nothing here:
                    // the server aims from the eye along the command, as it
                    // does for Tracer's pistols, whose volley has one too.
                    let leased = node.is_networked()
                        && local_prediction(node)
                        && predicted_sync(node, &mut evaluate).ok()?
                        && ballistics
                            .definition
                            .and_then(|definition| self.leases.entity(definition, shot.frame, 0))
                            .is_some();
                    // The entity it leaves where it lands, as this state
                    // evaluates it now: the Biotic Field canister's field,
                    // Torbjörn's turret, the Steel Trap.
                    let site = Site {
                        entity: shot.entity,
                        instance: shot.instance,
                        graph: shot.graph,
                        node: Some(node.pos),
                    };
                    let spawn = ProjectileImpactSpawn::from_authored(
                        node.field("m_49CBA3BC").unwrap_or(&Json::Null),
                        site,
                        &mut evaluate,
                    )
                    .inspect_err(|error| {
                        log_assumption(
                            shot.graph,
                            Some(node.pos),
                            &error.to_string(),
                            "unsupported impact spawn; projectile not launched",
                        );
                    })
                    .ok()?
                    .map(Arc::new);
                    // A networked volley the client doesn't shoot itself:
                    // the server flies its authored projectile count and
                    // shows the complete list to every client. Its Volley
                    // waits for the server's shot record
                    // (`projectiles::ServerCopies`; beyond Python), whether
                    // it deals damage where it hits, its entity does
                    // something on its own graphs (the healing Biotic Orb
                    // `10E4` rid18, `crate::spawned`), or it leaves an
                    // entity where it lands (Orisa's barrier `0BD7` pos1,
                    // the Steel Trap `09BA` pos7, the lamp `1761` pos21).
                    let server_shown = !leased
                        && node.is_networked()
                        && !local_prediction(node)
                        && ballistics.definition.is_some();
                    if !leased && !server_shown && !ballistics.damaging() {
                        return None;
                    }
                    let field = leased
                        && spawn.as_ref().is_some_and(|spawn| {
                            spawn.definition == crate::projectiles::FIELD_ENTITY
                        });
                    let volleys = self
                        .component
                        .snapshot()
                        .and_then(|snapshot| snapshot.instances.get(&shot.instance))
                        .and_then(|instance| instance.states.get(&shot.raw_state))
                        .map_or(0, |state| match state.kind {
                            StateKind::WeaponVolley { volleys, .. } => volleys,
                            _ => 0,
                        });
                    // A leased or server-shown volley leaves along the aim,
                    // as the clients see it; another along the spread.
                    let direction = if leased || server_shown {
                        aim
                    } else {
                        log_spread();
                        spread
                    };
                    // Rings (Doomfist's Hand Cannon, Roadhog's Scrap Gun,
                    // Torbjörn's secondary, Echo's Tri-Shot) or a fan
                    // (Genji's Fan of Blades), never of one projectile:
                    // each of the shot's projectiles flies for its damage,
                    // along the client's layout around the direction (any
                    // sync).
                    let pellets = if let Some(layout) =
                        launch_layout(&shot, node, direction, projectiles, &mut evaluate).ok()?
                    {
                        layout
                    } else {
                        // Keep the existing single-projectile launch direction,
                        // and reuse the already-authored cone for every index.
                        if projectiles == 1 {
                            spreads[0] = direction;
                        }
                        spreads
                    };
                    return Some(vec![PosedShot::Projectile(Box::new(PosedProjectile {
                        shot,
                        ballistics,
                        origin,
                        direction,
                        leased,
                        server_shown,
                        spawn,
                        field,
                        feet: [x, y, z],
                        volleys,
                        projectiles,
                        pellets,
                        lift,
                        expiry_volley,
                    }))]);
                }
                let hit = HitDefinition::from_authored(node.field("m_6396149F")?, &mut evaluate)
                    .ok()??;
                if hit.amount <= 0.0 && hit.aura.is_none() {
                    return None;
                }
                let actor_radii =
                    ActorRadii::from_authored(node.field("m_6396149F")?, &mut evaluate).ok()?;
                let map_radius =
                    contact_map_radius(node.field("m_6396149F")?, &mut evaluate).ok()?;
                let reach = node.field("m_FEC435C6").unwrap_or(&Json::Null);
                let reach = if reach.is_null() {
                    0.0
                } else {
                    to_float(&evaluate(reach).ok()?)
                };
                log_spread();
                let ray_profile = ray_profile(node, &mut evaluate);
                // A hitscan shotgun (D.Va's Fusion Cannons `050A` n6,
                // Reaper's Hellfire Shotguns `0019` n10) fires a ray per
                // pellet of its rings, each hit its own 25001 (upstream kjs
                // `1e2e10c3`, seen there: a Training Bot at 6 m dies about
                // 1.3 s into D.Va's held fire). A volley without rings fires
                // a ray per pellet of its count in its cone (upstream
                // `b26caa8b`; the client's launches number them, see
                // `weapon_spread::shot_directions`): Tracer's Pulse Pistols
                // (`0016` rid12) fire 2 a shot, one per pistol.
                let directions = launch_layout(&shot, node, spread, pellets, &mut evaluate)
                    .ok()?
                    .unwrap_or(spreads);
                let direct_volley = hit
                    .knockback
                    .as_ref()
                    .map(|_| crate::combat::DirectHitVolley::new(shot));
                Some(
                    directions
                        .into_iter()
                        .map(|direction| {
                            PosedShot::Hitscan(PosedHitscan {
                                shot: Some(shot),
                                source: shot.entity,
                                origin,
                                command,
                                direction: lifted(direction, lift),
                                shot_frame: shot.frame,
                                reach,
                                hit: hit.clone(),
                                actor_radii,
                                map_radius,
                                ray_profile,
                                direct_volley: direct_volley.clone(),
                            })
                        })
                        .collect(),
                )
            })
            .flatten()
            .collect();
        posed.extend(health);
        posed
    }
}

fn unsupported(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, error.to_string())
}

#[cfg(any(test, feature = "fixtures"))]
pub fn fixture_body_factory() -> (PlayerBodyFactory, OwnerBodySpawn) {
    use serde_json::json;

    let body = 0x0400_0000_0000_0001;
    let hero = Hero {
        guid: SOLDIER,
        name: "Fixture".into(),
        role: "Damage".into(),
        body,
    };
    let graph = json!({
        "index":42,"items":0,"nodes":[],"states":[],"entries":[],"remote":[],
        "sync_vars":[],"containers":{},"unknown_nodes":[],"fields":{},
        "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
            "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}
    });
    let bundle = json!({"version":1,"missing":[],"graphs":[graph],"bodies":{
        format!("0x{body:016X}"): {"hero": format!("0x{SOLDIER:016X}"), "name":"Fixture",
            "graphs":[{"graph":42,"m_75408640":0}],"manager":42,"weapons":[null,42]}
    }});
    let graphs = Arc::new(GraphStore::from_json(&serde_json::to_vec(&bundle).unwrap()).unwrap());
    let codecs = Arc::new(CodecTable::from_json(r#"{"classes":{}}"#).unwrap());
    let spawn = OwnerBodySpawn {
        controller: 0xa000_0100,
        entity: 0xa000_0101,
        body_filter: crate::scene::team_bit(0).unwrap(),
        slot: 0,
        frame: 100,
        pose: Movement {
            position: [1.0, 2.0, 3.0],
            ..Movement::default()
        },
        quanta: RETAIL_QUANTA,
        mode_random: 0.5,
        ai: None,
        respawn_held: false,
    };
    let factory = PlayerBodyFactory::prepare(
        graphs,
        codecs,
        PRACTICE_RANGE_MODE,
        lucy_content::maps::PRACTICE_RANGE_RULESET,
        &hero,
        None,
        false,
        BodyCombat {
            // combat.py `EYE`, `EYE_CROUCHED`: Soldier: 76's.
            eyes: lucy_content::heroes::Eyes {
                standing: 1.55,
                crouched: 1.085,
            },
            pose: None,
        },
        Unknowns::for_build(),
        None,
        ModeBody::default(),
        spawn,
    )
    .unwrap();
    (factory, spawn)
}

#[cfg(any(test, feature = "fixtures"))]
pub fn fixture_hitscan_factory(damage: f64) -> PlayerBodyFactory {
    use serde_json::json;

    fixture_volley_factory(
        20,
        false,
        json!({
            "m_A17BE89B":2,"m_numShotsPerSecond":9,"m_FEC435C6":180,
            "m_6396149F":{"m_modifyHealth":{"m_amount":damage},"m_A872C70E":2}
        }),
    )
}

#[cfg(any(test, feature = "fixtures"))]
pub const FIXTURE_PROJECTILE_DEFINITION: u64 = 0x0400_0000_0000_072c;

#[cfg(any(test, feature = "fixtures"))]
pub fn fixture_projectile_factory(damage: f64) -> PlayerBodyFactory {
    fixture_volley_factory(29, true, fixture_projectile_fields(damage))
}

#[cfg(any(test, feature = "fixtures"))]
fn fixture_projectile_fields(damage: f64) -> Json {
    serde_json::json!({
        "m_A17BE89B":1,"m_numShotsPerSecond":1,"m_FEC435C6":100,
        "m_45271E8C":true,"m_numProjectilesPerShot":1,
        "m_projectileSpeed":50,"m_projectileLifetime":2,
        "m_projectileEntity":{"$":"STUStatescriptWeaponProjectileEntity","m_A9A62FD0":1,
            "m_entityDef":{"$":"STU_8556841E","m_EE729DCB":0,"m_resourceKey":null,
                "m_entityDef":format!("0x{FIXTURE_PROJECTILE_DEFINITION:016X}")}},
        "m_6396149F":{"m_modifyHealth":{"m_amount":damage}},
        "m_D2D11CE9":{"m_modifyHealth":{"m_amount":80.0},"m_0D30E40C":[
            {"m_radius":1,"m_B399CACB":1},
            {"m_radius":3,"m_B399CACB":0.5}]}
    })
}

#[cfg(any(test, feature = "fixtures"))]
fn fixture_volley_factory(button: u8, networked: bool, mut volley: Json) -> PlayerBodyFactory {
    use serde_json::json;

    volley["m_2BBEEAB8"] = json!(true);
    let remote = if networked { json!([2]) } else { json!([]) };
    let graph = json!({
        "index":42,"items":3,"states":[1,2],"entries":[0],"remote":remote,
        "sync_vars":[],"containers":{},"unknown_nodes":[],"fields":{"m_680A2CB2":[0]},
        "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
            "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4},
        "nodes":[
            {"pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
                "state":null,"client_only":false,"server_only":false,"fields":{
                "m_outPlug":{"$":"Plug","links":[[1,"m_beginPlug"]],"m_FF3DAF1E":[]}}},
            {"pos":1,"class":"STUStatescriptStateLogicalButton","uid":1,"rid":1,"remote":-1,
                "state":0,"client_only":false,"server_only":true,"fields":{
                "m_2BBEEAB8":true,"m_logicalButton":button,
                "m_onGoingDownPlug":{"$":"Plug","links":[[2,"m_beginPlug"]],"m_FF3DAF1E":[]}}},
            {"pos":2,"class":"STUStatescriptStateWeaponVolley","uid":2,"rid":2,
                "remote":if networked { 0 } else { -1 },
                "state":1,"client_only":false,"server_only":!networked,"fields":volley}
        ]
    });
    let bundle = json!({"version":1,"missing":[],"graphs":[graph],"bodies":{}});
    let mut factory = fixture_body_factory().0;
    factory.graphs =
        Arc::new(GraphStore::from_json(&serde_json::to_vec(&bundle).unwrap()).unwrap());
    if networked {
        factory.codecs = Arc::new(
            CodecTable::from_json(include_str!("../fixtures/statescript_codecs.json")).unwrap(),
        );
    }
    factory.roots = vec![Root::new(1, 42)];
    factory
}

/// A fixture body that runs one graph (instance 1) with these entity
/// variables besides the body's own.
#[cfg(any(test, feature = "fixtures"))]
pub fn fixture_graph_factory(graph: Json, variables: Variables) -> PlayerBodyFactory {
    use serde_json::json;

    let index = graph["index"]
        .as_u64()
        .and_then(|index| u32::try_from(index).ok())
        .expect("the graph's index");
    let bundle = json!({"version":1,"missing":[],"graphs":[graph],"bodies":{}});
    let mut factory = fixture_body_factory().0;
    factory.graphs =
        Arc::new(GraphStore::from_json(&serde_json::to_vec(&bundle).unwrap()).unwrap());
    factory.roots = vec![Root::new(1, index)];
    factory.variables.extend(variables);
    factory
}

mod recall;

#[cfg(test)]
mod fault_tests;
#[cfg(test)]
mod tests;
