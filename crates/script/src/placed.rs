//! The server-owned map placeables' statescript: one component per placed
//! entity, as the client starts a placed script (leafall903/ORPHEUS
//! `docs/PLACED_SCRIPT_INITIALIZATION.txt`, BE8E10): the definition's
//! initial graphs in order, then the instance data's overrides written into
//! the first of those graphs with the same index (an override without one
//! is skipped), then the instance data's extra graphs.
//!
//! The placeables' target searches find the players. A component that
//! meets content the VM doesn't implement (refused in debug builds) or
//! answers by assumption is not complete: the server doesn't send its
//! frames (see [`PlacedEntity::complete`]); one that hasn't faulted is
//! running, and the server routes its messages ([`PlacedEntity::running`]).
//!
//! The same world runs the entities the game spawns during the match
//! ([`MapEntityWorld::spawn`]: Soldier: 76's Biotic Field `03DC`, whose
//! `0258` searches for allies, puts its aura `025F` on them and destroys
//! itself. A spawned entity has an owner (its hero's controller), puts
//! auras on the bodies ([`MapEntityWorld::take_auras`]) and removes itself
//! (`STU_523EE38D`), which ends its graphs, so its ApplyAura takes its
//! auras off ([`MapEntityWorld::take_destroyed`]). A map placeable removes
//! itself the same way (a health pack whose ruleset turns packs off), and
//! puts auras on bodies the same way (a capture point's `0E8E` puts its
//! area aura `02A2` on every body).
//!
//! A script can make and remove dummy bots (`STU_FC3921B1`,
//! `STU_C1561031`: the Practice Range's Training Partner console `265F`):
//! the match gives the player and body the next one gets
//! ([`MapEntityWorld::set_next_dummy`]), the graph reads the body at once,
//! and the match makes the bot ([`MapEntityWorld::take_dummy_changes`]).
//!
//! A health pack (`0046`, `vm/pickups.rs`) makes its visual while it is up
//! (StateCreateEntity st15: [`MapEntityWorld::made`], whose graph `0EB9` it
//! plays there), holds a pickup the hurt bodies' searches find
//! ([`MapEntityWorld::pickups`]) and heals the body that asks
//! ([`MapEntityWorld::take_health_changes`]).

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value as Json;

use crate::{
    expr::EntityRelation,
    graph::{GraphBinding, GraphStore},
    map_tags::{MapTags, TaggedEntity},
    target_tags::TargetTags,
    track::{Track, Tracks},
    vm::{
        AuraChange, Component, DummyBot, EntityCreation, GameMessage, HealthChange, InitFault,
        MAX_INIT_WORK, MapRays, MessageEnd, ParentWrite, Pickup, PlayRequest, Root, ScopeChange,
        ScopeSource, SeenBodies, Site, Snapshot, TargetCandidate, TargetTagEffect, TrackedStat,
        Unknowns, VoiceRequest, World, bind_values, listed_relation,
    },
    voice_lines::VoiceState,
    wire::{Value, Variables},
};
use lucy_wire::entity::GAME_MODE_ENTITY;

/// The ids of the entities the map placeables' graphs make
/// ([`MapEntityWorld::make_entities`]): `MADE_FIRST + n % MADE_SPAN`, past
/// the mode entity's made entities ([`crate::mode::CREATED_FIRST`]).
/// Retail's ids are the server's own choice.
pub const MADE_FIRST: u32 = 0xa014_0000;
pub const MADE_SPAN: u32 = 0x0004_0000;

/// An entity a placed entity's graph made (StateCreateEntity: a health
/// pack's visual), as the clients get it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MadeEntity {
    pub entity: u32,
    /// Its entity definition (`003`).
    pub definition: u64,
    /// Where the graph put it; with no position, where its maker stands
    /// (as [`crate::mode::ModeWorld`]'s made entities).
    pub position: [f64; 3],
    /// The placed entity whose graph made it.
    pub maker: u32,
}

/// The scene's map entity IDs by authored placeable UUID. Includes the
/// loading list as well as the server-owned placeables, in this mode.
pub type EntityReferences = BTreeMap<[u8; 16], u32>;

struct BindingContext<'a>(&'a EntityReferences);

impl crate::expr::Context for BindingContext<'_> {
    fn referenced_entity(&mut self, uuid: [u8; 16]) -> Option<Option<u32>> {
        Some(self.0.get(&uuid).copied())
    }
}

/// One placed entity as the map places it.
pub struct Placement<'a> {
    /// `0x80000000 | flat index`.
    pub entity: u32,
    /// The entity definition (`003`).
    pub definition: u64,
    pub position: [f64; 3],
    /// `STUStatescriptComponentInstanceData.m_6D10093E`.
    pub overrides: &'a [GraphBinding],
    /// `STUStatescriptComponentInstanceData.m_84D0983B`.
    pub extra: &'a [GraphBinding],
    /// The scene's authored entities for instance config references.
    pub references: &'a EntityReferences,
}

/// An entity the game spawns during the match ([`MapEntityWorld::spawn`]).
pub struct Spawn<'a> {
    pub entity: u32,
    /// Its definition's initial graphs, in order (instance ids from 1, as
    /// [`crate::vm::body_roots`] numbers them).
    pub graphs: &'a [u32],
    pub position: [f64; 3],
    /// Its owner (component 72): the hero's controller.
    pub owner: u32,
    /// The body that shot it, when it is a projectile (component 50
    /// `+0x18`, [`EntityRelation::Shooter`]); none for an entity a
    /// projectile left (the Biotic Field).
    pub shooter: Option<ProjectileShooter>,
}

/// The body that shot a spawned projectile, and its hero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectileShooter {
    pub body: u32,
    /// The hero (`075`) whose ruleset defaults the projectile's graphs
    /// read besides the mode's: a GetGameRulesetValue of its shooter's
    /// member (the Biotic Orbs' `STU_2B2E2F6D(self).#12618`/`#12619`, 1.0
    /// in Moira's schema `0A3…003B`) falls back to the key's default, as
    /// the shooter's body's own graphs read it (assumption: the client's
    /// default for an entity's member is that entity's hero's).
    pub hero: u64,
}

/// The player and first body the next dummy bot gets
/// ([`MapEntityWorld::set_next_dummy`]): the match picks them, the graph
/// that makes the bot reads the body at once (`STU_FC3921B1`'s output).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NextDummy {
    pub player: u32,
    pub body: u32,
}

impl NextDummy {
    /// The next slot's after this one, for a second bot in the same step:
    /// the match numbers its players' entities `0xA000_0000 | (slot + 1)
    /// << 8` (`game_service::player_entity`), each one's first body its
    /// entity | 1.
    pub fn following(self) -> Self {
        let player = self.player + 0x100;
        Self {
            player,
            body: player | 1,
        }
    }
}

/// A dummy bot change the scripts asked for, for the match to carry out
/// ([`MapEntityWorld::take_dummy_changes`]).
#[derive(Clone, Debug, PartialEq)]
pub enum DummyChange {
    /// Make `dummy` the player `next.player`, whose first body is
    /// `next.body`.
    Create { dummy: DummyBot, next: NextDummy },
    /// Remove the dummy bot in a team's slot, if any.
    Remove { team: i64, slot: i64 },
}

/// The roots a placement starts with, in the client's order (see the
/// module notes). The definition's graphs keep their list position as
/// instance id, as a body's do; the extra graphs follow. Each starts with
/// its bindings over its graph's public schema defaults
/// ([`crate::vm::bind_defaults`]).
pub fn placed_roots(
    graphs: &GraphStore,
    placement: &Placement<'_>,
) -> Result<Vec<Root>, InitFault> {
    let mut context = BindingContext(placement.references);
    let mut roots = match graphs.entity_body(placement.definition) {
        Some(body) => crate::vm::body_roots(body)?,
        None => Vec::new(),
    };
    for binding in placement.overrides {
        let Some(graph) = binding.graph else {
            continue;
        };
        if let Some(root) = roots.iter_mut().find(|root| root.graph == graph) {
            bind_values(root, binding.sync.iter().flatten(), &mut context)?;
        }
    }
    let mut id = roots.last().map_or(0, |root| root.id);
    for binding in placement.extra {
        let Some(graph) = binding.graph else {
            continue;
        };
        id = id.checked_add(1).ok_or(InitFault::InstanceIdExhausted)?;
        let mut root = Root::new(id, graph);
        bind_values(&mut root, binding.sync.iter().flatten(), &mut context)?;
        roots.push(root);
    }
    for root in &mut roots {
        if let Some(graph) = graphs.graph(root.graph) {
            crate::vm::bind_defaults(root, graph)?;
        }
    }
    Ok(roots)
}

/// Classes or faults by graph, with how often they were met.
pub type Gaps = BTreeMap<(u32, String), usize>;

/// A placed entity's script.
pub struct PlacedEntity {
    pub entity: u32,
    /// Its entity definition (`003`); none for a spawned one.
    definition: Option<u64>,
    /// Where it stands: where the map or its maker put it, or where its
    /// track puts it ([`MapEntityWorld::set_tracks`]).
    pub position: [f64; 3],
    /// Native distance along its parametric track once placed on it.
    track_distance: Option<f64>,
    /// The way it faces once a track it faces along placed it (a payload's,
    /// [`Track::facing`]; a unit vector); none: its placement's.
    facing: Option<[f64; 3]>,
    component: Option<Component>,
    /// Why the component stopped or never started.
    fault: Option<String>,
    /// The team index its script gave it (`STU_0F647E55`), if any.
    team: Option<i64>,
    /// The tags its own states add and suppress (`STU_E56BA8D8`).
    target_tags: TargetTags,
    /// A spawned entity's owner ([`Spawn::owner`]).
    owner: Option<u32>,
    /// A spawned projectile's shooter ([`Spawn::shooter`]).
    shooter: Option<ProjectileShooter>,
    /// A spawned projectile's speed scale (`STU_D3F71FCF`); 1 otherwise.
    speed_scale: f64,
}

impl PlacedEntity {
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.component.as_ref()?.snapshot()
    }

    /// Whether its graphs hold the message `end` names to its target now
    /// ([`Component::held_sends`]).
    pub fn holds_send(&self, end: &MessageEnd) -> bool {
        self.component
            .as_ref()
            .is_some_and(|component| component.held_sends().contains(end))
    }

    /// Its entity variables as other entities read them (`#E.id(N)`): the
    /// stored ones with the stacked ones over them.
    pub fn entity_variables(&self) -> Variables {
        self.snapshot()
            .map(Snapshot::entity_variables)
            .unwrap_or_default()
    }

    /// Whether its graphs ran only on what the VM implements: no gap was
    /// refused and no answer was an assumption.
    pub fn complete(&self) -> bool {
        self.fault.is_none()
            && self.snapshot().is_some_and(|snapshot| {
                snapshot.initialization_complete() && snapshot.assumptions.is_empty()
            })
    }

    /// Whether its graphs are running: initialized and not faulted, though
    /// perhaps with assumptions (the server forwards such a script's
    /// messages, not its frames).
    pub fn running(&self) -> bool {
        self.fault.is_none()
            && self
                .snapshot()
                .is_some_and(|snapshot| snapshot.initialization_complete())
    }

    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    /// The team index its script gave it (`STU_0F647E55`; -1 none, 0 to
    /// 4); None: its script gave none.
    pub fn team(&self) -> Option<i64> {
        self.team
    }

    /// A spawned projectile's speed scale: what a speed scale state of its
    /// graphs holds (`STU_D3F71FCF`, the Biotic Orbs' 0.275 while they have
    /// targets), else 1.
    pub fn speed_scale(&self) -> f64 {
        self.speed_scale
    }

    pub fn track_distance(&self) -> Option<f64> {
        self.track_distance
    }

    /// The way it faces once its track placed it (the payload along its
    /// track, a unit vector); none: as the map placed it.
    pub fn facing(&self) -> Option<[f64; 3]> {
        self.facing
    }
}

/// The volumes of the placed entities that have one: a spawn room's area
/// (`STU_73E1C5F0`), from the map data the match holds.
pub trait EntityVolumes: Send + Sync {
    /// Whether `point` is inside `entity`'s volume; None: the entity has
    /// none known.
    fn contains(&self, entity: u32, point: [f64; 3]) -> Option<bool>;
}

/// What the scripts hand the match, until it takes them.
#[derive(Default)]
struct Outputs {
    outbox: Vec<GameMessage>,
    /// The auras the spawned entities put on bodies or took off.
    auras: Vec<AuraChange>,
    /// The entities that removed themselves (or were removed by their
    /// maker) since the match last looked.
    destroyed: Vec<u32>,
    ends: Vec<MessageEnd>,
    /// The new parameters of the scripts' held sends
    /// ([`World::update_message`]).
    updates: Vec<GameMessage>,
    /// The stats the spawned entities counted ([`World::track_stat`]).
    tracked_stats: Vec<TrackedStat>,
    /// The scope instances the scope states opened or closed on their
    /// targets ([`World::change_scope`]).
    scopes: Vec<ScopeChange>,
    /// The player and body the next dummy bot gets, if the match gave one.
    next_dummy: Option<NextDummy>,
    /// The dummy bots made or removed since the match last looked.
    dummies: Vec<DummyChange>,
    /// The entities the graphs made that haven't started yet, and those
    /// that run ([`MapEntityWorld::made`]).
    unstarted: Vec<MadeEntity>,
    made: Vec<MadeEntity>,
    /// The next id of [`MADE_FIRST`]'s span to try.
    next_made: u32,
    /// The pickups the pickup states hold ([`World::set_pickup`]).
    pickups: Vec<(Site, Pickup)>,
    /// The health changes the map placeables made since the match last
    /// looked.
    health_changes: Vec<HealthChange>,
    /// The graphs played on the entities the graphs made, until they play.
    plays: Vec<PlayRequest>,
}

impl Outputs {
    /// An entity the graphs made, started or not.
    fn made_entity(&self, entity: u32) -> Option<&MadeEntity> {
        self.made
            .iter()
            .chain(&self.unstarted)
            .find(|made| made.entity == entity)
    }
}

/// What the match lends the placed scripts each frame.
struct Shared<'a> {
    graphs: &'a GraphStore,
    mode: u64,
    ruleset: u64,
    /// The mode entity's variables as its graph keeps them, over the
    /// mode's ([`MapEntityWorld::set_mode_variables`]).
    mode_variables: &'a Variables,
    foreign_variables: &'a [(u32, Variables)],
    mode_random: f32,
    unknowns: Unknowns,
    players: &'a [TargetCandidate],
    map_tags: Option<&'a MapTags>,
    map_rays: Option<&'a dyn MapRays>,
    volumes: Option<&'a dyn EntityVolumes>,
    /// The map's GUID ([`MapEntityWorld::set_map`]).
    map: u64,
    tracks: &'a Tracks,
    /// Whether the graphs may make entities ([`MapEntityWorld::make_entities`]).
    makes: bool,
    out: &'a mut Outputs,
}

impl Shared<'_> {
    /// A tagged placeable of the map.
    fn tagged(&self, entity: u32) -> Option<&TaggedEntity> {
        self.map_tags?.get(entity)
    }
}

/// The world one placed entity's script sees: itself where the map put it,
/// and the players.
struct EntityWorld<'a, 'b> {
    shared: &'b mut Shared<'a>,
    entity: u32,
    definition: Option<u64>,
    position: &'b mut [f64; 3],
    track_distance: &'b mut Option<f64>,
    facing: &'b mut Option<[f64; 3]>,
    team: &'b mut Option<i64>,
    target_tags: &'b mut TargetTags,
    owner: Option<u32>,
    shooter: Option<ProjectileShooter>,
    speed_scale: &'b mut f64,
}

impl World for EntityWorld<'_, '_> {
    fn unknowns(&self) -> Unknowns {
        self.shared.unknowns
    }

    fn map_rays(&self) -> Option<&dyn MapRays> {
        self.shared.map_rays
    }

    /// How long the entity's own line is ([`crate::voice_lines`]; the
    /// talking objects of the maps, `0C20`, `1990`): nobody says it yet.
    fn voice_stimulus(&mut self, _site: Site, request: VoiceRequest) -> Option<f64> {
        if !request.targets.contains(&self.entity) {
            return None;
        }
        let set = self.shared.graphs.voice_sets().for_body(self.definition?);
        VoiceState::default().length(set, &request)
    }

    /// The mode's ruleset defaults; a spawned projectile's also its
    /// shooter's hero's ([`ProjectileShooter::hero`]).
    fn ruleset(&mut self, id: u32) -> Option<Value> {
        let hero = self.shooter.map_or(0, |shooter| shooter.hero);
        self.shared
            .graphs
            .ruleset_value(id, hero, self.shared.mode, self.shared.ruleset)
    }

    fn mode_random(&self) -> Option<f64> {
        Some(f64::from(self.shared.mode_random))
    }

    fn position(&mut self, entity: u32) -> [f64; 3] {
        let site = Site {
            entity: self.entity,
            instance: 0,
            graph: 0,
            node: None,
        };
        self.entity_position(site, entity).unwrap_or_default()
    }

    /// The mode entity's variables are the game's (as [`crate::mode`]); a
    /// listed body's dead flag (#478, [`crate::bot::DEAD_FLAG`]) is the
    /// match's word (the health pack `0046` rid1 heals no dead body).
    fn entity_variable(&mut self, entity: u32, id: u32) -> Value {
        if id == crate::bot::DEAD_FLAG
            && let Some(body) = self
                .shared
                .players
                .iter()
                .find(|body| body.entity == entity)
        {
            return Value::Bool(body.dead);
        }
        if let Some(value) = self
            .shared
            .foreign_variables
            .iter()
            .find(|(other, _)| *other == entity)
            .and_then(|(_, variables)| variables.get(&id))
        {
            return value.clone();
        }
        if entity != GAME_MODE_ENTITY {
            return Value::Null;
        }
        if let Some(value) = self.shared.mode_variables.get(&id) {
            return value.clone();
        }
        self.shared
            .graphs
            .mode_variables(self.shared.mode, self.shared.ruleset)
            .and_then(|variables| variables.get(&id).copied())
            .map_or(Value::Null, Value::from)
    }

    /// `STU_A3DEF368` is the mode entity (the first entity with component
    /// 114, as [`crate::mode`] answers it): the Practice Range pad `26F8`
    /// and console `265F` read ruleset 29450 through it. `STU_6EA8533F`
    /// is every player (the console's scope 126): the client
    /// (0x7FF789BEC4C0, its list from `0x7FF7895BC390`) walks the pool of
    /// component 74, the player component of the players' controllers,
    /// AI players' too: the controllers of the listed bodies, in their
    /// order (the room's slots; the pool's order is its entities' creation
    /// order [inference], and orders only the scope state's frame record).
    /// The game mode `STU_37F20D24` is the match's (`0BF9` rid11).
    fn native(&mut self, _site: Site, config: &Json) -> Option<Value> {
        match config.get("$")?.as_str()? {
            "STU_082FA44E" => self
                .shared
                .graphs
                .tunables()
                .value(config)
                .map(Value::Float),
            "STU_A3DEF368" => Some(Value::Entity(GAME_MODE_ENTITY)),
            "STU_6EA8533F" => {
                let mut players = Vec::new();
                for controller in self
                    .shared
                    .players
                    .iter()
                    .filter_map(|player| player.controller)
                {
                    if !players.contains(&Value::Entity(controller)) {
                        players.push(Value::Entity(controller));
                    }
                }
                Some(Value::Array(players))
            }
            "STU_37F20D24" => Some(Value::Asset(self.shared.mode)),
            // The map the match is on: `Eval_STU_90CFE6AF` 0x7FF789C05C60
            // reads the entity's game's map (`sub_7FF78AA63D00`, the map
            // asset's GUID at +0x190) as an asset value (kind 4), which
            // Hollywood's payload `096C` rid63 compares with
            // `STUConfigVarMap` 06AB.002 [inference: +0x190 the GUID].
            "STU_90CFE6AF" => Some(Value::Asset(self.shared.map)),
            _ => None,
        }
    }

    fn assumption(&self, class: &str) -> Option<&'static str> {
        match class {
            // As `PlayerWorld`: the tunable's authored value, not scaled
            // for the entity.
            "STU_082FA44E" => Some("the tunable's authored value"),
            _ => None,
        }
    }

    /// Its own team is the one its script gave it, else a spawned
    /// entity's owner's; a player's (or his controller's), the match's.
    fn entity_team(&self, _site: Site, entity: u32) -> Option<i64> {
        let entity = if entity == self.entity {
            if self.team.is_some() {
                return *self.team;
            }
            self.owner?
        } else {
            entity
        };
        self.shared
            .players
            .iter()
            .find(|player| player.entity == entity || player.controller == Some(entity))?
            .team
            .map(i64::from)
    }

    /// A placed entity keeps the team its script gives itself (the
    /// Practice Range's spawn markers `01CE`); it can't give one to
    /// another entity.
    fn set_entity_team(&mut self, _site: Site, entity: u32, team: i64) -> bool {
        if entity != self.entity {
            return false;
        }
        *self.team = Some(team);
        true
    }

    fn target_candidates(&self, _site: Site) -> Option<&[TargetCandidate]> {
        Some(self.shared.players)
    }

    /// A map placeable has no player: it sees the bodies where they are. A
    /// spawned entity's owner's player saw them earlier, at a view the
    /// match doesn't give its world: unknown.
    fn seen_bodies(&self, _site: Site) -> Option<SeenBodies<'_>> {
        self.owner.is_none().then_some(SeenBodies::Listed)
    }

    /// The map's placeables that carry the tag ([`MapTags::with_tag`]).
    fn entities_with_tag(&self, _site: Site, tag: u64) -> Option<Vec<u32>> {
        self.shared.map_tags?.with_tag(tag)
    }

    /// Its own tags as its states hold them, else the map's authored ones;
    /// a listed body's, as the match lists them
    /// ([`TargetCandidate::tags`]: the health pack `0046` rid1 heals no
    /// body under anti-heal, tag `02FB`).
    fn has_target_tag(&self, _site: Site, entity: u32, tag: u64) -> Option<bool> {
        if entity == self.entity {
            if let Some(held) = self.target_tags.has(tag) {
                return Some(held);
            }
        }
        if let Some(body) = self
            .shared
            .players
            .iter()
            .find(|body| body.entity == entity)
        {
            return Some(body.tags.as_ref()?.contains(&tag));
        }
        Some(self.shared.tagged(entity)?.tags.contains(&tag))
    }

    /// A target tag state on itself (the Practice Range's spawn markers'
    /// `01CE` st1 gives each `0035` while it holds the mode's `0724`); it
    /// can't tag another entity. Only its own script sees the change: the
    /// placeables' component 76 isn't sent, and other entities' tag
    /// searches find the authored tags ([`MapTags`]).
    fn set_target_tag_effect(
        &mut self,
        _site: Site,
        effect: TargetTagEffect,
        active: bool,
    ) -> bool {
        effect.entity == self.entity && self.target_tags.set(effect, active)
    }

    /// Itself, the mode entity, the players, the map's tagged placeables
    /// and the entities the graphs made. A Workshop effect's scope on its
    /// entity (Create Effect `1CE8` rid46) removes the effect when the
    /// entity that made it, the mode entity, is gone
    /// (`STU_E72F6348(parentEntity1)`).
    fn entity_exists(&self, _site: Site, entity: u32) -> Option<bool> {
        Some(
            entity == self.entity
                || entity == GAME_MODE_ENTITY
                || self
                    .shared
                    .players
                    .iter()
                    .any(|player| player.entity == entity)
                || self.shared.tagged(entity).is_some()
                || self.shared.out.made_entity(entity).is_some()
                || self
                    .shared
                    .foreign_variables
                    .iter()
                    .any(|(current, _)| *current == entity),
        )
    }

    fn entity_position(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some(*self.position);
        }
        crate::vm::listed_position(self.shared.players, entity)
            .or_else(|| self.shared.tagged(entity).map(|placed| placed.position))
            .or_else(|| {
                self.shared
                    .out
                    .made_entity(entity)
                    .map(|made| made.position)
            })
    }

    fn track(&self, _site: Site, entity: u32) -> Option<Arc<Track>> {
        self.shared.tracks.get(&entity).cloned()
    }

    fn track_distance(&self, _site: Site, entity: u32) -> Option<f64> {
        (entity == self.entity)
            .then_some(*self.track_distance)
            .flatten()
    }

    fn place_on_track(&mut self, _site: Site, entity: u32, distance: f64) -> bool {
        let Some(track) = self
            .shared
            .tracks
            .get(&entity)
            .filter(|_| entity == self.entity)
        else {
            return false;
        };
        *self.position = track.position(distance);
        *self.facing = track.facing(distance);
        *self.track_distance = Some(distance);
        true
    }

    /// A tagged placeable faces its placement's forward axis
    /// ([`TaggedEntity::forward`]): the client reads an entity's world
    /// transform for `STU_2200A66D`/`STU_021D01CD` (0x7FF789C28780,
    /// ScriptGap.md), a body's along its aim. The console `265F` gives its
    /// Training Partner the facing of its pad `3992` so (#634). An entity
    /// its track placed faces along it.
    fn entity_facing(&self, _site: Site, entity: u32) -> Option<[i32; 2]> {
        let [x, y, z] = match *self.facing {
            Some(facing) if entity == self.entity => facing,
            _ => self.shared.tagged(entity)?.forward(),
        };
        let units = |angle: f64| (angle * 65_536.0 / std::f64::consts::TAU).round() as i32;
        Some([units(x.atan2(z)), units((-y).clamp(-1.0, 1.0).asin())])
    }

    fn entity_up(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
        Some(self.shared.tagged(entity)?.up())
    }

    fn send_message(
        &mut self,
        _source: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        self.shared.out.outbox.push(GameMessage {
            sender: self.entity,
            target,
            message,
            parameters: parameters.clone(),
        });
        true
    }

    /// A message to every entity (`STU_1D719351`): queued with the target
    /// [`crate::mode::EVERY_ENTITY`], as the mode graph's.
    fn broadcast_message(&mut self, _source: Site, message: u64, parameters: &Variables) -> bool {
        self.shared.out.outbox.push(GameMessage {
            sender: self.entity,
            target: crate::mode::EVERY_ENTITY,
            message,
            parameters: parameters.clone(),
        });
        true
    }

    /// A spawned entity's owner is its hero's controller, a spawned
    /// projectile's shooter the body that shot it (a map placeable, a
    /// spawned field: none); the others, what the listed bodies tell.
    fn related_entity(
        &mut self,
        _site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        match relation {
            EntityRelation::Owner if entity == self.entity => self.owner,
            EntityRelation::Shooter if entity == self.entity => {
                Some(self.shooter.map_or(0, |shooter| shooter.body))
            }
            _ => listed_relation(self.shared.players, relation, entity),
        }
    }

    /// A listed body's word, as the target searches take it
    /// ([`TargetCandidate::filter_word`]); a tagged map placeable's 0: the
    /// server creates its placeables without component 26 but the moving
    /// ones (`lucy_sim::scene::placeable_components`), and the map's own
    /// entities carry none [assumption: no definition of a tagged map entity
    /// gives it one]. `0E8E` st1 asks the tagged entities for kind 1 (the
    /// bodies) so.
    fn entity_filter_flags(&self, _site: Site, entity: u32) -> Option<u64> {
        if let Some(body) = self
            .shared
            .players
            .iter()
            .find(|player| player.entity == entity)
        {
            return Some(body.filter_word());
        }
        self.shared.tagged(entity).map(|_| 0)
    }

    /// The map's tagged placeables, then the listed bodies (every hero
    /// body's definition has a target tag component), as the mode entity's
    /// world lists them (`crate::mode`): a tag query with no tag (`0E8E`
    /// st1, the bodies a capture point puts its area aura on).
    fn tagged_entities(&self, _site: Site) -> Option<Vec<u32>> {
        let mut entities: Vec<u32> = self.shared.map_tags?.entities().collect();
        entities.extend(self.shared.players.iter().map(|player| player.entity));
        Some(entities)
    }

    /// An ApplyAura puts its auras on the bodies through the match: a
    /// spawned entity's (the Biotic Field's `025F`) and a map placeable's
    /// (a capture point's `0E8E` st37/st38: `02A2`, whose `0F00` on each
    /// body reports it in the point's area).
    fn change_aura(&mut self, _site: Site, change: AuraChange) -> bool {
        self.shared.out.auras.push(change);
        true
    }

    /// A spawned projectile's speed scale state: the match flies it at
    /// that scale ([`PlacedEntity::speed_scale`]).
    fn set_projectile_speed(&mut self, site: Site, scale: Option<f64>) -> bool {
        if site.entity != self.entity || self.shooter.is_none() {
            return false;
        }
        *self.speed_scale = scale.filter(|scale| scale.is_finite()).unwrap_or(1.0);
        true
    }

    /// An entity removes itself: a spawned one (the Biotic Field), or a
    /// map placeable (a health pack the ruleset turns off, `0046` rid31);
    /// or its maker removes an entity it made (a health pack's visual as
    /// its StateCreateEntity ends).
    fn destroy_entity(&mut self, _site: Site, entity: u32) -> bool {
        let made = self
            .shared
            .out
            .made_entity(entity)
            .is_some_and(|made| made.maker == self.entity);
        if entity != self.entity && !made {
            return false;
        }
        let out = &mut *self.shared.out;
        if let Some(index) = out.unstarted.iter().position(|made| made.entity == entity) {
            // Not started yet: it never will.
            out.unstarted.remove(index);
        } else if !out.destroyed.contains(&entity) {
            out.destroyed.push(entity);
        }
        true
    }

    /// A dummy bot gets the player and body the match gave
    /// ([`MapEntityWorld::set_next_dummy`]), one a run; the match makes it.
    /// The graph gets his player entity, his controller: the console's
    /// scope 197 (`265F` rid46) runs on `STU_00707E1E(#29454)`, the body
    /// a controller possesses (TrainingPartner.md, "Day (2026-11-19)").
    fn create_dummy_bot(&mut self, _site: Site, dummy: DummyBot) -> Option<u32> {
        let next = self.shared.out.next_dummy.take()?;
        self.shared
            .out
            .dummies
            .push(DummyChange::Create { dummy, next });
        Some(next.player)
    }

    fn remove_dummy_bot(&mut self, _site: Site, team: i64, slot: i64) -> bool {
        self.shared
            .out
            .dummies
            .push(DummyChange::Remove { team, slot });
        true
    }

    /// A spawned entity's stats go to the match, which credits each
    /// target's player (Biotic Field `0258` rid14: "Biotic Fields
    /// Deployed" for `STU_0340A42A(owner())`, its owner's player entity).
    fn track_stat(&mut self, _site: Site, stat: TrackedStat) -> bool {
        if self.owner.is_none() {
            return false;
        }
        self.shared.out.tracked_stats.push(stat);
        true
    }

    fn end_message(&mut self, _source: Site, target: u32, message: u64) -> bool {
        self.shared.out.ends.push(MessageEnd {
            sender: self.entity,
            target,
            message,
        });
        true
    }

    /// The payload holds `097B` with the gates to open and to close to the
    /// mode entity (`1225` st101), and changes both lists at a checkpoint.
    fn update_message(&mut self, _source: Site, target: u32, message: u64, parameters: &Variables) {
        self.shared.out.updates.push(GameMessage {
            sender: self.entity,
            target,
            message,
            parameters: parameters.clone(),
        });
    }

    /// A scope state's instances on its targets go to the match, which
    /// opens them in the targets' components.
    fn change_scope(&mut self, _site: Site, change: ScopeChange) -> bool {
        self.shared.out.scopes.push(change);
        true
    }

    /// A spawn room's own area (the match's map data).
    fn in_entity_volume(&self, _site: Site, entity: u32, point: [f64; 3]) -> Option<bool> {
        self.shared.volumes?.contains(entity, point)
    }

    /// A map placeable's health change (the health pack `0046` st0 heals
    /// the body that asked) goes to the match's health code
    /// ([`MapEntityWorld::take_health_changes`]); a spawned or made
    /// entity's applies none.
    fn modify_health(&mut self, change: HealthChange) -> bool {
        if self.owner.is_some() {
            return false;
        }
        self.shared.out.health_changes.push(change);
        true
    }

    /// The pickup a map placeable holds (`0046` st5), until it ends
    /// ([`MapEntityWorld::pickups`]).
    fn set_pickup(&mut self, site: Site, pickup: Option<Pickup>) -> bool {
        let pickups = &mut self.shared.out.pickups;
        pickups.retain(|(held, _)| *held != site);
        if let Some(pickup) = pickup {
            pickups.push((site, pickup));
        }
        true
    }

    /// An entity of the next free id of [`MADE_FIRST`]'s span, which
    /// starts its definition's graphs after this run
    /// ([`MapEntityWorld::made`]). With no position it stands where its
    /// maker does. None when this world makes none or the span is full.
    fn create_entity(&mut self, _site: Site, creation: EntityCreation) -> Option<u32> {
        if !self.shared.makes {
            return None;
        }
        let out = &mut *self.shared.out;
        let entity = (0..MADE_SPAN)
            .map(|step| MADE_FIRST + out.next_made.wrapping_add(step) % MADE_SPAN)
            .find(|&entity| out.made_entity(entity).is_none())?;
        out.next_made = (entity - MADE_FIRST + 1) % MADE_SPAN;
        out.unstarted.push(MadeEntity {
            entity,
            definition: creation.definition,
            position: creation.position.unwrap_or(*self.position),
            maker: self.entity,
        });
        Some(entity)
    }

    /// A graph played on an entity this entity made (`0046` plays `0EB9`
    /// on its visual): it plays there after this run. False for any other.
    fn play_script(&mut self, _site: Site, request: PlayRequest) -> bool {
        let made = self
            .shared
            .out
            .made_entity(request.target)
            .is_some_and(|made| made.maker == self.entity);
        if made {
            self.shared.out.plays.push(request);
        }
        made
    }
}

/// How many rounds [`MapEntityWorld`] hands things on after a run between
/// its entities and the entities they made, at most: a health pack's
/// visual starts, then takes its graph.
const SETTLE_ROUNDS: usize = 16;

/// Every placed entity's script in one match.
pub struct MapEntityWorld {
    graphs: Arc<GraphStore>,
    mode: u64,
    /// The game's ruleset ([`GraphStore::mode_variables`]); 0: none.
    ruleset: u64,
    /// The mode entity's variables as its graph keeps them
    /// ([`Self::set_mode_variables`]); empty where no graph drives it.
    mode_variables: Variables,
    foreign_variables: Arc<[(u32, Variables)]>,
    /// The match's mode entity value (`World::mode_random`).
    mode_random: f32,
    unknowns: Unknowns,
    players: Vec<TargetCandidate>,
    /// The map's tagged placeables the scene tag queries find.
    map_tags: Option<Arc<MapTags>>,
    /// The map's collision the scripts' ray casts meet.
    map_rays: Option<Arc<dyn MapRays>>,
    volumes: Option<Arc<dyn EntityVolumes>>,
    /// The map's GUID ([`Self::set_map`]).
    map: u64,
    tracks: Tracks,
    /// Whether the graphs may make entities ([`Self::make_entities`]).
    makes: bool,
    out: Outputs,
    entities: Vec<PlacedEntity>,
    frame: u32,
}

impl MapEntityWorld {
    /// Start every placement that has graphs at `frame`, in order. A
    /// placement whose start faults keeps the fault and no component.
    /// `ruleset`: the game's ruleset, which sets the mode entity's
    /// variables with `mode`; `map_tags`: the map's tagged placeables in
    /// this mode, if known;
    /// `map_rays`: the map's collision, if known; `volumes`: the
    /// placeables' volumes, if known.
    #[allow(clippy::too_many_arguments)]
    pub fn start<'p>(
        graphs: Arc<GraphStore>,
        mode: u64,
        ruleset: u64,
        mode_random: f32,
        unknowns: Unknowns,
        placements: impl IntoIterator<Item = Placement<'p>>,
        map_tags: Option<Arc<MapTags>>,
        map_rays: Option<Arc<dyn MapRays>>,
        volumes: Option<Arc<dyn EntityVolumes>>,
        frame: u32,
    ) -> Self {
        let mut world = Self {
            graphs,
            mode,
            ruleset,
            mode_variables: Variables::new(),
            foreign_variables: Arc::from([]),
            mode_random,
            unknowns,
            players: Vec::new(),
            map_tags,
            map_rays,
            volumes,
            map: 0,
            tracks: Tracks::new(),
            makes: false,
            out: Outputs::default(),
            entities: Vec::new(),
            frame,
        };
        world.place(placements);
        world
    }

    /// The mode entity's variables now, as the graph that drives it keeps
    /// them: the scripts read them through `STU_A3DEF368` (`0FA8` st5 the
    /// attacking team #10795e), over the mode's own values. The states
    /// that read one that changed take the change.
    pub fn set_mode_variables(&mut self, variables: &Variables) {
        // Usually the same ids in the same order: entry by entry.
        let changed: Vec<u32> = if variables.keys().eq(self.mode_variables.keys()) {
            variables
                .iter()
                .zip(self.mode_variables.values())
                .filter(|((_, value), was)| value != was)
                .map(|((&id, _), _)| id)
                .collect()
        } else {
            variables
                .iter()
                .filter(|&(id, value)| self.mode_variables.get(id) != Some(value))
                .map(|(&id, _)| id)
                .chain(
                    self.mode_variables
                        .keys()
                        .filter(|&id| !variables.contains_key(id))
                        .copied(),
                )
                .collect()
        };
        if changed.is_empty() {
            return;
        }
        self.mode_variables = variables.clone();
        self.run_scripts(
            |_| true,
            |component, world| {
                for &id in &changed {
                    component.foreign_variable_changed(GAME_MODE_ENTITY, id, world)?;
                }
                Ok(())
            },
        );
    }

    /// Other entities' effective variables, shared by every placed script.
    pub fn set_foreign_variables(&mut self, variables: &Arc<[(u32, Variables)]>) {
        if Arc::ptr_eq(&self.foreign_variables, variables) {
            return;
        }
        let previous = std::mem::replace(&mut self.foreign_variables, Arc::clone(variables));
        self.run_scripts(
            |_| true,
            |component, world| component.foreign_snapshot_changed(&previous, variables, world),
        );
    }

    /// From now on the graphs make the entities they ask for
    /// ([`MadeEntity`], ids from [`MADE_FIRST`]); until then they make
    /// none. The match whose clients get them turns it on.
    pub fn make_entities(&mut self) {
        self.makes = true;
    }

    /// The map the match is on (`STU_90CFE6AF`).
    pub fn set_map(&mut self, map: u64) {
        self.map = map;
    }

    /// The tracks the placeables move on, by entity ([`crate::track`]).
    /// Set before starting placements: their graphs read their tracks at
    /// once.
    pub fn set_tracks(&mut self, tracks: Tracks) {
        self.tracks = tracks;
    }

    /// Start more placements at the world's frame, in order, as
    /// [`Self::start`] does.
    pub fn place<'p>(&mut self, placements: impl IntoIterator<Item = Placement<'p>>) {
        for placement in placements {
            let roots = placed_roots(&self.graphs, &placement);
            if roots.as_ref().is_ok_and(Vec::is_empty) {
                continue;
            }
            self.start_entity(
                placement.entity,
                Some(placement.definition),
                placement.position,
                roots,
                None,
                None,
            );
        }
        self.settle();
    }

    /// An entity a graph made ([`crate::vm::World::create_entity`]), owned
    /// by `owner`, the entity whose graph made it: it starts its
    /// definition's graphs, if any, at once, and hosts the scope instances
    /// other entities open on it (the Workshop's Create Effect `1CE8`
    /// opens its scope 35 on the `304A` it made, whose definition has a
    /// statescript component with no graphs; [`Self::change_scope`]). It
    /// removes itself as a spawned entity does (`STU_523EE38D`).
    pub fn create(&mut self, entity: u32, definition: u64, position: [f64; 3], owner: u32) {
        let roots = self.definition_roots(definition);
        self.start_entity(entity, Some(definition), position, roots, Some(owner), None);
        self.settle();
    }

    fn definition_roots(&self, definition: u64) -> Result<Vec<Root>, InitFault> {
        match self.graphs.entity_body(definition) {
            Some(body) => crate::vm::body_roots(body),
            None => Ok(Vec::new()),
        }
    }

    /// A scope instance another entity's scope state opened or closed on
    /// one of these entities: its script opens or closes it now. The
    /// instance it opened, for the scope state's frame record; none for a
    /// close or an entity not here.
    pub fn change_scope(&mut self, change: &ScopeChange) -> Option<u16> {
        let target = change.target();
        let mut opened = None;
        self.run_scripts(
            |entity| entity == target,
            |component, world| {
                opened = component.change_scope(change, world)?;
                Ok(())
            },
        );
        opened
    }

    /// The rule engine evaluated again the parameters of the Workshop
    /// action `instance` of entity `source` (the mode entity): the scope
    /// instances it opened here copy them again
    /// ([`Component::set_scope_parameters`]).
    pub fn set_scope_parameters(&mut self, source: u32, instance: u16, parameters: &Value) {
        let targets: Vec<u32> = self
            .entities
            .iter()
            .filter(|placed| {
                placed.snapshot().is_some_and(|snapshot| {
                    snapshot.instances.values().any(|item| {
                        item.scope.as_ref().is_some_and(|scope| {
                            scope.source.entity == source && scope.source.instance == instance
                        })
                    })
                })
            })
            .map(|placed| placed.entity)
            .collect();
        if targets.is_empty() {
            return;
        }
        self.run_scripts(
            |entity| targets.contains(&entity),
            |component, world| component.set_scope_parameters(source, instance, parameters, world),
        );
    }

    /// Spawn an entity at the current frame: it starts its initial graphs
    /// and runs them at once. False when it has none or one is missing.
    pub fn spawn(&mut self, spawn: Spawn<'_>) -> bool {
        if spawn.graphs.is_empty()
            || spawn
                .graphs
                .iter()
                .any(|&graph| self.graphs.graph(graph).is_none())
        {
            return false;
        }
        let roots = (1..)
            .zip(spawn.graphs)
            .map(|(id, &graph)| Root::new(id, graph))
            .collect();
        self.start_entity(
            spawn.entity,
            None,
            spawn.position,
            Ok(roots),
            Some(spawn.owner),
            spawn.shooter,
        );
        self.settle();
        true
    }

    /// The world's lent parts and its entities, apart.
    fn split(&mut self) -> (Shared<'_>, &mut Vec<PlacedEntity>) {
        let Self {
            graphs,
            mode,
            ruleset,
            mode_variables,
            foreign_variables,
            mode_random,
            unknowns,
            players,
            map_tags,
            map_rays,
            volumes,
            map,
            tracks,
            makes,
            out,
            entities,
            ..
        } = self;
        let shared = Shared {
            graphs,
            mode: *mode,
            ruleset: *ruleset,
            mode_variables,
            foreign_variables,
            mode_random: *mode_random,
            unknowns: *unknowns,
            players,
            map_tags: map_tags.as_deref(),
            map_rays: map_rays.as_deref(),
            volumes: volumes.as_deref(),
            map: *map,
            tracks,
            makes: *makes,
            out,
        };
        (shared, entities)
    }

    /// Start one entity's roots at the world's frame.
    fn start_entity(
        &mut self,
        entity: u32,
        definition: Option<u64>,
        mut position: [f64; 3],
        roots: Result<Vec<Root>, InitFault>,
        owner: Option<u32>,
        shooter: Option<ProjectileShooter>,
    ) {
        let roots = match roots {
            Ok(roots) => roots,
            Err(error) => {
                self.entities.push(PlacedEntity {
                    entity,
                    definition,
                    position,
                    track_distance: None,
                    facing: None,
                    component: None,
                    fault: Some(error.to_string()),
                    team: None,
                    target_tags: TargetTags::default(),
                    owner,
                    shooter,
                    speed_scale: 1.0,
                });
                return;
            }
        };
        let frame = self.frame;
        let graphs = Arc::clone(&self.graphs);
        let (mut shared, entities) = self.split();
        let mut track_distance = None;
        let mut facing = None;
        let mut team = None;
        let mut target_tags = TargetTags::default();
        let mut speed_scale = 1.0;
        let mut entity_world = EntityWorld {
            shared: &mut shared,
            entity,
            definition,
            position: &mut position,
            track_distance: &mut track_distance,
            facing: &mut facing,
            team: &mut team,
            target_tags: &mut target_tags,
            owner,
            shooter,
            speed_scale: &mut speed_scale,
        };
        let started = Component::start(
            graphs,
            entity,
            Variables::new(),
            roots,
            frame,
            &mut entity_world,
            MAX_INIT_WORK,
        )
        .and_then(|mut component| {
            component.advance_frame(frame, &mut entity_world)?;
            Ok(component)
        });
        let (component, fault) = match started {
            Ok(component) => (Some(component), None),
            Err(error) => (None, Some(error.to_string())),
        };
        entities.push(PlacedEntity {
            entity,
            definition,
            position,
            track_distance,
            facing,
            component,
            fault,
            team,
            target_tags,
            owner,
            shooter,
            speed_scale,
        });
        self.end_destroyed();
    }

    /// After a run, until nothing is left to hand on (at most
    /// [`SETTLE_ROUNDS`] rounds): the entities the graphs made start, and
    /// the graphs played on them play there.
    fn settle(&mut self) {
        for _ in 0..SETTLE_ROUNDS {
            let made = std::mem::take(&mut self.out.unstarted);
            let plays = std::mem::take(&mut self.out.plays);
            if made.is_empty() && plays.is_empty() {
                return;
            }
            for made in made {
                let roots = self.definition_roots(made.definition);
                self.out.made.push(made);
                self.start_entity(
                    made.entity,
                    Some(made.definition),
                    made.position,
                    roots,
                    Some(made.maker),
                    None,
                );
            }
            for request in plays {
                self.run_each(
                    |entity| entity == request.target,
                    |component, world| component.play_script(&request, world),
                );
            }
        }
    }

    /// A spawned entity moves to `position` (a projectile in flight): its
    /// graphs see it there from their next run. False: no such entity.
    pub fn set_position(&mut self, entity: u32, position: [f64; 3]) -> bool {
        let Some(placed) = self
            .entities
            .iter_mut()
            .find(|placed| placed.entity == entity && placed.owner.is_some())
        else {
            return false;
        };
        placed.position = position;
        true
    }

    pub fn unknowns(&self) -> Unknowns {
        self.unknowns
    }

    pub fn entities(&self) -> &[PlacedEntity] {
        &self.entities
    }

    pub fn entity(&self, entity: u32) -> Option<&PlacedEntity> {
        self.entities.iter().find(|placed| placed.entity == entity)
    }

    /// The entities the graphs made that run now ([`Self::make_entities`]),
    /// for the match to create on its clients.
    pub fn made(&self) -> &[MadeEntity] {
        &self.out.made
    }

    /// The pickups the pickup states hold now (`STU_913C09E4`), for the
    /// bodies' searches.
    pub fn pickups(&self) -> impl Iterator<Item = &Pickup> {
        self.out.pickups.iter().map(|(_, pickup)| pickup)
    }

    /// The bodies the placeables' target searches find.
    pub fn set_players(&mut self, players: Vec<TargetCandidate>) {
        self.players = players;
    }

    /// Advance every running script to a later server frame; false for an
    /// old one. A script that faults stops; the others run on.
    pub fn advance(&mut self, frame: u32) -> bool {
        if frame <= self.frame {
            return false;
        }
        self.frame = frame;
        self.run_scripts(
            |_| true,
            |component, world| component.advance_frame(frame, world),
        );
        true
    }

    /// A game message to the placed entity `target` from `sender` (the
    /// mode's `0724` to a spawn room): its entries run now. False when no
    /// running script of that entity took it.
    pub fn receive_message(
        &mut self,
        target: u32,
        sender: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        let mut taken = false;
        self.run_scripts(
            |entity| entity == target,
            |component, world| {
                taken = component.receive_message(sender, message, parameters.clone(), world)? != 0;
                Ok(())
            },
        );
        taken
    }

    /// A game message `sender` sent every entity: the entries of every
    /// running script but the sender's run now (the sender's own took it
    /// when it was sent).
    pub fn receive_everywhere(&mut self, sender: u32, message: u64, parameters: &Variables) {
        self.run_scripts(
            |entity| entity != sender,
            |component, world| {
                component.receive_message(sender, message, parameters.clone(), world)?;
                Ok(())
            },
        );
    }

    /// A persistent sender (`sender`) let its message go for the placed
    /// entity `target` ([`Component::end_message`]).
    pub fn end_message(&mut self, target: u32, sender: u32, message: u64) {
        self.run_scripts(
            |entity| entity == target,
            |component, world| component.end_message(sender, message, world),
        );
    }

    /// A persistent sender (`sender`) that the placed entity `target`
    /// holds changed its parameters ([`Component::update_message`]).
    pub fn update_message(
        &mut self,
        target: u32,
        sender: u32,
        message: u64,
        parameters: &Variables,
    ) {
        self.run_scripts(
            |entity| entity == target,
            |component, world| component.update_message(sender, message, parameters.clone(), world),
        );
    }

    /// Run `run` on the running script of each entity `pick` takes, with
    /// its world (a script that faults stops), then hand on what they
    /// asked for ([`Self::settle`]).
    fn run_scripts(
        &mut self,
        pick: impl FnMut(u32) -> bool,
        run: impl FnMut(&mut Component, &mut EntityWorld<'_, '_>) -> Result<(), InitFault>,
    ) {
        self.run_each(pick, run);
        self.settle();
    }

    /// [`Self::run_scripts`] without the handing on.
    fn run_each(
        &mut self,
        mut pick: impl FnMut(u32) -> bool,
        mut run: impl FnMut(&mut Component, &mut EntityWorld<'_, '_>) -> Result<(), InitFault>,
    ) {
        let (mut shared, entities) = self.split();
        for placed in entities.iter_mut() {
            if !pick(placed.entity) {
                continue;
            }
            let Some(component) = placed.component.as_mut() else {
                continue;
            };
            let mut world = EntityWorld {
                shared: &mut shared,
                entity: placed.entity,
                definition: placed.definition,
                position: &mut placed.position,
                track_distance: &mut placed.track_distance,
                facing: &mut placed.facing,
                team: &mut placed.team,
                target_tags: &mut placed.target_tags,
                owner: placed.owner,
                shooter: placed.shooter,
                speed_scale: &mut placed.speed_scale,
            };
            if let Err(error) = run(component, &mut world) {
                placed.fault = Some(error.to_string());
                placed.component = None;
                // Its states ended with it: it holds no pickup.
                shared
                    .out
                    .pickups
                    .retain(|(site, _)| site.entity != placed.entity);
            }
        }
        self.end_destroyed();
    }

    /// Remove an entity the match ends (a spawned one whose owner's body
    /// went, a placed one a mode graph removed, `STU_A3DC6A25`): its
    /// graphs end, as when it removes itself. False: no such entity.
    pub fn remove(&mut self, entity: u32) -> bool {
        let Some(index) = self
            .entities
            .iter()
            .position(|placed| placed.entity == entity)
        else {
            return false;
        };
        self.end_entity(index);
        self.end_destroyed();
        true
    }

    /// The entities that removed themselves (or that their maker removed)
    /// go: their graphs end (their ApplyAura states take their auras off,
    /// a health pack's StateCreateEntity removes its visual).
    fn end_destroyed(&mut self) {
        while let Some(index) = self
            .entities
            .iter()
            .position(|placed| self.out.destroyed.contains(&placed.entity))
        {
            self.end_entity(index);
        }
    }

    fn end_entity(&mut self, index: usize) {
        let mut placed = self.entities.remove(index);
        self.out.made.retain(|made| made.entity != placed.entity);
        self.out
            .plays
            .retain(|request| request.target != placed.entity);
        let Some(mut component) = placed.component.take() else {
            return;
        };
        let instances: Vec<u16> = component
            .snapshot()
            .map(|snapshot| snapshot.instances.keys().copied().collect())
            .unwrap_or_default();
        let (mut shared, _) = self.split();
        let mut world = EntityWorld {
            shared: &mut shared,
            entity: placed.entity,
            definition: placed.definition,
            position: &mut placed.position,
            track_distance: &mut placed.track_distance,
            facing: &mut placed.facing,
            team: &mut placed.team,
            target_tags: &mut placed.target_tags,
            owner: placed.owner,
            shooter: placed.shooter,
            speed_scale: &mut placed.speed_scale,
        };
        for id in instances {
            // An instance that faults on its end leaves the rest to end.
            let _ = component.destroy_instance(id, &mut world);
        }
        shared
            .out
            .pickups
            .retain(|(site, _)| site.entity != placed.entity);
    }

    /// The game messages the scripts sent, for the match to route.
    pub fn take_messages(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.out.outbox)
    }

    /// The auras the entities put on bodies or took off, for the
    /// match to hand to the bodies' scripts.
    pub fn take_auras(&mut self) -> Vec<AuraChange> {
        std::mem::take(&mut self.out.auras)
    }

    /// The entities that removed themselves since the last call (spawned
    /// ones, map placeables, and the entities the graphs made that their
    /// maker removed).
    pub fn take_destroyed(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.out.destroyed)
    }

    /// The messages the scripts' senders let go since the last call
    /// ([`World::end_message`]), for the match to route.
    pub fn take_message_ends(&mut self) -> Vec<MessageEnd> {
        std::mem::take(&mut self.out.ends)
    }

    /// The new parameters of the scripts' persistent sends that other
    /// entities still hold ([`World::update_message`]), since the last
    /// call, for the match to route.
    pub fn take_message_updates(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.out.updates)
    }

    /// The stats the spawned entities counted since the last call, for the
    /// match to credit to their targets' players.
    pub fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        std::mem::take(&mut self.out.tracked_stats)
    }

    /// The health changes the map placeables made since the last call
    /// (a health pack's heal), for the match's health code to apply.
    pub fn take_health_changes(&mut self) -> Vec<HealthChange> {
        std::mem::take(&mut self.out.health_changes)
    }

    /// The scope instances the scripts' scope states opened or closed on
    /// their targets since the last call, for the match to carry out in
    /// the targets' components (`vm/scopes.rs`).
    pub fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        std::mem::take(&mut self.out.scopes)
    }

    /// The match opened the scope instance `instance` on `target` for the
    /// scope state `source`: that state's frame record names it.
    pub fn scope_opened(&mut self, source: ScopeSource, target: u32, instance: u16) {
        if let Some(component) = self
            .entities
            .iter_mut()
            .find(|placed| placed.entity == source.entity)
            .and_then(|placed| placed.component.as_mut())
        {
            component.scope_opened(source, target, instance);
        }
    }

    /// A scope instance on another entity set a variable of its scope
    /// state's instance here (`STU_D49BBD03`: the console's `#940` from a
    /// re-pick in its scope 12): the instance takes it now.
    pub fn set_parent_variable(&mut self, write: &ParentWrite) {
        self.run_scripts(
            |entity| entity == write.source.entity,
            |component, world| {
                component.set_instance_variable(
                    write.source.instance,
                    write.variable,
                    write.value.clone(),
                    world,
                )
            },
        );
    }

    /// The player and first body the next dummy bot the scripts make gets
    /// (`STU_FC3921B1`); None: they can make none now. A bot made takes it.
    pub fn set_next_dummy(&mut self, next: Option<NextDummy>) {
        self.out.next_dummy = next;
    }

    /// The dummy bots the scripts made or removed since the last call, in
    /// order, for the match to make or remove.
    pub fn take_dummy_changes(&mut self) -> Vec<DummyChange> {
        std::mem::take(&mut self.out.dummies)
    }

    /// The classes the VM refused or answered by assumption, and the
    /// faults, with how often, by graph (0 for a fault outside a graph).
    pub fn gaps(&self) -> Gaps {
        let mut gaps = Gaps::new();
        for placed in &self.entities {
            if let Some(fault) = &placed.fault {
                *gaps.entry((0, fault.clone())).or_default() += 1;
            }
            let Some(snapshot) = placed.snapshot() else {
                continue;
            };
            for assumption in &snapshot.assumptions {
                *gaps
                    .entry((assumption.site.graph, assumption.class.to_string()))
                    .or_default() += 1;
            }
            for diagnostic in &snapshot.diagnostics {
                *gaps
                    .entry((diagnostic.site.graph, format!("{:?}", diagnostic.issue)))
                    .or_default() += 1;
            }
        }
        gaps
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ENTITY: u32 = 0x8000_01CE;

    /// The definition's initial value, then its placed override, then the
    /// extra graph, with both a real UUID and a UUID absent from the map
    /// (as Volskaya's 0712 #1794). Neither a missing reference nor a
    /// forward reference prevents the roots from binding.
    #[test]
    fn placed_bindings_resolve_entity_uuids_and_leave_unmatched_references_null() {
        let reference = |uuid| {
            json!({
                "$": "STUConfigVarEntityReference", "m_EE729DCB": 0, "m_4A2AD74A": uuid,
            })
        };
        let entry = |value| {
            json!({
                "$": "STUStatescriptSchemaEntry",
                "m_0D09D2D9": "0x0D80000000000702", "m_value": value,
            })
        };
        let graphs = GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version": 1, "graphs": [], "bodies": {}, "missing": [],
                "entities": {"0x04000000000009BF": {
                    "hero": null, "name": "Robot", "manager": null, "weapons": [],
                    "graphs": [{
                        "graph": 0x0712, "m_75408640": 0,
                        "m_1EB5A024": [entry(json!({"$": "STUConfigVarInt", "m_value": 7}))]
                    }]
                }}
            }))
            .unwrap(),
        )
        .unwrap();
        let references = EntityReferences::from([([0x12; 16], 0x8000_0123)]);
        let extra = [GraphBinding {
            graph: Some(0x0b78),
            sync: Some(vec![entry(reference("12121212121212121212121212121212"))]),
            flags: 0,
        }];
        for (uuid, expected) in [
            (
                "12121212121212121212121212121212",
                Value::Entity(0x8000_0123),
            ),
            ("d8b7cf602c9d5f47bdd8339f4c31581b", Value::Null),
            ("00000000000000000000000000000000", Value::Null),
        ] {
            let overrides = [GraphBinding {
                graph: Some(0x0712),
                sync: Some(vec![entry(reference(uuid))]),
                flags: 0,
            }];
            let roots = placed_roots(
                &graphs,
                &Placement {
                    entity: 0x8000_05c2,
                    definition: 0x0400_0000_0000_09bf,
                    position: [0.0; 3],
                    overrides: &overrides,
                    extra: &extra,
                    references: &references,
                },
            )
            .unwrap();
            assert_eq!(roots.len(), 2);
            assert_eq!(roots[0].variables[&1794], expected);
            assert_eq!(roots[1].variables[&1794], Value::Entity(0x8000_0123));
        }
        let malformed = reference("not-a-uuid");
        assert!(matches!(
            crate::expr::evaluate(&malformed, &mut BindingContext(&references)),
            Err(crate::expr::EvalError::MalformedConfig(
                "entity reference UUID"
            ))
        ));
    }

    /// Real placed overrides that used to fail before the VM could start
    /// them. The robot's 0712 must not just bind: its remote looping
    /// StateAnim st1 must run.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn authored_entity_reference_bindings_start_the_volskaya_robot() {
        let data = lucy_testkit::runtime_dir();
        let graphs = Arc::new(
            GraphStore::load_runtime(data.join("data"), "game_graphs_174.json.gz").unwrap(),
        );
        let table = lucy_testkit::runtime_json("data/game_map_areas_174.json");
        let mut bound = BTreeMap::<u32, usize>::new();
        let mut running = BTreeMap::<u32, usize>::new();
        let mut complete = BTreeMap::<u32, usize>::new();
        for (map, row) in table["maps"].as_object().unwrap() {
            let references: EntityReferences = row["entity_references"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| {
                    let uuid = u128::from_str_radix(entry["uuid"].as_str().unwrap(), 16)
                        .unwrap()
                        .to_be_bytes();
                    (
                        uuid,
                        0x8000_0000 | entry["placeable"].as_u64().unwrap() as u32,
                    )
                })
                .collect();
            for placed in row["server_placeables"].as_array().into_iter().flatten() {
                let Some(overrides) = placed["script"]["overrides"].as_array() else {
                    continue;
                };
                let reference_graphs: Vec<u32> = overrides
                    .iter()
                    .filter(|binding| {
                        binding["m_1EB5A024"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|entry| entry["m_value"]["$"] == "STUConfigVarEntityReference")
                    })
                    .map(|binding| binding["graph"].as_u64().unwrap() as u32)
                    .collect();
                if reference_graphs.is_empty() {
                    continue;
                }
                let overrides: Vec<GraphBinding> =
                    serde_json::from_value(json!(overrides)).unwrap();
                let extra: Vec<GraphBinding> =
                    serde_json::from_value(placed["script"]["extra"].clone()).unwrap();
                let entity = 0x8000_0000 | placed["placeable"].as_u64().unwrap() as u32;
                let placement = Placement {
                    entity,
                    definition: u64::from_str_radix(
                        placed["definition"]
                            .as_str()
                            .unwrap()
                            .trim_start_matches("0x"),
                        16,
                    )
                    .unwrap(),
                    position: serde_json::from_value(placed["position"].clone()).unwrap(),
                    overrides: &overrides,
                    extra: &extra,
                    references: &references,
                };
                let roots = placed_roots(&graphs, &placement)
                    .unwrap_or_else(|error| panic!("{map} {entity:08X}: {error}"));
                for graph in &reference_graphs {
                    assert!(roots.iter().any(|root| root.graph == *graph));
                    *bound.entry(*graph).or_default() += 1;
                }
                let world = MapEntityWorld::start(
                    Arc::clone(&graphs),
                    0,
                    0,
                    0.0,
                    Unknowns::Refuse,
                    [placement],
                    None,
                    None,
                    None,
                    1,
                );
                let script = world.entity(entity).unwrap();
                if !script.running() {
                    eprintln!(
                        "{map} {entity:08X}: {:?}; {:?}",
                        script.fault(),
                        world.gaps()
                    );
                }
                for graph in reference_graphs {
                    if script.running() {
                        *running.entry(graph).or_default() += 1;
                    }
                    if script.complete() {
                        *complete.entry(graph).or_default() += 1;
                    }
                }
                if map == "0x08000000000001DB" && entity == 0x8000_05c2 {
                    assert!(script.complete(), "{:?}", world.gaps());
                    let snapshot = script.snapshot().unwrap();
                    assert_eq!(snapshot.instances[&1].variables[&1794], Value::Null);
                    assert!(snapshot.instances[&1].states[&1].active);
                    assert!(
                        !snapshot.instances[&1]
                            .states
                            .get(&3)
                            .is_some_and(|state| state.active)
                    );
                }
            }
        }
        assert_eq!(
            bound,
            BTreeMap::from([
                (0x0208, 2),
                (0x0712, 1),
                (0x0b4b, 6),
                (0x0b78, 38),
                (0x0c5a, 16),
                (0x1038, 12),
                (0x146e, 1),
                (0x1cb7, 5),
            ])
        );
        eprintln!(
            "entity reference placements: bound={bound:X?}, running={running:X?}, complete={complete:X?}"
        );
    }

    /// A log of Horizon Lunar Colony (`1CB2`, graph `0C20`): a player within
    /// 6 m starts it: half a second later (the public default of st4's wait
    /// #955, 31.25 frames) its line `9FA0` begins, 4008 ms or 250.5 frames
    /// long, so it is on from the 32nd frame to the 282nd. As it ends the log
    /// notes that it spoke (#10862, whose SetVar goes on to the placement's
    /// end effect).
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn horizons_log_speaks_for_its_lines_length() {
        const PLAYER: u32 = 0xa000_0101;
        const LOG: u32 = 0x8000_0000 | 515;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(data, "game_graphs_174.json.gz").unwrap());
        let table = lucy_testkit::runtime_json("data/game_map_areas_174.json");
        let placed = table["maps"]["0x08000000000006D3"]["server_placeables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|placed| placed["placeable"] == 515)
            .unwrap();
        let overrides: Vec<GraphBinding> =
            serde_json::from_value(placed["script"]["overrides"].clone()).unwrap();
        let position: [f64; 3] = serde_json::from_value(placed["position"].clone()).unwrap();
        let mut world = MapEntityWorld::start(
            Arc::clone(&graphs),
            0,
            0,
            0.0,
            Unknowns::Refuse,
            [Placement {
                entity: LOG,
                definition: 0x0400_0000_0000_1cb2,
                position,
                overrides: &overrides,
                extra: &[],
                references: &EntityReferences::new(),
            }],
            None,
            None,
            None,
            1,
        );
        world.set_players(vec![TargetCandidate {
            published_hero: None,
            entity: PLAYER,
            velocity: None,
            team: Some(0),
            dead: false,
            filter: 0x80_0000 | 0x1_0041,
            controller: Some(PLAYER & !0xff),
            possession: crate::expr::BodyPossession::same(Some(PLAYER)),
            player: Some(PLAYER & !0xff),
            ai: false,
            ai_control: None,
            feet: position,
            eye_position: None,
            height: 1.8,
            radius: 0.4,
            yaw: 0.0,
            health: None,
            hardpoints: None,
            transform: None,
            model_frames: None,
            spawned: Vec::new(),
            movement_parent: None,
            tags: None,
        }]);
        let speaking = [6, 20, 21, 22].map(|rid| {
            let graph = graphs.graph(0x0c20).unwrap();
            graph.by_rid(rid).unwrap().state.unwrap()
        });
        // The frames at which a voice state went on or off, or the note
        // changed.
        let mut changes: Vec<(u32, bool, bool)> = Vec::new();
        for frame in 2..600 {
            world.advance(frame);
            let placed = world.entity(LOG).unwrap();
            assert!(placed.running(), "{:?} {:?}", placed.fault(), world.gaps());
            let instance = &placed.snapshot().unwrap().instances[&1];
            let on = speaking
                .iter()
                .any(|raw| instance.states.get(raw).is_some_and(|state| state.active));
            let noted = instance.variables.get(&10862) == Some(&Value::Bool(true));
            if changes
                .last()
                .is_none_or(|&(_, a, b)| (a, b) != (on, noted))
            {
                changes.push((frame, on, noted));
            }
        }
        let [
            (2, false, false),
            (begun, true, false),
            (ended, false, true),
        ] = changes[..]
        else {
            panic!("{changes:?}");
        };
        assert_eq!(ended - begun, 250);
    }

    /// A spawn marker as the Practice Range's `01CE` starts: it stores the
    /// mode entity (`STU_A3DEF368`) in #1, then gives itself the team #1016
    /// holds (`STU_0F647E55`), here 1.
    #[test]
    fn a_placed_entity_keeps_the_team_its_script_gives_it_and_finds_the_mode_entity() {
        let owner = json!({"$": "STU_B5A0CAF0", "m_EE729DCB": 0});
        let plug = |to: u16| json!({"$": "Plug", "links": [[to, "m_inPlug"]], "m_FF3DAF1E": []});
        let node = |pos: u16, class: &str, fields: Json| {
            json!({
                "pos": pos, "class": class, "uid": pos, "rid": pos, "remote": -1,
                "state": null, "client_only": false, "server_only": false, "fields": fields,
            })
        };
        let var = |id: u32, entity: bool| json!({"$": "STUConfigVarDynamic", "m_identifier": id, "m_60DB8F99": entity});
        let nodes = vec![
            node(0, "STUStatescriptEntry", json!({"m_outPlug": plug(1)})),
            node(
                1,
                "STUStatescriptActionSetVar",
                json!({
                    "m_out_Var": var(1, true),
                    "m_value": {"$": "STU_A3DEF368", "m_EE729DCB": 0},
                    "m_outPlug": plug(2),
                }),
            ),
            node(
                2,
                "STU_0F647E55",
                json!({"m_targets": owner, "m_67465E75": var(1016, false)}),
            ),
        ];
        let graph = json!({
            "index": 0x01ce, "items": nodes.len(), "nodes": nodes, "states": [],
            "entries": [0], "remote": [], "sync_vars": [], "containers": {},
            "unknown_nodes": [], "fields": {},
            "header": {
                "m_nodesBitCount": 4, "m_statesBitCount": 4,
                "m_remoteSyncNodesBitCount": 4, "m_syncVarsBitCount": 4
            }
        });
        let graphs = GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version": 1, "graphs": [graph], "bodies": {}, "missing": []
            }))
            .unwrap(),
        )
        .unwrap();
        let extra = [GraphBinding {
            graph: Some(0x01ce),
            sync: Some(vec![json!({
                "$": "STUStatescriptSchemaEntry",
                "m_0D09D2D9": "0x0D800000000003F8",
                "m_value": {"$": "STUConfigVarInt", "m_value": 1, "m_EE729DCB": 0},
            })]),
            flags: 0,
        }];
        let world = MapEntityWorld::start(
            Arc::new(graphs),
            0,
            0,
            0.0,
            Unknowns::Refuse,
            [Placement {
                entity: ENTITY,
                definition: 0,
                position: [0.0; 3],
                overrides: &[],
                extra: &extra,
                references: &EntityReferences::new(),
            }],
            None,
            None,
            None,
            1,
        );
        let placed = world.entity(ENTITY).unwrap();
        let snapshot = placed.snapshot().unwrap();
        assert!(placed.complete(), "{:?}", snapshot.diagnostics);
        assert_eq!(placed.team(), Some(1));
        assert_eq!(
            snapshot.variables.get(&1),
            Some(&Value::Entity(GAME_MODE_ENTITY))
        );
    }

    /// A placed root starts with its graph's public schema defaults under
    /// its bindings: Gibraltar's first checkpoint binds no objective order
    /// (#10548) for its `0F4C`, so the default 0 stands; a bound one wins,
    /// over a default that has no value too (`1241`'s entity, #2012).
    #[test]
    fn a_placed_root_starts_with_its_graphs_public_schema_defaults() {
        let entry = |id: &str, value: i64| {
            json!({
                "$": "STUStatescriptSchemaEntry",
                "m_0D09D2D9": id,
                "m_value": {"$": "STUConfigVarInt", "m_value": value, "m_EE729DCB": 0},
            })
        };
        let entity = |definition: Json| json!({"$": "STU_8556841E", "m_entityDef": definition, "m_resourceKey": null, "m_EE729DCB": 0});
        let graph = json!({
            "index": 0x0f4c, "items": 0, "nodes": [], "states": [],
            "entries": [], "remote": [], "sync_vars": [], "containers": {},
            "unknown_nodes": [],
            "fields": {"m_publicSchema": {
                "$": "STUStatescriptSchema",
                "m_entries": [entry("0x0D80000000002934", 0), entry("0x0D80000000002A33", 240), {
                    "$": "STUStatescriptSchemaEntry",
                    "m_0D09D2D9": "0x0D800000000007DC",
                    "m_value": entity(Json::Null),
                }],
            }},
            "header": {
                "m_nodesBitCount": 4, "m_statesBitCount": 4,
                "m_remoteSyncNodesBitCount": 4, "m_syncVarsBitCount": 4
            }
        });
        let graphs = GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version": 1, "graphs": [graph], "bodies": {}, "missing": []
            }))
            .unwrap(),
        )
        .unwrap();
        let extra = [GraphBinding {
            graph: Some(0x0f4c),
            sync: Some(vec![
                entry("0x0D80000000002A33", 300),
                json!({"m_0D09D2D9": "0x0D800000000007DC", "m_value": entity(json!("0x04000000000004D3"))}),
            ]),
            flags: 0,
        }];
        let roots = placed_roots(
            &graphs,
            &Placement {
                entity: ENTITY,
                definition: 0,
                position: [0.0; 3],
                overrides: &[],
                extra: &extra,
                references: &EntityReferences::default(),
            },
        )
        .unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].variables.get(&0x2934), Some(&Value::Integer(0)));
        assert_eq!(roots[0].variables.get(&0x2A33), Some(&Value::Integer(300)));
        assert_eq!(
            roots[0].variables.get(&0x07DC),
            Some(&Value::Asset(0x0400_0000_0000_04d3))
        );
    }

    /// A spawn marker's `01CE` st1 (`STU_E56BA8D8`) gives the marker tag
    /// `0035` while it runs: the placed world takes the effect on the
    /// entity itself (it refused it as a gap before), so the script stays
    /// whole with the state running.
    #[test]
    fn a_placed_entity_holds_the_target_tag_its_own_state_gives_it() {
        const TAG: &str = "0x0D60000000000035";
        let owner = json!({"$": "STU_B5A0CAF0", "m_EE729DCB": 0});
        let plug =
            |to: u16, name: &str| json!({"$": "Plug", "links": [[to, name]], "m_FF3DAF1E": []});
        let node = |pos: u16, class: &str, state: Option<u16>, fields: Json| {
            json!({
                "pos": pos, "class": class, "uid": pos, "rid": pos, "remote": -1,
                "state": state, "client_only": false, "server_only": false, "fields": fields,
            })
        };
        let nodes = vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug": plug(1, "m_beginPlug")}),
            ),
            node(
                1,
                "STU_E56BA8D8",
                Some(0),
                json!({
                    "m_31714AFC": owner,
                    "m_targetTags": {"$": "STU_357DABBB", "m_7D7C86A1": TAG},
                    "m_2BBEEAB8": true,
                }),
            ),
        ];
        let graph = json!({
            "index": 0x01ce, "items": nodes.len(), "nodes": nodes, "states": [1],
            "entries": [0], "remote": [], "sync_vars": [], "containers": {},
            "unknown_nodes": [], "fields": {},
            "header": {
                "m_nodesBitCount": 4, "m_statesBitCount": 4,
                "m_remoteSyncNodesBitCount": 4, "m_syncVarsBitCount": 4
            }
        });
        let graphs = GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version": 1, "graphs": [graph], "bodies": {}, "missing": []
            }))
            .unwrap(),
        )
        .unwrap();
        let extra = [GraphBinding {
            graph: Some(0x01ce),
            sync: None,
            flags: 0,
        }];
        let world = MapEntityWorld::start(
            Arc::new(graphs),
            0,
            0,
            0.0,
            Unknowns::Refuse,
            [Placement {
                entity: ENTITY,
                definition: 0,
                position: [0.0; 3],
                overrides: &[],
                extra: &extra,
                references: &EntityReferences::new(),
            }],
            None,
            None,
            None,
            1,
        );
        let placed = world.entity(ENTITY).unwrap();
        let snapshot = placed.snapshot().unwrap();
        assert!(placed.complete(), "{:?}", snapshot.diagnostics);
        assert!(
            snapshot.instances[&1]
                .states
                .values()
                .any(|state| state.active)
        );
    }
}
