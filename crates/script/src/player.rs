//! The world the VM sees from a player's own body (a human's, or an AI
//! hero's): what the server answers when the body's graphs ask about the
//! game.
//!
//! Each answer is either computed from the server's state or, for the few
//! questions whose meaning is still open, the answer the Python reference gives
//! for a human player's body (`TRUSTED_NATIVES` in `ow174/game/script/driver.py`).
//! GetThrottle (STU_310D6529, 0x7FF789BDA130) is the command's throttle bytes
//! times f32(1/127); the evaluator of STU_4A101787 (0x7FF789BFF730) always
//! answers false.
//! VM tests of hero graphs use this world, so they test what the server does.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use serde_json::Value as Json;

use crate::{
    ai_definitions::AiControl,
    expr::{BodyPossession, EntityRelation, native_shape, team_from_filter, valid_entity},
    graph::GraphStore,
    map_tags::{MapTags, TaggedEntity},
    placed::{DummyChange, EntityVolumes, NextDummy},
    target_tags::{TargetTagLists, TargetTags},
    vitals::{HealthScope, PoolKind, Vitals},
    vm::{
        AssistLink, AuraChange, BodyEffects, BodyMove, CombatMod, DEAD_FILTER_BIT, DummyBot,
        EntityCreation, EnvironmentCredit, GameMessage, HealthChange, Knockback, MapRays,
        MessageEnd, ParentWrite, Pickup, PlayRequest, PossessionChange, RaisedCriteria,
        RevivePlacement, ScopeChange, SeenBodies, SeenBody, Site, Surroundings, TargetCandidate,
        TargetTagEffect, TrackedStat, UnkillableFloor, Unknowns, VoiceRequest, World,
    },
    voice_lines::{VoiceLine, VoiceState},
    wheel::{Cosmetic, Cosmetics},
    wire::{Value, Variables},
};
use lucy_content::maps::TUTORIAL_MODE;
use lucy_physics::{
    contact::world::SceneFilter,
    mover::{
        ground_walk::GroundWalk,
        landing::LandingSearch,
        movement_restarted, sample_movement_flags,
        trial::{PlacedCapsule, TrialMove},
    },
};
use lucy_wire::entity::{GAME_MODE_ENTITY, Movement};

/// The hero body graphs that raise the body's voice reactions: `01CA` and
/// `14B1`, the two subgraphs `004B` st27 chooses between by `06A3.025`
/// (every hero body starts `004B`). Each takes the damage message
/// `0011.025` and, 0.15 s later (`01CA` st16, `14B1` st2), raises a pain
/// criteria on the body: minor `0608` while `004B`'s rating of the hurt
/// (#10417e) is above 0.1 and below 0.3, severe `0609` from 0.3; none for
/// a hit tagged `191F` or `0262`, or rated 0.1 or less. `004B` rid 58 rates
/// it as #7404 / 200 + 0.3 × (maximum − health) / (maximum − 75), #7404
/// the damage of the last moments (halved every 0.2 s). Every hero's
/// voice set answers both (stimuli "PnMnr" and "PnSvr").
pub const REACTION_GRAPHS: [u32; 2] = [0x01ca, 0x14b1];

/// The mode entity's overtime flag #3392e (its ForCode identifier `0D40`).
pub const MODE_OVERTIME: u32 = 0x0d40;

/// Native creations return their id immediately; the match consumes these
/// changes after the graph run, before publishing its frame.
#[derive(Clone, Debug, PartialEq)]
pub enum EntityChange {
    Create {
        entity: u32,
        source: Site,
        creation: EntityCreation,
        hero: u64,
        team: i64,
        owner: u32,
    },
    Destroy(u32),
}

// Server-created dynamic ids, disjoint from map placements and predicted
// leases. Never wrap/reuse an id: the client remembers destroyed handles.
static NEXT_ENTITY: AtomicU32 = AtomicU32::new(0x8f00_0000);

/// Reserve a dynamic native entity handle for a graph or projectile
/// contact. A match never reuses a destroyed handle.
pub fn allocate_entity() -> Option<u32> {
    let mut next = NEXT_ENTITY.load(Ordering::Relaxed);
    loop {
        if next >= 0x9000_0000 {
            return None;
        }
        match NEXT_ENTITY.compare_exchange_weak(
            next,
            next + 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(entity) => return Some(entity),
            Err(current) => next = current,
        }
    }
}

/// Immutable component-1 translation vectors published for an entity frame.
pub type EntityTranslationVelocitySnapshot = Arc<[(u32, [f64; 3])]>;

pub struct PlayerWorld {
    pub graphs: Arc<GraphStore>,
    /// The player's controller (his participant entity, `0C90`'s).
    pub controller: u32,
    pub entity: u32,
    /// The body pointers of the controller's component 44: this body, and
    /// another of his bodies while he plays that. None for a spawned entity
    /// no controller has possessed: it reads its owner's from the bodies the
    /// match lists.
    pub bodies: Option<BodyPossession>,
    /// An AI hero's AI entity, which possesses the body
    /// ([`crate::ai_definitions`]); none for a human player's body, whose
    /// primary possessor is his controller.
    pub ai: Option<AiControl>,
    pub body_filter: u64,
    pub position: [f64; 3],
    /// The velocity its movement state stores now ([`World::stored_velocity`]),
    /// also on the ticks that keep the last movement record in `movement`.
    pub velocity: [f64; 3],
    /// How far the body's model stands above its feet along its up, the
    /// step-smoothing spring (`lucy_physics::mover::Mover::model_lift`).
    /// Its position as the scripts read it is the model's.
    pub model_lift: f32,
    /// A native actor's authoritative component-1 pose, when its producer supplies it.
    pub model_transform: Option<crate::expr::EntityTransform>,
    /// The body's base eye height above its feet (crouched or not), before
    /// the graph's additional offset; none when the match doesn't say.
    pub eye_height: Option<f64>,
    /// Additional mover eye offset (`STU_64CFBC4E`, component 31 `+0xD30`).
    pub eye_offset: f64,
    pub movement: Movement,
    /// `movement` came from this frame's move (not retained over a command
    /// gap or a timer advance).
    pub movement_fresh: bool,
    /// The move-speed scale the body's mover used on its last move (mover
    /// `+0x4D8`, `STU_ED807E07`); none: the match doesn't say.
    pub speed_scale: Option<f64>,
    /// The knockback scale (mover mod 26, `+0x4DC`) the body's mover used
    /// on its last move, `STU_ABE57332`; none: the match doesn't say.
    pub knockback_scale: Option<f64>,
    /// The body as its mover stands after its last move, for the wall
    /// checks' trial moves ([`World::trial_turn`]); none: the match
    /// doesn't say.
    pub trial: Option<TrialMove>,
    pub throttles: [i8; 2],
    pub mode: u64,
    /// The game's ruleset ([`GraphStore::mode_variables`]); 0: none.
    pub ruleset: u64,
    /// The match's value of the mode entity's component 114 field 9
    /// (`STU_B182C5C9`, which the mode body script `0C8E` reads); none:
    /// unknown.
    pub mode_random: Option<f32>,
    /// Whether the match is in overtime: the mode entity's #3392e, the
    /// mode graph's ForCode value `0D40` (`0F4A`), which `0C8E` st34 adds
    /// 3 s of respawn time for. The server's match flow decides it while
    /// the mode graph doesn't run.
    pub mode_overtime: bool,
    /// The game struct's team entries (team, size), which `STU_D289FA32`
    /// reads ([`crate::mode::team_size`]); empty: unknown.
    pub team_sizes: Vec<(u8, u8)>,
    pub hero: u64,
    /// The hero's body definition (`003`), which names its animation data.
    pub body: Option<u64>,
    pub vitals: Vitals,
    pub pool_types_known: bool,
    pub target_tags: Option<BTreeSet<u64>>,
    /// The tags its own states add and suppress.
    target_tag_effects: TargetTags,
    /// The body the hero last eliminated and its authored target tags (the
    /// match gives them with `0093.025`, whose `01CA` rid210 tests them).
    pub victim_tags: Option<(u32, BTreeSet<u64>)>,
    pub controller_on_fire: bool,
    /// The bodies a target search can find, as the match placed them this
    /// tick (its own body among them); none: the world lists no bodies.
    pub targets: Option<Vec<TargetCandidate>>,
    /// Where the player saw the listed bodies at the view of the command
    /// his body's script runs now, for the searches that rewind
    /// (`World::seen_bodies`); none: the match can't tell.
    pub seen: Option<Vec<SeenBody>>,
    /// What stands in the match beside the map and the bodies
    /// (`World::surroundings`); none: the match doesn't say.
    pub surroundings: Option<Arc<Surroundings>>,
    /// The pickups the map's placeables hold now (a health pack's `0046`
    /// st5), which the body's search finds (`0033` st11, `STU_87621906`,
    /// `vm/pickups.rs`); none: the match doesn't say.
    pub pickups: Option<Vec<Pickup>>,
    /// The map's collision the body's ray casts meet; none: no map.
    pub map_rays: Option<Arc<dyn MapRays>>,
    /// The map's tagged placeables the scene tag queries find; none: no
    /// map.
    pub map_tags: Option<Arc<MapTags>>,
    /// The areas of the map's entities that have one (spawn rooms, capture
    /// points), for `STU_73E1C5F0` and the area residency of `0F00`; none:
    /// no map.
    pub volumes: Option<Arc<dyn EntityVolumes>>,
    /// Other entities' effective variables as the match published them this
    /// tick: bodies, controllers, placeables and spawned entities.
    pub map_variables: Option<Arc<[(u32, Variables)]>>,
    /// Native component1+0x1D0 vectors, at this command's frame, keyed by
    /// source entity. `STU_A851EEDD` reads the movement parent's vector;
    /// a known parent absent from this table stays unknown.
    pub entity_translation_velocities: Option<EntityTranslationVelocitySnapshot>,
    /// How the body treats graph content the VM doesn't implement; by
    /// default as every script does ([`Unknowns::for_build`]).
    pub unknowns: Unknowns,
    /// The communication wheel cosmetics the player has equipped for this
    /// hero (`BodyWorld.spray_unlocks` and the others in leafall903/ORPHEUS
    /// (MIT) `driver.py`).
    pub cosmetics: Cosmetics,
    /// Game messages to other entities, for the match to route.
    outbox: Vec<GameMessage>,
    /// The ends of its persistent sends to other entities, for the match
    /// to route ([`Self::take_message_ends`]).
    ends: Vec<MessageEnd>,
    /// Its persistent sends' new parameters for the entities that hold
    /// them, for the match to route ([`Self::take_message_updates`]).
    updates: Vec<GameMessage>,
    /// The criteria the body's graphs raised on it or its controller, for
    /// the match to answer with the body's voice lines.
    criteria: Vec<RaisedCriteria>,
    /// The body's voice: its stimuli's cooldowns and its lines' turns.
    voice: VoiceState,
    /// The lines the body's server-only voice stimulus states said.
    voices: Vec<VoiceLine>,
    /// The health changes the body's graphs made, for the match to apply.
    health_changes: Vec<HealthChange>,
    /// The auras the body's ApplyAura states put on bodies or took off,
    /// for the match to apply.
    aura_changes: Vec<AuraChange>,
    /// The stats the body's graphs counted, for the match's stat table.
    tracked_stats: Vec<TrackedStat>,
    /// Who the body's graphs named an environment kill of the body
    /// credits (`STU_545AB3B8`), for the match.
    environment_credits: Vec<EnvironmentCredit>,
    /// A graph revived the body (`0C8E`'s `STU_621AF478` on the
    /// Workshop's Resurrect), for the match to bring it back.
    revive: bool,
    /// Controller possession holds requested by the body's graphs.
    possessions: Vec<PossessionChange>,
    /// The player and first body the next dummy bot the body's graphs make
    /// gets (the Training Partner console's scope 12 on this body makes
    /// one on a re-pick, `265F` node 30); none: they make none now.
    pub next_dummy: Option<NextDummy>,
    /// The dummy bots the body's graphs made or removed, for the match.
    dummies: Vec<DummyChange>,
    /// The scope instances the body's scope states opened or closed on
    /// their targets (the Training Partner console's scope 197, from its
    /// scope 12 here, on the dummy a re-pick made), for the match.
    scopes: Vec<ScopeChange>,
    /// The variables the body's scope instances set in their scope states'
    /// instances (`STU_D49BBD03`: the console's `#940` on a re-pick), for
    /// the match.
    parent_writes: Vec<ParentWrite>,
    /// The graphs the body's ability graphs played on other bodies (a
    /// punch's victim graph), for the match.
    plays: Vec<PlayRequest>,
    /// The knockbacks the body's graphs reported (`STU_AFBB59E9`).
    knockbacks: Vec<Knockback>,
    /// A spawned actor's component-72 owner (0 when it has no native pet
    /// component) and optional projectile source. None for a possessed body.
    pub actor_owner: Option<u32>,
    pub projectile_shooter: Option<u32>,
    /// The creator of the script that shot it
    /// ([`EntityRelation::ShotCreator`]).
    pub shot_creator: Option<u32>,
    pub projectile_speed: f64,
    entity_changes: Vec<EntityChange>,
    created_entities: BTreeMap<u32, [f64; 3]>,
    /// Body placements requested by the graphs, routed by the room to their targets.
    body_moves: Vec<BodyMove>,
    /// The statuses and combat modifiers its states hold.
    pub effects: BodyEffects,
}

impl World for PlayerWorld {
    fn unknowns(&self) -> Unknowns {
        self.unknowns
    }

    fn assumption(&self, class: &str) -> Option<&'static str> {
        match class {
            // Server-only: picks the entities message 0BD goes to (graph
            // 01CA, node 126; moving and firing reach it). Its meaning is
            // open; the Python reference answered nothing, so the message
            // went nowhere.
            "STU_ED45C5E8" => Some("no entities"),
            // An entity filter the evaluator can't compute (`native`).
            "STU_AC829876" => Some("false"),
            // A tunable value for an entity (`native`): the authored value,
            // not scaled for the entity.
            "STU_082FA44E" => Some("the tunable's authored value"),
            _ => None,
        }
    }

    fn ruleset(&mut self, id: u32) -> Option<Value> {
        self.graphs
            .ruleset_value(id, self.hero, self.mode, self.ruleset)
    }

    fn mode_random(&self) -> Option<f64> {
        self.mode_random.map(f64::from)
    }

    fn team_size(&self, team: i64) -> Option<i64> {
        crate::mode::team_size(&self.team_sizes, team)
    }

    /// From the body's compiled animation data
    /// ([`crate::anim_lengths::AnimLengths`]).
    fn animation_length(
        &self,
        site: Site,
        trees: &[u64],
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        let body = self.body.filter(|_| site.entity == self.entity)?;
        self.graphs
            .anim_lengths()
            .length(body, trees, alias, category)
    }

    fn animation_output(
        &self,
        site: Site,
        trees: &[u64],
        query: crate::vm::AnimationQuery,
    ) -> Option<Value> {
        let body = self.body.filter(|_| site.entity == self.entity)?;
        self.graphs.anim_lengths().output(body, trees, query)
    }

    fn equipped_cosmetic(&self, site: Site, entity: u32, kind: Cosmetic, slot: i64) -> Option<u64> {
        (self.is_player_site(site) && entity == self.entity)
            .then(|| self.cosmetics.equipped(kind, slot))
    }

    /// The body's messages to other entities wait for the match
    /// (`BodyWorld.send_message` in `ow174/game/script/driver.py`).
    fn send_message(
        &mut self,
        source: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if source.entity != self.entity {
            return false;
        }
        self.outbox.push(GameMessage {
            sender: self.entity,
            target,
            message,
            parameters: parameters.clone(),
        });
        true
    }

    /// A persistent send to another entity ended for it (`0F00`'s `08AE`
    /// to the capture point the body left): the match routes the end.
    fn end_message(&mut self, source: Site, target: u32, message: u64) -> bool {
        if source.entity != self.entity || target == crate::mode::EVERY_ENTITY {
            return false;
        }
        self.ends.push(MessageEnd {
            sender: self.entity,
            target,
            message,
        });
        true
    }

    /// A persistent send's new parameters go to the match, which hands
    /// them to the target's receivers.
    fn update_message(&mut self, source: Site, target: u32, message: u64, parameters: &Variables) {
        if source.entity != self.entity {
            return;
        }
        self.updates.push(GameMessage {
            sender: self.entity,
            target,
            message,
            parameters: parameters.clone(),
        });
    }

    /// A message to every entity (`STU_57692020`, a primary channel's
    /// `STU_1D719351`): queued with the target [`crate::mode::EVERY_ENTITY`]
    /// for the match, which gives it to every other body.
    fn broadcast_message(&mut self, source: Site, message: u64, parameters: &Variables) -> bool {
        if source.entity != self.entity {
            return false;
        }
        self.outbox.push(GameMessage {
            sender: self.entity,
            target: crate::mode::EVERY_ENTITY,
            message,
            parameters: parameters.clone(),
        });
        true
    }

    /// A criteria on the body itself or its controller that the body's
    /// voice set may answer with a line (ClientInVoice 27500). Ability
    /// graphs use the same routing as the wheel and reaction graphs;
    /// the authored voice set decides whether the identifier has a line.
    fn criteria(&mut self, site: Site, raised: RaisedCriteria) {
        if site.entity == self.entity && self.speaks_for(raised.target) {
            self.criteria.push(raised);
        }
    }

    /// A voice stimulus aimed at the body or its controller: the body says a
    /// server-only one of the hero's reactions ([`REACTION_GRAPHS`]: `01CA`'s
    /// elimination lines); of the others only the length counts. One aimed
    /// at another body (the Supercharger's `0CCC` at Orisa) takes that
    /// body's voice set.
    fn voice_stimulus(&mut self, site: Site, request: VoiceRequest) -> Option<f64> {
        if site.entity != self.entity {
            return None;
        }
        if !request
            .targets
            .iter()
            .any(|&target| self.speaks_for(target))
        {
            let other = self.targets.iter().flatten().find(|body| {
                let spoken_for = [Some(body.entity), body.controller, body.player];
                request
                    .targets
                    .iter()
                    .any(|&target| spoken_for.contains(&Some(target)))
            })?;
            let set = self.graphs.hero_voice_set(other.published_hero??);
            return VoiceState::default().length(set, &request);
        }
        let set = self.graphs.voice_sets().for_body(self.body?);
        if !request.server_only || !REACTION_GRAPHS.contains(&site.graph) {
            return self.voice.length(set, &request);
        }
        let line = self.voice.say(set, self.entity, request)?;
        let seconds = line.seconds;
        self.voices.push(line);
        Some(seconds)
    }

    /// The body's own health changes wait for the match, which applies
    /// them as it applies a shot (`lucy_sim` `Combat::modify_health`).
    fn modify_health(&mut self, change: HealthChange) -> bool {
        if change.site.entity != self.entity {
            return false;
        }
        self.health_changes.push(change);
        true
    }

    /// The body's ApplyAura changes wait for the match, which hands each to
    /// its target's component (the body itself included).
    fn change_aura(&mut self, site: Site, change: AuraChange) -> bool {
        if site.entity != self.entity {
            return false;
        }
        self.aura_changes.push(change);
        true
    }

    /// The body's stats wait for the match, which adds each to its
    /// targets' players' stats.
    fn track_stat(&mut self, site: Site, stat: TrackedStat) -> bool {
        if site.entity != self.entity {
            return false;
        }
        self.tracked_stats.push(stat);
        true
    }

    /// The body's own graph names who its environment kill credits
    /// ([`Self::take_environment_credits`]); another entity's isn't this
    /// player's.
    fn credit_environment(&mut self, site: Site, credit: EnvironmentCredit) -> bool {
        if site.entity != self.entity || credit.body != self.entity {
            return false;
        }
        self.environment_credits.push(credit);
        true
    }

    /// Workshop self-revival brings the body back where it lies. Explicit
    /// placement is declined until the player's native mover supports it.
    fn revive(&mut self, _site: Site, body: u32, placement: RevivePlacement) -> bool {
        if body != self.entity || placement.position.is_some() || placement.heading.is_some() {
            return false;
        }
        self.revive = true;
        true
    }

    /// A dummy bot gets the player and body the match gave
    /// ([`Self::next_dummy`]), one a run; the match makes it (as
    /// `placed.rs` does for the map's scripts). The graph gets his player
    /// entity, his controller.
    fn create_dummy_bot(&mut self, _site: Site, dummy: DummyBot) -> Option<u32> {
        let next = self.next_dummy.take()?;
        self.dummies.push(DummyChange::Create { dummy, next });
        Some(next.player)
    }

    fn remove_dummy_bot(&mut self, _site: Site, team: i64, slot: i64) -> bool {
        self.dummies.push(DummyChange::Remove { team, slot });
        true
    }

    /// A scope state's instances on its targets go to the match, which
    /// opens them in the targets' components (as `placed.rs`).
    fn change_scope(&mut self, _site: Site, change: ScopeChange) -> bool {
        self.scopes.push(change);
        true
    }

    /// A hero ability's graph played on another body (Rocket Punch's
    /// `0D07`, Soundwave's `0ECA`, `vm/play.rs` `Plays::Others`): queued
    /// for the match, which plays it in that body's script.
    fn play_script(&mut self, site: Site, request: PlayRequest) -> bool {
        if site.entity != self.entity {
            return false;
        }
        self.plays.push(request);
        true
    }

    fn create_entity(&mut self, site: Site, mut creation: EntityCreation) -> Option<u32> {
        if site.entity != self.entity {
            return None;
        }
        let entity = allocate_entity()?;
        creation.position.get_or_insert(self.position);
        self.created_entities
            .insert(entity, creation.position.unwrap_or(self.position));
        self.entity_changes.push(EntityChange::Create {
            entity,
            source: site,
            creation,
            hero: self.hero,
            owner: self.controller,
            team: team_from_filter(self.body_filter),
        });
        Some(entity)
    }

    fn destroy_entity(&mut self, site: Site, entity: u32) -> bool {
        if site.entity != self.entity
            || !(self.created_entities.remove(&entity).is_some()
                || (self.actor_owner.is_some() && entity == self.entity))
        {
            return false;
        }
        self.entity_changes.push(EntityChange::Destroy(entity));
        true
    }

    fn set_projectile_speed(&mut self, site: Site, scale: Option<f64>) -> bool {
        if site.entity != self.entity || self.projectile_shooter.is_none() {
            return false;
        }
        self.projectile_speed = scale.unwrap_or(1.0);
        true
    }

    /// A knockback the body's graphs reported (`STU_AFBB59E9`: a punch's
    /// `0D07` on this body, a self boost), for the match.
    fn knockback(&mut self, site: Site, knockback: Knockback) -> bool {
        if site.entity != self.entity {
            return false;
        }
        self.knockbacks.push(knockback);
        true
    }

    fn move_body(&mut self, site: Site, body_move: BodyMove) -> bool {
        if site.entity != self.entity {
            return false;
        }
        self.body_moves.push(body_move);
        true
    }

    /// The pickup of `kind` whose sphere touches the body's capsule as the
    /// match placed it this tick, for its team (or any team).
    fn touched_pickup(&mut self, site: Site, entity: u32, kind: i64) -> Option<Option<u32>> {
        if !self.is_player_site(site) {
            return None;
        }
        let body = self.listed(entity)?;
        let team = body.team.map(i64::from);
        Some(
            self.pickups
                .as_deref()?
                .iter()
                .find(|pickup| {
                    pickup.kind == kind
                        && (pickup.team == -1 || Some(pickup.team) == team)
                        && pickup.touches(body.feet, body.height, body.radius)
                })
                .map(|pickup| pickup.entity),
        )
    }

    /// A scope instance's write to its scope state's instance goes to the
    /// match, which sets it there.
    fn set_parent_variable(&mut self, _site: Site, write: ParentWrite) -> bool {
        self.parent_writes.push(write);
        true
    }

    fn set_status(&mut self, site: Site, status: Option<i64>) -> bool {
        self.is_player_site(site) && self.effects.set_status(site, status)
    }

    fn set_unkillable(&mut self, site: Site, floor: Option<UnkillableFloor>) -> bool {
        self.is_player_site(site) && self.effects.set_unkillable(site, floor)
    }

    fn set_invincible(&mut self, site: Site, target: Option<u32>) -> bool {
        self.is_player_site(site) && self.effects.set_invincible(site, target)
    }

    fn combat_mod(&mut self, site: Site, modifier: Option<CombatMod>) -> bool {
        self.is_player_site(site) && self.effects.combat_mod(site, modifier)
    }

    /// The body's assist credits wait for a death, which the match credits
    /// from them.
    fn assist(&mut self, site: Site, link: Option<AssistLink>, now_ms: u64) -> bool {
        self.is_player_site(site) && self.effects.assist(site, link, now_ms)
    }

    /// Other entities' effective variables, with the mode defaults when no
    /// live mode variable overrides them.
    fn entity_variable(&mut self, entity: u32, id: u32) -> Value {
        if let Some(value) = self
            .map_variables
            .as_deref()
            .and_then(|map| map.iter().find(|(other, _)| *other == entity))
            .and_then(|(_, variables)| variables.get(&id))
        {
            return value.clone();
        }
        if entity != GAME_MODE_ENTITY {
            return Value::Null;
        }
        if id == MODE_OVERTIME && self.mode_overtime {
            return Value::Bool(true);
        }
        self.graphs
            .mode_variables(self.mode, self.ruleset)
            .and_then(|variables| variables.get(&id).copied())
            .map_or(Value::Null, Value::from)
    }

    /// Where an entity in an expression's arithmetic stands: as
    /// [`World::entity_position`] places it (Deflect's party filter,
    /// `03A3` st59, subtracts Genji from the attacker); the origin when
    /// unknown.
    fn position(&mut self, entity: u32) -> [f64; 3] {
        self.place_of(entity).unwrap_or([0.0; 3])
    }

    fn movement_sample(&self, site: Site) -> Option<u16> {
        if !self.is_player_site(site) {
            return None;
        }
        sample_movement_flags(&self.movement)
    }

    fn movement_restarted(&self, site: Site) -> bool {
        self.movement_fresh && self.is_player_site(site) && movement_restarted(&self.movement)
    }

    fn owner_movement(&self, site: Site) -> Option<&Movement> {
        self.is_player_site(site).then_some(&self.movement)
    }

    /// The body's own scale, or a listed body's (Zarya's bubble `0256`,
    /// run on the bubble, reads the protected body's: rid8/rid39 place the
    /// bubble 1.0 or 1.5 × it above the root, rid40 sizes it). A body's
    /// transform scale is 1 unless the Workshop's Start Scaling Player
    /// overrides it (`#31210e`), which is not modelled.
    fn body_scale(&mut self, site: Site, target: u32, override_value: &Value) -> Option<f64> {
        if !self.is_player_site(site) || (target != self.entity && self.listed(target).is_none()) {
            return None;
        }
        match override_value {
            Value::Null | Value::Integer(1) => Some(1.0),
            Value::Float(scale) if *scale == 1.0 => Some(1.0),
            _ => None,
        }
    }

    fn body_health(
        &self,
        site: Site,
        scope: HealthScope,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        if !self.is_player_site(site) || (kind.is_some() && !self.pool_types_known) {
            return None;
        }
        let amount = self.vitals.scoped_amount(scope, kind, maximum);
        (amount.is_finite() && amount >= 0.0).then_some(amount)
    }

    fn add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        if !self.is_player_site(site) || !self.pool_types_known {
            return None;
        }
        self.vitals.add_pool(kind, maximum, current)
    }

    fn health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        if !self.is_player_site(site) {
            return None;
        }
        self.vitals.pool_current(pool)
    }

    fn remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        if !self.is_player_site(site) {
            return None;
        }
        self.vitals.remove_pool(pool)
    }

    fn add_temporary_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
        name: Option<u64>,
    ) -> Option<u32> {
        if !self.is_player_site(site) || !self.pool_types_known {
            return None;
        }
        self.vitals.add_temporary_pool(kind, maximum, current, name)
    }

    fn drain_named_pool(&mut self, site: Site, name: u64, amount: f64) -> Option<f64> {
        if !self.is_player_site(site) || !self.pool_types_known {
            return None;
        }
        Some(self.vitals.drain_named(name, amount))
    }

    fn drain_health_pool(&mut self, site: Site, pool: u32, amount: f64) -> Option<f64> {
        if !self.is_player_site(site) || !self.pool_types_known {
            return None;
        }
        self.vitals.drain_pool(pool, amount)
    }

    fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity != self.entity {
            if let Some((victim, tags)) = &self.victim_tags
                && *victim == entity
            {
                return Some(tags.contains(&tag));
            }
            if let Some(listed) = self.listed(entity) {
                return listed.tags.as_ref().map(|tags| tags.contains(&tag));
            }
            return self
                .map_entity(entity)
                .map(|placed| placed.tags.contains(&tag));
        }
        if let Some(held) = self.target_tag_effects.has(tag) {
            return Some(held);
        }
        Some(self.target_tags.as_ref()?.contains(&tag))
    }

    /// The map's placeables that carry the tag ([`MapTags::with_tag`]); for
    /// a tag a body definition carries, then the body itself and the
    /// bodies the match lists that carry it, when the list is known and
    /// gives every body's tags (assumption: no other entity, such as a
    /// pet or a projectile, carries a body's tag).
    fn entities_with_tag(&self, site: Site, tag: u64) -> Option<Vec<u32>> {
        if !self.is_player_site(site) {
            return None;
        }
        let map = self.map_tags.as_ref()?;
        if !map.body_may_carry(tag) {
            return Some(map.placed_with_tag(tag));
        }
        let mut found = map.placed_with_tag(tag);
        if self.has_target_tag(site, self.entity, tag)? {
            found.push(self.entity);
        }
        for body in self.targets.as_deref()? {
            if body.entity != self.entity && body.tags.as_ref()?.contains(&tag) {
                found.push(body.entity);
            }
        }
        Some(found)
    }

    fn set_target_tag_effect(&mut self, site: Site, effect: TargetTagEffect, active: bool) -> bool {
        self.is_player_site(site)
            && effect.entity == self.entity
            && self.target_tag_effects.set(effect, active)
    }

    /// The body's own word (with [`DEAD_FILTER_BIT`] once its vitals
    /// died, as the client's component 25 word gets it), else a listed
    /// body's as the target searches take it
    /// ([`TargetCandidate::filter_word`]).
    fn entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            let dead = if self.vitals.death().is_some() {
                DEAD_FILTER_BIT
            } else {
                0
            };
            return Some(self.body_filter | dead);
        }
        self.listed(entity)
            .map(TargetCandidate::filter_word)
            // Same placed-entity convention as MapEntityWorld: these
            // creates carry no component-26 filter word.
            .or_else(|| self.map_entity(entity).map(|_| 0))
            .or_else(|| {
                self.map_rays()?
                    .placement_overlap_ignored(entity)
                    .map(|_| 0)
            })
    }

    /// The body, its controller, the mode entity (when the mode has one),
    /// the bodies the match lists and the map's tagged placeables exist;
    /// Missing valid handles return false, as the native object lookup does.
    fn entity_exists(&self, site: Site, entity: u32) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        let known = entity == self.entity
            || (valid_entity(self.controller) && entity == self.controller)
            || self.ai.is_some_and(|ai| ai.entity == entity)
            || (entity == GAME_MODE_ENTITY
                && self
                    .graphs
                    .mode_variables(self.mode, self.ruleset)
                    .is_some())
            || self.listed(entity).is_some()
            // Its own creations exist at once: the match may admit one and
            // run his next command before it publishes the next snapshot.
            || self.created_entities.contains_key(&entity)
            || self.map_variables.as_ref().is_some_and(|snapshot| {
                snapshot.iter().any(|(current, _)| *current == entity)
            })
            || self.map_entity(entity).is_some();
        Some(known)
    }

    /// The body stands where its mover put it; the other bodies where the
    /// match placed them this tick; a tagged placeable where the map puts
    /// it.
    fn entity_position(&self, site: Site, entity: u32) -> Option<[f64; 3]> {
        if !self.is_player_site(site) {
            return None;
        }
        self.place_of(entity)
    }

    fn entity_transform(
        &self,
        site: Site,
        entity: u32,
        bone: Option<u32>,
        hardpoint: Option<u64>,
    ) -> Option<crate::expr::EntityTransform> {
        use crate::expr::EntityTransform;
        if !self.is_player_site(site) {
            return None;
        }
        let listed = self.listed(entity);
        let root = if entity == self.entity {
            self.model_transform.unwrap_or_else(|| {
                let mut frame = listed.and_then(|body| body.transform).unwrap_or_else(|| {
                    EntityTransform::from_position_yaw(self.position, self.movement.yaw)
                });
                frame.translation = self.model_position(&frame);
                frame
            })
        } else if let Some(body) = listed {
            body.transform
                .unwrap_or_else(|| EntityTransform::from_position_yaw(body.feet, body.yaw_units()))
        } else {
            let placed = self.map_entity(entity)?;
            EntityTransform::from_srt(placed.rotation, [1.0; 3], placed.position)
        };
        if hardpoint.is_none() && bone.is_none_or(|bone| bone == 0) {
            return Some(root);
        }
        listed?.model_frames.as_ref()?.frame(root, bone, hardpoint)
    }

    /// Own aim comes from its movement record; a projectile has no view and
    /// faces along its entity's own turn (as the client's transform does
    /// without a mover, `0x7FF789C2C220`); listed bodies expose their
    /// model's ground facing (the snapshot does not carry aim pitch).
    fn entity_facing(&self, site: Site, entity: u32) -> Option<[i32; 2]> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            let pitch = if self.projectile_shooter.is_some() {
                self.movement.euler_pitch
            } else {
                self.movement.pitch
            };
            return Some([self.movement.yaw, pitch]);
        }
        self.listed(entity).map(|body| [body.yaw_units(), 0])
    }

    fn entity_velocity(&self, site: Site, entity: u32) -> Option<[f64; 3]> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            return Some(self.movement.velocity);
        }
        self.listed(entity)?.velocity.map(|velocity| velocity.world)
    }

    fn stored_velocity(&self, site: Site, entity: u32) -> Option<[f64; 3]> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            return Some(self.velocity);
        }
        self.listed(entity).map(TargetCandidate::stored_velocity)
    }

    /// Native own or listed stance eye, never inferred from capsule height.
    fn eye(&self, site: Site, entity: u32) -> Option<([f64; 3], [i32; 2])> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            let [x, y, z] = self.position;
            let eye = self.eye_height? + self.eye_offset;
            return Some(([x, y + eye, z], [self.movement.yaw, self.movement.pitch]));
        }
        let body = self.listed(entity)?;
        Some((body.eye_position?, [body.yaw_units(), 0]))
    }

    fn set_eye_offset(&mut self, site: Site, entity: u32, offset: f64) -> bool {
        if !self.is_player_site(site) || entity != self.entity {
            return false;
        }
        self.eye_offset = offset;
        true
    }

    fn set_possession(&mut self, change: PossessionChange) -> bool {
        if !self.is_player_site(change.site) || change.controller != self.controller {
            return false;
        }
        self.possessions.push(change);
        true
    }

    /// The prompt selector's view (`0x7FF789C2D280`): the body's eye and aim,
    /// its level right, and the masks its team's casts take. Free for all
    /// (team 4) samples the ground with both team walls.
    fn placement_prompt_frame(
        &self,
        site: Site,
        entity: u32,
    ) -> Option<crate::vm::placement_prompt::PlacementPromptFrame> {
        let (eye, angles) = self.eye(site, entity)?;
        let team = crate::expr::team_from_filter(self.body_filter);
        Some(crate::vm::placement_prompt::PlacementPromptFrame {
            eye: eye.map(|value| value as f32),
            aim: crate::expr::aim(angles).map(|value| value as f32),
            right: crate::expr::aim([angles[0].wrapping_add(16_384), 0]).map(|value| value as f32),
            up: [0.0, 1.0, 0.0],
            map_mask: match team {
                0 => 8,
                1 => 16,
                _ => 24,
            },
            body_mask: if team == 4 { 0x1099 } else { 0x1081 },
        })
    }

    /// The body's own mover's, as the match gives it each move.
    fn speed_scale(&self, site: Site, entity: u32) -> Option<f64> {
        (self.is_player_site(site) && entity == self.entity)
            .then_some(self.speed_scale)
            .flatten()
    }

    /// The current own capsule, or the listed body's current capsule.
    fn body_radius(&self, site: Site, entity: u32) -> Option<f64> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            return self.trial.as_ref().map(TrialMove::radius);
        }
        self.listed(entity).map(|body| body.radius)
    }

    /// The body's own mover's, from its last move's movement state.
    fn turn_rate(&self, site: Site, entity: u32) -> Option<f32> {
        (self.is_player_site(site) && entity == self.entity)
            .then_some(self.movement.turn_rate)
            .flatten()
    }

    /// A trial move of the body's own capsule from where its mover stands.
    fn trial_turn(
        &mut self,
        site: Site,
        entity: u32,
        direction: [f64; 3],
        distance: f64,
        form: lucy_physics::mover::trial::TrialForm,
    ) -> Option<f64> {
        if !self.is_player_site(site) || entity != self.entity {
            return None;
        }
        self.trial.as_ref()?.cosine(direction, distance, form).ok()
    }

    /// The search in the body's own world, meeting the map's categories of
    /// the cast's ray profile.
    fn landing_point(
        &mut self,
        site: Site,
        entity: u32,
        search: &LandingSearch,
        profile: Option<u64>,
    ) -> Option<Option<[f64; 3]>> {
        if !self.is_player_site(site) || entity != self.entity {
            return None;
        }
        let category = self.map_rays.as_deref()?.map_mask(profile);
        self.trial.as_ref()?.landing(category, search).ok()
    }

    /// The push-out in the body's own world.
    fn make_room(
        &self,
        site: Site,
        place: [f32; 3],
        capsule: PlacedCapsule,
        profile: Option<u64>,
    ) -> Option<Option<[f32; 3]>> {
        if !self.is_player_site(site) {
            return None;
        }
        let map = self.map_rays.as_deref()?;
        let filter = SceneFilter {
            mask: map.map_mask(profile),
            bodies: map.body_mask(profile),
            group: 0,
            skip_mask: false,
        };
        self.trial.as_ref()?.make_room(place, capsule, filter).ok()
    }

    /// The map's areas ([`Self::volumes`]): the capture area aura's `0F00`
    /// asks whether the body stands in its point's (`vm/residency.rs`).
    fn in_entity_volume(&self, _site: Site, entity: u32, position: [f64; 3]) -> Option<bool> {
        self.volumes.as_ref()?.contains(entity, position)
    }

    /// The walk in the body's own world.
    fn ground_walk(
        &self,
        site: Site,
        walk: &GroundWalk,
        sphere_profile: Option<u64>,
        ray_profile: Option<u64>,
    ) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        let map = self.map_rays.as_deref()?;
        let (sphere, ray) = (map.map_mask(sphere_profile), map.map_mask(ray_profile));
        self.trial.as_ref()?.ground_walk(sphere, ray, walk).ok()
    }

    /// The ray in the body's own world, with the zones its mover knows.
    fn fatal_drop(&self, site: Site, start: [f64; 3], end: [f64; 3]) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        self.trial
            .as_ref()?
            .fatal_drop(start, end)
            .ok()
            .map(|point| point.is_some())
    }

    /// The body's team from its filter bits; the others' as listed. Its
    /// controller without a listed body (a free-for-all lists none) has
    /// the body's.
    fn entity_team(&self, site: Site, entity: u32) -> Option<i64> {
        if !self.is_player_site(site) {
            return None;
        }
        let own = team_from_filter(self.body_filter);
        if entity == self.entity {
            return Some(own);
        }
        self.targets
            .as_deref()
            .and_then(|bodies| crate::vm::listed_team(bodies, entity))
            .or_else(|| (valid_entity(entity) && entity == self.controller).then_some(own))
    }

    fn target_candidates(&self, site: Site) -> Option<&[TargetCandidate]> {
        self.is_player_site(site)
            .then_some(self.targets.as_deref())
            .flatten()
    }

    fn seen_bodies(&self, site: Site) -> Option<SeenBodies<'_>> {
        self.is_player_site(site)
            .then_some(self.seen.as_deref())
            .flatten()
            .map(SeenBodies::Rewound)
    }

    fn surroundings(&self, site: Site) -> Option<&Surroundings> {
        self.is_player_site(site)
            .then_some(self.surroundings.as_deref())
            .flatten()
    }

    fn map_rays(&self) -> Option<&dyn MapRays> {
        self.map_rays.as_deref()
    }

    fn placement_sight_target(
        &self,
        site: Site,
        target: u32,
        hardpoint: Option<u64>,
        normal: [f32; 3],
    ) -> Option<[f32; 3]> {
        if !self.is_player_site(site) {
            return None;
        }
        if let Some(point) = hardpoint.and_then(|point| self.hardpoint(site, target, point)) {
            return Some(point.map(|lane| lane as f32));
        }
        if target == self.entity {
            return self
                .eye(site, target)
                .map(|(point, _)| point.map(|lane| lane as f32));
        }
        // Other bodies need their native eye data, not capsule height.
        // Decline rather than substituting the feet or a guessed eye.
        if self.listed(target).is_some() {
            return None;
        }
        let point = self.map_entity(target)?.position.map(|lane| lane as f32);
        Some(std::array::from_fn(|axis| point[axis] + normal[axis]))
    }

    fn body_on_fire(&mut self, site: Site, entity: u32) -> Option<bool> {
        self.related_entity(site, EntityRelation::CurrentPossessor, entity)
            .map(|_| self.controller_on_fire)
    }

    fn parent_translation_velocity(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
        let parent = if entity == self.entity {
            self.movement.parent.map_or(0, |parent| parent.entity)
        } else {
            self.listed(entity)
                .and_then(|body| body.movement_parent)
                .unwrap_or(0)
        };
        if !valid_entity(parent) {
            return Some([0.0; 3]);
        }
        self.entity_translation_velocities
            .as_deref()?
            .iter()
            .find_map(|(source, velocity)| (*source == parent).then_some(*velocity))
    }

    fn hero_body(&self, _site: Site, hero: u64) -> Option<u64> {
        self.graphs.hero_body(hero)
    }

    /// This hero body's component 123 and its controller's selected hero
    /// (component 75). A bundle's template hero is not evidence that an
    /// arbitrary entity has either component: foreign bodies/NPCs stay unknown.
    /// PlayerWorld currently runs actual hero bodies, not generic actors.
    fn entity_hero(&self, site: Site, entity: u32) -> Option<Option<u64>> {
        if !self.is_player_site(site) {
            return None;
        }
        // Component 75 has no template data class (ElimName.md, pass 2;
        // owindex.component(75)). These server-only AI entities get no
        // runtime hero component: only the participant is given one.
        // Their exact definition supplies component 123's presence. A
        // present 123 still needs its runtime resource; never borrow ours.
        if let Some(ai) = self.ai.filter(|ai| ai.entity == entity) {
            return match ai.has_component_123(self.graphs.ai_definitions()) {
                Some(false) => Some(None),
                _ => None,
            };
        }
        let controller = valid_entity(self.controller)
            && self.controller != self.entity
            && entity == self.controller;
        if controller {
            return Some((self.hero != 0).then_some(self.hero));
        }
        if entity != self.entity {
            // Another body's is what its create published, its component 123.
            return self.listed(entity)?.published_hero;
        }
        let body = self.graphs.bodies().get(&self.body?)?;
        let hero = body.hero.as_deref().and_then(lucy_core::guid::parse_guid)?;
        (hero == self.hero).then_some((hero != 0).then_some(hero))
    }

    fn related_entity(&mut self, site: Site, relation: EntityRelation, entity: u32) -> Option<u32> {
        if relation == EntityRelation::MovementParent {
            return if entity == self.entity {
                Some(self.movement.parent.map_or(0, |parent| parent.entity))
            } else {
                crate::vm::listed_relation(self.targets.as_deref().unwrap_or(&[]), relation, entity)
            };
        }
        // A spawned actor's retained caster controller does not possess
        // that actor. Foreign relations come from the published bodies,
        // its controller's from its own once a player has taken it over.
        if self.actor_owner.is_some() && entity != self.entity {
            return match (relation, self.bodies) {
                (EntityRelation::PossessedBody, Some(bodies)) if entity == self.controller => {
                    Some(bodies.primary().unwrap_or(0))
                }
                (EntityRelation::CurrentBody, Some(bodies)) if entity == self.controller => {
                    Some(bodies.current().unwrap_or(0))
                }
                _ => crate::vm::listed_relation(self.targets.as_deref()?, relation, entity),
            };
        }
        if entity == self.entity && self.actor_owner.is_some() {
            return match relation {
                EntityRelation::Owner => self.actor_owner,
                EntityRelation::Shooter => Some(self.projectile_shooter.unwrap_or(0)),
                EntityRelation::ShotCreator => Some(self.shot_creator.unwrap_or(0)),
                // It has no component 44; nobody possesses it until a player
                // takes it over.
                _ => relation.possession(
                    entity,
                    Some(self.controller),
                    self.bodies.unwrap_or_default(),
                ),
            };
        }
        if !self.is_player_site(site)
            || !valid_entity(self.controller)
            || self.controller == self.entity
        {
            return None;
        }
        // The client's readings (`EntityRelation`): this body, its
        // controller and its AI entity, and the other bodies the match
        // lists.
        let ai = self.ai.map(|ai| ai.entity);
        let known = entity == self.entity || entity == self.controller || Some(entity) == ai;
        match relation {
            // The controller, which the clients see possessing every
            // player's body. Assumption for an AI hero's body: whether
            // retail's current possessor was its AI entity is open.
            EntityRelation::CurrentPossessor if entity == self.entity => relation.possession(
                entity,
                Some(self.controller),
                self.bodies.unwrap_or_default(),
            ),
            // His bodies aren't told yet: the listed ones may say.
            EntityRelation::PossessedBody | EntityRelation::CurrentBody
                if known && entity != self.entity && self.bodies.is_none() =>
            {
                crate::vm::listed_relation(self.targets.as_deref()?, relation, entity)
            }
            // The body's primary possessor (component 44): a human's
            // controller, an AI hero's AI entity (`crate::ai_definitions`).
            EntityRelation::Controller
            | EntityRelation::PossessedBody
            | EntityRelation::CurrentBody
                if known =>
            {
                let controller = if entity == self.entity {
                    ai.unwrap_or(self.controller)
                } else {
                    entity
                };
                relation.possession(entity, Some(controller), self.bodies.unwrap_or_default())
            }
            // Neither a body nor a controller has component 72.
            EntityRelation::Owner if known => Some(0),
            // A human's body has no AI entity. An AI hero's runs none of
            // its graphs yet (AiDefinitions.md, plan step 3), so the
            // requests the body makes of it (`STU_066B4605`) find none and
            // finish at once, as a human's do.
            EntityRelation::AiControlEntity if entity == self.entity => Some(0),
            // Another body the match lists: no owner.
            EntityRelation::Owner if self.listed(entity).is_some() => Some(0),
            // The others the listed bodies tell: another body's controller,
            // another controller's or player's body, a spawned entity's
            // owner.
            _ => crate::vm::listed_relation(self.targets.as_deref()?, relation, entity),
        }
    }

    /// Its own controller is a human player's; its AI entity has component
    /// 92 when its definition declares it (all 15 do); another listed
    /// body's as the match marks it ([`TargetCandidate::ai`]).
    fn controller_is_ai(&self, site: Site, entity: u32) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        if valid_entity(self.controller) && entity == self.controller {
            return Some(false);
        }
        if let Some(ai) = self.ai.filter(|ai| ai.entity == entity) {
            return Some(ai.has_component_92(self.graphs.ai_definitions()));
        }
        self.targets
            .as_deref()?
            .iter()
            .find(|body| body.controller == Some(entity))
            .map(|body| body.ai)
    }

    /// The profile of the body's own AI (none for a human's body: the
    /// graphs' fallback), or of another listed body's.
    fn ai_parameter(&mut self, site: Site, entity: u32, identifier: u64) -> Option<Option<f64>> {
        if !self.is_player_site(site) {
            return None;
        }
        let definitions = self.graphs.ai_definitions();
        let ai = self.ai.map(|ai| ai.entity);
        if entity == self.entity || entity == self.controller || Some(entity) == ai {
            return Some(self.ai.and_then(|ai| ai.parameter(definitions, identifier)));
        }
        self.targets
            .as_deref()?
            .iter()
            .find(|body| body.entity == entity || body.controller == Some(entity))
            .map(|body| body.ai_parameter(definitions, identifier))
    }

    fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        match config.get("$")?.as_str()? {
            "STU_1FF67CA6" => Some(Value::Entity(self.entity)),
            // Whether the body's primary possessor (`STU_DB742151` of the
            // owner) has component 92: a human player's controller has
            // not; an AI hero's AI entity has.
            "STU_D3EB8D87" if is_own_controller(config.get("m_00903303")) => {
                Some(Value::Bool(self.ai.is_some_and(|ai| {
                    ai.has_component_92(self.graphs.ai_definitions())
                })))
            }
            // The body's knockback scale (the mover's mod 26, as the match
            // gives it): Rocket Punch's victim graph `0D07` scales its
            // push by it (rid54's velocity action, after rid46/rid61;
            // `refs/reports/UpstreamPort.md` A7).
            "STU_ABE57332" if self.is_player_site(site) && is_owner(config.get("m_entity")) => {
                self.knockback_scale.map(Value::Float)
            }
            "STU_310D6529" => {
                const THROTTLE_UNIT: f32 = 1.0 / 127.0;
                let [right, forward] = self
                    .throttles
                    .map(|byte| f64::from(f32::from(byte) * THROTTLE_UNIT));
                Some(Value::Vector([right, forward, 0.0]))
            }
            "STU_37F20D24" => Some(Value::Asset(self.mode)),
            "STU_A3DEF368"
                if self
                    .graphs
                    .mode_variables(self.mode, self.ruleset)
                    .is_some() =>
            {
                Some(Value::Entity(GAME_MODE_ENTITY))
            }
            "STU_4A101787" => Some(Value::Bool(false)),
            // See `assumption`.
            "STU_082FA44E" => self.graphs.tunables().value(config).map(Value::Float),
            // See `assumption`.
            "STU_ED45C5E8" if self.is_player_site(site) => Some(Value::Array(Vec::new())),
            // Does an entity pass a filter (teams, tags): the forms the
            // evaluator can't compute answer false, as
            // `ow174/game/script/driver.py` does.
            "STU_AC829876" if self.is_player_site(site) => Some(Value::Bool(false)),
            // IsTutorial (CE8580): whether the mode is the Tutorial
            // (`SceneWorld.native` in leafall903/ORPHEUS, commit c239a84).
            "STU_A77AC2AC" if native_shape(config, "STU_A77AC2AC", None) => {
                Some(Value::Bool(self.mode == TUTORIAL_MODE))
            }
            _ => None,
        }
    }
}

impl PlayerWorld {
    /// A world for the body `entity` that `controller` possesses, standing
    /// still at the origin with no health pools and no target tags.
    pub fn new(
        graphs: Arc<GraphStore>,
        controller: u32,
        entity: u32,
        body_filter: u64,
        mode: u64,
        hero: u64,
    ) -> Self {
        Self {
            body: graphs.hero_body(hero),
            graphs,
            controller,
            entity,
            bodies: Some(BodyPossession::same(Some(entity))),
            ai: None,
            body_filter,
            position: [0.0; 3],
            velocity: [0.0; 3],
            model_lift: 0.0,
            model_transform: None,
            eye_height: None,
            eye_offset: 0.0,
            movement: Movement::default(),
            movement_fresh: false,
            speed_scale: None,
            knockback_scale: None,
            trial: None,
            throttles: [0; 2],
            mode,
            ruleset: 0,
            mode_random: None,
            mode_overtime: false,
            team_sizes: Vec::new(),
            hero,
            vitals: Vitals::empty(),
            pool_types_known: false,
            target_tags: None,
            target_tag_effects: TargetTags::default(),
            map_rays: None,
            map_tags: None,
            volumes: None,
            map_variables: None,
            entity_translation_velocities: None,
            controller_on_fire: false,
            targets: None,
            seen: None,
            surroundings: None,
            pickups: None,
            victim_tags: None,
            unknowns: Unknowns::for_build(),
            cosmetics: Cosmetics::default(),
            outbox: Vec::new(),
            ends: Vec::new(),
            updates: Vec::new(),
            criteria: Vec::new(),
            voice: VoiceState::default(),
            voices: Vec::new(),
            health_changes: Vec::new(),
            aura_changes: Vec::new(),
            tracked_stats: Vec::new(),
            environment_credits: Vec::new(),
            revive: false,
            possessions: Vec::new(),
            next_dummy: None,
            dummies: Vec::new(),
            scopes: Vec::new(),
            parent_writes: Vec::new(),
            plays: Vec::new(),
            knockbacks: Vec::new(),
            actor_owner: None,
            projectile_shooter: None,
            shot_creator: None,
            projectile_speed: 1.0,
            entity_changes: Vec::new(),
            created_entities: BTreeMap::new(),
            body_moves: Vec::new(),
            effects: BodyEffects::default(),
        }
    }

    pub fn take_entity_changes(&mut self) -> Vec<EntityChange> {
        std::mem::take(&mut self.entity_changes)
    }

    /// The health changes the body's graphs made since the last call, in
    /// order.
    pub fn take_health_changes(&mut self) -> Vec<HealthChange> {
        std::mem::take(&mut self.health_changes)
    }

    /// The tags the body's states add and suppress now, when a tag came or
    /// went since the last call ([`TargetTags::take_change`]).
    pub fn take_target_tag_change(&mut self) -> Option<TargetTagLists> {
        self.target_tag_effects.take_change()
    }

    /// The aura changes the body's graphs made since the last call, in
    /// order.
    pub fn take_aura_changes(&mut self) -> Vec<AuraChange> {
        std::mem::take(&mut self.aura_changes)
    }

    /// Possession pushes and releases since the last call, in graph order.
    pub fn take_possession_changes(&mut self) -> Vec<PossessionChange> {
        std::mem::take(&mut self.possessions)
    }

    /// The stats the body's graphs counted since the last call, in order.
    pub fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        std::mem::take(&mut self.tracked_stats)
    }

    /// Who the body's graphs named its environment kill credits since the
    /// last call (`STU_545AB3B8`), in order.
    pub fn take_environment_credits(&mut self) -> Vec<EnvironmentCredit> {
        std::mem::take(&mut self.environment_credits)
    }

    /// Whether a graph revived the body since the last call.
    pub fn take_revive(&mut self) -> bool {
        std::mem::take(&mut self.revive)
    }

    /// The dummy bots the body's graphs made or removed since the last
    /// call, in order, for the match to make or remove.
    pub fn take_dummy_changes(&mut self) -> Vec<DummyChange> {
        std::mem::take(&mut self.dummies)
    }

    /// The scope instances the body's scope states opened or closed since
    /// the last call, in order, for the match to carry out in the targets'
    /// components.
    pub fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        std::mem::take(&mut self.scopes)
    }

    /// The variables the body's scope instances set in their scope states'
    /// instances since the last call, in order, for the match to set.
    pub fn take_parent_writes(&mut self) -> Vec<ParentWrite> {
        std::mem::take(&mut self.parent_writes)
    }

    /// The graphs the body's ability graphs played on other bodies since
    /// the last call, in order, for the match to play in their scripts.
    pub fn take_play_requests(&mut self) -> Vec<PlayRequest> {
        std::mem::take(&mut self.plays)
    }

    /// The knockbacks the body's graphs reported since the last call, in
    /// order, for the match's knockback credit.
    pub fn take_knockbacks(&mut self) -> Vec<Knockback> {
        std::mem::take(&mut self.knockbacks)
    }

    /// Body placements the graphs requested since the last call, in order.
    pub fn take_body_moves(&mut self) -> Vec<BodyMove> {
        std::mem::take(&mut self.body_moves)
    }

    /// The game messages the body sent other entities since the last call,
    /// in order (`Match.queue_body_message` in `ow174/game/match.py`); the
    /// recipient takes each with `Component::receive_message`.
    pub fn take_messages(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.outbox)
    }

    /// The ends of the body's persistent sends to other entities since the
    /// last call, in order, for the match to route with its messages.
    pub fn take_message_ends(&mut self) -> Vec<MessageEnd> {
        std::mem::take(&mut self.ends)
    }

    /// The body's persistent sends' new parameters since the last call.
    pub fn take_message_updates(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.updates)
    }

    /// The criteria the body's graphs raised on it or its controller since
    /// the last call.
    pub fn take_criteria(&mut self) -> Vec<RaisedCriteria> {
        std::mem::take(&mut self.criteria)
    }

    /// The line the body says at world tick `tick` for a criteria its graphs
    /// raised ([`Self::take_criteria`]), if its voice set answers it now.
    pub fn answer_criteria(&mut self, raised: RaisedCriteria, tick: u32) -> Option<VoiceLine> {
        let set = self.graphs.voice_sets().for_body(self.body?);
        self.voice.answer(set, self.entity, raised, tick)
    }

    /// The lines the body's voice stimulus states said since the last call.
    pub fn take_voices(&mut self) -> Vec<VoiceLine> {
        std::mem::take(&mut self.voices)
    }

    /// Whether a line aimed at `target` is the body's to say: the body
    /// itself, or its controller or AI entity (which have no voice set; the
    /// voice is their possessed body's).
    fn speaks_for(&self, target: u32) -> bool {
        target == self.entity
            || (valid_entity(self.controller) && target == self.controller)
            || self.ai.is_some_and(|ai| ai.entity == target)
    }

    fn is_player_site(&self, site: Site) -> bool {
        site.entity == self.entity && valid_entity(self.entity)
    }

    /// Where `entity` stands: this body, one the match lists or runs for a
    /// listed body, one a graph of this body created in this command
    /// (`created_entities`), or a tagged placeable.
    fn place_of(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some(self.position);
        }
        crate::vm::listed_position(self.targets.as_deref().unwrap_or(&[]), entity)
            .or_else(|| self.created_entities.get(&entity).copied())
            .or_else(|| self.map_entity(entity).map(|placed| placed.position))
    }

    /// A body the match lists this tick.
    fn listed(&self, entity: u32) -> Option<&TargetCandidate> {
        self.targets
            .iter()
            .flatten()
            .find(|body| body.entity == entity)
    }

    /// Its own model's position: the feet plus `frame`'s up times the
    /// model lift, in f32 as 0x7FF789B6E110 adds them.
    fn model_position(&self, frame: &crate::expr::EntityTransform) -> [f64; 3] {
        if self.model_lift == 0.0 {
            return self.position;
        }
        std::array::from_fn(|axis| {
            f64::from(self.position[axis] as f32 + frame.rows[axis][1] as f32 * self.model_lift)
        })
    }

    /// Install the one shared current-entity snapshot. Creation positions
    /// are only a same-command bridge until registry admission; an old
    /// creator cache must not keep a retired or rejected entity alive.
    pub fn install_foreign_snapshot(
        &mut self,
        variables: &Arc<[(u32, Variables)]>,
    ) -> Option<Arc<[(u32, Variables)]>> {
        let pending = &self.entity_changes;
        self.created_entities.retain(|entity, _| {
            variables.iter().any(|(current, _)| current == entity)
                || pending.iter().any(|change| {
                    matches!(change, EntityChange::Create { entity: created, .. } if created == entity)
                })
        });
        self.map_variables.replace(Arc::clone(variables))
    }

    /// A tagged placeable of the map.
    fn map_entity(&self, entity: u32) -> Option<&TaggedEntity> {
        self.map_tags.as_ref()?.get(entity)
    }
}

/// `{"$": "STU_B5A0CAF0"}` (the owner), optionally with a zero
/// `m_EE729DCB`.
fn is_owner(config: Option<&Json>) -> bool {
    config.and_then(Json::as_object).is_some_and(|fields| {
        fields.get("$").and_then(Json::as_str) == Some("STU_B5A0CAF0")
            && fields.iter().all(|(key, value)| match key.as_str() {
                "$" => true,
                "m_EE729DCB" => value.as_u64() == Some(0),
                _ => false,
            })
    })
}

/// `STU_DB742151` (the controller) of the owner.
fn is_own_controller(config: Option<&Json>) -> bool {
    config.is_some_and(|config| {
        native_shape(config, "STU_DB742151", Some("m_entity")) && is_owner(config.get("m_entity"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: u32 = 0xa000_0101;
    const CONTROLLER: u32 = 0xa000_0001;

    fn body(entity: u32, team: Option<u8>, feet: [f64; 3]) -> TargetCandidate {
        TargetCandidate {
            published_hero: None,
            entity,
            velocity: None,
            possession: BodyPossession::same(Some(entity)),
            team,
            dead: false,
            filter: (0x80_0000 << team.unwrap_or(4)) | 0x1_0041,
            controller: Some(entity & !0xff),
            player: Some(entity & !0xff),
            ai: false,
            ai_control: None,
            feet,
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
        }
    }

    #[test]
    fn actor_foreign_controllers_resolve_only_their_published_bodies() {
        const ACTOR: u32 = 0x8f01_2345;
        const CASTER_CONTROLLER: u32 = 0xa000_fa10;
        const CASTER_BODY: u32 = 0xa000_1327;
        const CASTER_PLAYER: u32 = 0xa000_33a8;
        const SHOOTER: u32 = 0xa000_8185;
        const UNLISTED: u32 = 0xa000_7790;
        let graphs =
            GraphStore::from_json(br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#)
                .unwrap();
        let mut world = PlayerWorld::new(
            Arc::new(graphs),
            CASTER_CONTROLLER,
            ACTOR,
            0x0004_0001,
            0,
            0,
        );
        // A spawned actor starts possessed by nobody.
        world.bodies = None;
        world.projectile_shooter = Some(SHOOTER);
        world.targets = Some(vec![TargetCandidate {
            controller: Some(CASTER_CONTROLLER),
            player: Some(CASTER_PLAYER),
            ..body(CASTER_BODY, Some(0), [0.0; 3])
        }]);
        let site = Site {
            entity: ACTOR,
            instance: 1,
            graph: 42,
            node: None,
        };
        // Explicit unrelated IDs prohibit a participant-prefix/body+1 shortcut.
        // A non-pet actor has the same foreign queries and native null Owner.
        for owner in [CASTER_CONTROLLER, 0] {
            world.actor_owner = Some(owner);
            assert_eq!(
                world.related_entity(site, EntityRelation::Owner, ACTOR),
                Some(owner)
            );
            assert_eq!(
                world.related_entity(site, EntityRelation::Shooter, ACTOR),
                Some(SHOOTER)
            );
            assert_eq!(
                world.related_entity(site, EntityRelation::Controller, ACTOR),
                Some(0)
            );
            assert_eq!(
                world.related_entity(site, EntityRelation::CurrentPossessor, ACTOR),
                Some(0)
            );
            for controller in [CASTER_CONTROLLER, CASTER_PLAYER] {
                assert_eq!(
                    world.related_entity(site, EntityRelation::PossessedBody, controller),
                    Some(CASTER_BODY),
                );
            }
            assert_eq!(
                world.related_entity(site, EntityRelation::Controller, CASTER_BODY),
                Some(CASTER_CONTROLLER),
            );
            assert_eq!(
                world.related_entity(site, EntityRelation::CurrentPossessor, CASTER_BODY),
                Some(CASTER_CONTROLLER),
            );
            // The enemy test counts an owned entity as its owner: D.Va's
            // Self-Destruct (`0B2F` pos8) asks her controller's team.
            assert_eq!(world.entity_team(site, CASTER_CONTROLLER), Some(0));
            assert_eq!(world.entity_team(site, CASTER_PLAYER), Some(0));
            assert_eq!(world.entity_team(site, UNLISTED), None);
            // A body has no component 44; whether another entity has one is
            // unknown.
            assert_eq!(
                [EntityRelation::PossessedBody, EntityRelation::CurrentBody]
                    .map(|relation| world.related_entity(site, relation, CASTER_BODY)),
                [Some(0), Some(0)]
            );
            assert_eq!(
                world.related_entity(site, EntityRelation::PossessedBody, UNLISTED),
                None
            );
        }
        world.targets = None;
        assert_eq!(
            world.related_entity(site, EntityRelation::PossessedBody, CASTER_CONTROLLER),
            None,
        );
    }

    /// The match knows where a projectile is (Sombra's beacon in flight);
    /// the place an entity was created at counts only until it lists it.
    #[test]
    fn an_entity_the_match_runs_stands_where_the_match_says() {
        const BEACON: u32 = 0x8001_0000;
        let graphs =
            GraphStore::from_json(br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#)
                .unwrap();
        let mut world = PlayerWorld::new(Arc::new(graphs), CONTROLLER, BODY, 0x0004_0001, 0, 0);
        let site = Site {
            entity: BODY,
            instance: 1,
            graph: 0x0c19,
            node: None,
        };
        world.targets = Some(vec![body(BODY, Some(0), [0.0; 3])]);
        assert_eq!(world.entity_position(site, BEACON), None);
        assert_eq!(World::position(&mut world, BEACON), [0.0; 3]);
        world.created_entities.insert(BEACON, [1.0, 2.0, 3.0]);
        assert_eq!(world.entity_position(site, BEACON), Some([1.0, 2.0, 3.0]));
        world.targets.as_mut().unwrap()[0].spawned = vec![crate::vm::OwnedEntity {
            entity: BEACON,
            projectile: true,
            position: [4.0, 5.0, 6.0],
            health: None,
        }];
        assert_eq!(world.entity_position(site, BEACON), Some([4.0, 5.0, 6.0]));
        assert_eq!(World::position(&mut world, BEACON), [4.0, 5.0, 6.0]);
    }

    #[test]
    fn retained_bodies_read_the_controllers_actual_possession() {
        let graphs =
            GraphStore::from_json(br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#)
                .unwrap();
        let mut world = PlayerWorld::new(Arc::new(graphs), CONTROLLER, BODY, 0, 0, 0);
        let site = Site {
            entity: BODY,
            instance: 1,
            graph: 42,
            node: None,
        };
        const MECH: u32 = 0x9000_0001;
        for current in [Some(BODY), Some(MECH), None, Some(BODY)] {
            world.bodies = Some(BodyPossession::new(current, Some(BODY)));
            let possessor = if current == Some(BODY) { CONTROLLER } else { 0 };
            assert_eq!(
                world.related_entity(site, EntityRelation::CurrentPossessor, BODY),
                Some(possessor)
            );
            // DB742151 uses the primary reverse table, not the current one.
            assert_eq!(
                world.related_entity(site, EntityRelation::Controller, BODY),
                Some(CONTROLLER)
            );
            assert_eq!(
                world.related_entity(site, EntityRelation::PossessedBody, CONTROLLER),
                Some(BODY)
            );
            assert_eq!(
                world.related_entity(site, EntityRelation::CurrentBody, CONTROLLER),
                Some(current.unwrap_or(0))
            );
            assert_eq!(world.entity_exists(site, BODY), Some(true));
        }
        world.actor_owner = Some(CONTROLLER);
        world.bodies = Some(BodyPossession::default());
        assert_eq!(
            world.related_entity(site, EntityRelation::Controller, BODY),
            Some(0)
        );
        world.bodies = Some(BodyPossession::new(Some(MECH), Some(BODY)));
        // With no body listed yet, as on the frame it is taken over.
        assert_eq!(
            [EntityRelation::PossessedBody, EntityRelation::CurrentBody]
                .map(|relation| world.related_entity(site, relation, CONTROLLER)),
            [Some(BODY), Some(MECH)]
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::Controller, BODY),
            Some(CONTROLLER)
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::CurrentPossessor, BODY),
            Some(0)
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::Owner, BODY),
            Some(CONTROLLER)
        );
        // Before adoption an actor has no local C44 context. Its owner's
        // pointers come from the canonical bodies, not from the actor id.
        const ACTOR: u32 = 0x8800_0014;
        world.entity = ACTOR;
        world.bodies = None;
        world.targets = Some(vec![TargetCandidate {
            controller: Some(CONTROLLER),
            player: Some(CONTROLLER),
            possession: BodyPossession::new(Some(MECH), Some(BODY)),
            ..body(BODY, Some(0), [0.0; 3])
        }]);
        let site = Site {
            entity: ACTOR,
            ..site
        };
        assert_eq!(
            world.related_entity(site, EntityRelation::Controller, ACTOR),
            Some(0)
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::CurrentPossessor, ACTOR),
            Some(0)
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::PossessedBody, CONTROLLER),
            Some(BODY)
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::CurrentBody, CONTROLLER),
            Some(MECH)
        );
    }

    #[test]
    fn self_revival_keeps_workshop_support_but_declines_explicit_placement() {
        let graphs =
            GraphStore::from_json(br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#)
                .unwrap();
        let mut world = PlayerWorld::new(Arc::new(graphs), CONTROLLER, BODY, 0, 0, 0);
        let site = Site {
            entity: BODY,
            instance: 1,
            graph: 0x0c8e,
            node: None,
        };
        for placement in [
            RevivePlacement {
                position: Some([1.0, 2.0, 3.0]),
                heading: None,
            },
            RevivePlacement {
                position: None,
                heading: Some(90.0),
            },
        ] {
            assert!(!world.revive(site, BODY, placement));
            assert!(!world.take_revive());
        }
        assert!(!world.revive(site, CONTROLLER, RevivePlacement::default()));
        assert!(!world.take_revive());
        assert!(world.revive(site, BODY, RevivePlacement::default()));
        assert!(world.take_revive());
        assert!(!world.take_revive());
    }

    /// The body's own facts come from its world; other bodies' from the
    /// match's list; anything else stays unknown.
    #[test]
    fn entity_answers_come_from_the_body_and_the_listed_bodies() {
        use crate::vm::{Component, MAX_INIT_WORK, Root};
        use serde_json::json;

        const HERO: u64 = 0x02e0_0000_0000_006e;
        const DEFINITION: u64 = 0x0400_0000_0000_03cf;
        let graphs = GraphStore::from_json(
            br#"{"version":1,"graphs":[{"index":42,"items":2,"nodes":[
                {"pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
                 "state":null,"client_only":false,"server_only":false,"fields":{
                    "m_outPlug":{"$":"Plug","links":[[1,"m_beginPlug"]],"m_FF3DAF1E":[]}}},
                {"pos":1,"class":"STUStatescriptState","uid":1,"rid":1,"remote":-1,
                 "state":0,"client_only":false,"server_only":false,
                 "fields":{"m_2BBEEAB8":true}}
            ],"states":[1],"entries":[0],"remote":[],"sync_vars":[],"containers":{},
              "unknown_nodes":[],"fields":{},"header":{"m_nodesBitCount":2,
                "m_statesBitCount":1,"m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1}}],
            "bodies":{"0x04000000000003CF":{"hero":"0x02E000000000006E",
                "name":"Hero","manager":null,"weapons":[],"graphs":[]}},"missing":[]}"#,
        )
        .unwrap()
        .with_ai_definitions(Arc::new(
            crate::ai_definitions::AiDefinitions::from_json(
                br#"{"heroes":{},"definitions":{
                    "0x04000000000011F4":{"component_92":true,"component_123":false,
                        "difficulty_profiles":{}},
                    "0x04000000000011F5":{"component_92":true,"component_123":true,
                        "difficulty_profiles":{}}
                },"profiles":{}}"#,
            )
            .unwrap(),
        ));
        // Team 1's filter bit, with the player bit.
        let filter = 0x0004_0001 | (0x80_0000 << 1);
        let mut world = PlayerWorld::new(Arc::new(graphs), CONTROLLER, BODY, filter, 0, HERO);
        world.position = [1.0, 2.0, 3.0];
        world.movement.yaw = 16384;
        world.movement.pitch = -100;
        world.targets = Some(vec![
            body(BODY, Some(1), [1.0, 2.0, 3.0]),
            body(0xa000_0102, Some(0), [4.0, 0.0, 4.0]),
            body(0xa000_0103, None, [5.0, 0.0, 5.0]),
        ]);
        let site = Site {
            entity: BODY,
            instance: 1,
            graph: 42,
            node: None,
        };
        {
            use crate::expr::{EntityTransform, ModelAttachmentPoint, ModelFrames};
            let root = EntityTransform {
                rows: [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
                translation: [4.0, 0.0, 4.0],
            };
            let listed = &mut world.targets.as_mut().unwrap()[1];
            listed.transform = Some(root);
            listed.model_frames = Some(Arc::new(ModelFrames::from_bones(
                7,
                BTreeMap::from([(
                    7,
                    EntityTransform {
                        translation: [1.0, 2.0, 3.0],
                        ..EntityTransform::IDENTITY
                    },
                )]),
                BTreeMap::from([(
                    42,
                    ModelAttachmentPoint {
                        bone: 7,
                        translation: [0.0, 1.0, 0.0],
                    },
                )]),
            )));
            assert_eq!(
                world.entity_transform(site, 0xa000_0102, Some(0), None),
                Some(root)
            );
            assert_eq!(
                world
                    .entity_transform(site, 0xa000_0102, Some(7), None)
                    .unwrap()
                    .translation,
                [7.0, 2.0, 3.0]
            );
            assert_eq!(
                world
                    .entity_transform(site, 0xa000_0102, None, Some(42))
                    .unwrap()
                    .translation,
                [7.0, 3.0, 3.0]
            );
            assert_eq!(
                world.entity_transform(site, 0xa000_0102, Some(99), None),
                None
            );
            assert_eq!(
                world.entity_transform(site, 0xa000_0102, None, Some(99)),
                None
            );
            assert_eq!(world.entity_transform(site, 0xa000_ffff, None, None), None);
            let own = EntityTransform {
                rows: [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
                translation: world.position,
            };
            world.model_transform = Some(own);
            assert_eq!(world.entity_transform(site, BODY, None, None), Some(own));
            world.model_transform = None;
            // Reinhardt settling onto the Practice Range's step: springs
            // at steps 24379 and 24145 of [-2.8, 1] above feet 1.013671875.
            // The client cast his barrier's ground drop from 3.0408080
            // (two metres above his model).
            let position = world.position;
            world.position = [54.594_726_562_5, 1.013_671_875, 43.641_601_562_5];
            let decode = |steps: f32| (1.0_f32 + 2.8) * (steps / 32_768.0) - 2.8;
            world.model_lift = decode(24_379.0) - decode(24_145.0);
            let lifted = world.entity_transform(site, BODY, None, None).unwrap();
            assert_eq!(lifted.translation[1] as f32 + 2.0, 3.040_808);
            assert_eq!(lifted.translation[0], 54.594_726_562_5);
            world.model_lift = 0.0;
            world.position = position;
            let listed = &mut world.targets.as_mut().unwrap()[1];
            listed.transform = None;
            listed.model_frames = None;
        }
        let definition = 0x0400_0000_0000_1f0e;
        let anchor = world
            .create_entity(
                site,
                EntityCreation {
                    definition,
                    ..EntityCreation::default()
                },
            )
            .unwrap();
        assert_eq!(world.entity_position(site, anchor), Some([1.0, 2.0, 3.0]));
        assert_eq!(world.entity_exists(site, anchor), Some(true));
        assert_eq!(
            world.take_entity_changes(),
            [EntityChange::Create {
                entity: anchor,
                source: site,
                creation: EntityCreation {
                    definition,
                    position: Some([1.0, 2.0, 3.0]),
                    ..EntityCreation::default()
                },
                hero: HERO,
                team: 1,
                owner: CONTROLLER,
            }]
        );
        assert!(world.destroy_entity(site, anchor));
        assert!(!world.destroy_entity(site, anchor));
        assert_eq!(world.entity_exists(site, anchor), Some(false));
        assert_eq!(world.entity_position(site, anchor), None);
        assert_eq!(world.take_entity_changes(), [EntityChange::Destroy(anchor)]);
        assert_eq!(
            world.parent_translation_velocity(site, BODY),
            Some([0.0; 3])
        );
        assert_eq!(world.eye(site, BODY), None);
        world.eye_height = Some(1.75);
        for offset in [0.0, -0.5, -0.75, 0.0] {
            assert!(world.set_eye_offset(site, BODY, offset));
            let eye = [1.0, 3.75 + offset, 3.0];
            assert_eq!(world.eye(site, BODY), Some((eye, [16384, -100])));
            assert_eq!(world.entity_eye_position(site, BODY), Some(eye));
            assert_eq!(world.eye(site, 0xa000_0102), None);
        }
        assert!(!world.set_eye_offset(site, 0xa000_0102, -1.0));
        assert!(!world.set_eye_offset(
            Site {
                entity: CONTROLLER,
                ..site
            },
            BODY,
            -1.0,
        ));
        assert_eq!(world.eye_offset, 0.0);
        world.movement.parent = Some(lucy_wire::entity::MovementParent {
            entity: 0x8000_0011,
            node: 0,
        });
        world.targets.as_mut().unwrap()[1].movement_parent = Some(0x8000_0022);
        assert_eq!(world.parent_translation_velocity(site, BODY), None);
        world.entity_translation_velocities = Some(Arc::from([
            (0x8000_0011, [1.0, 2.0, 3.0]),
            (0x8000_0022, [-4.0, 0.0, 6.0]),
        ]));
        for (entity, velocity) in [
            (BODY, [1.0, 2.0, 3.0]),
            (0xa000_0102, [-4.0, 0.0, 6.0]),
            (0xa000_0103, [0.0; 3]),
            (CONTROLLER, [0.0; 3]),
        ] {
            assert_eq!(
                world.parent_translation_velocity(site, entity),
                Some(velocity)
            );
        }
        for (entity, parent) in [
            (BODY, 0x8000_0011),
            (0xa000_0102, 0x8000_0022),
            (0xa000_0103, 0),
            (CONTROLLER, 0),
            (0x8000_0011, 0),
        ] {
            assert_eq!(
                world.related_entity(site, EntityRelation::MovementParent, entity),
                Some(parent)
            );
        }
        for entity in [BODY, CONTROLLER, 0xa000_0102] {
            assert_eq!(world.entity_exists(site, entity), Some(true));
        }
        // BF4B54..BF4B67: a valid handle absent from the native world is false.
        assert_eq!(world.entity_exists(site, 0xa000_0104), Some(false));
        assert_eq!(world.entity_exists(site, GAME_MODE_ENTITY), Some(false));
        assert_eq!(world.entity_position(site, BODY), Some([1.0, 2.0, 3.0]));
        assert_eq!(
            world.entity_position(site, 0xa000_0102),
            Some([4.0, 0.0, 4.0])
        );
        assert_eq!(world.entity_position(site, CONTROLLER), None);
        assert_eq!(world.entity_facing(site, BODY), Some([16384, -100]));
        assert_eq!(world.entity_facing(site, 0xa000_0102), Some([0, 0]));
        assert_eq!(world.entity_team(site, BODY), Some(1));
        assert_eq!(world.entity_team(site, 0xa000_0102), Some(0));
        // A free-for-all body lists no team.
        assert_eq!(world.entity_team(site, 0xa000_0103), None);
        // A listed body's controller is the one the match gives it; a body
        // has no owner (component 72).
        assert_eq!(
            world.related_entity(site, EntityRelation::Controller, 0xa000_0102),
            Some(0xa000_0100)
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::Owner, 0xa000_0102),
            Some(0)
        );
        assert_eq!(
            world.related_entity(site, EntityRelation::Controller, 0xa000_0104),
            None
        );
        let other_site = Site {
            entity: 0xa000_0102,
            ..site
        };
        assert_eq!(world.entity_exists(other_site, BODY), None);
        assert_eq!(world.entity_hero(site, CONTROLLER), Some(Some(HERO)));
        assert_eq!(world.entity_hero(site, BODY), Some(Some(HERO)));
        assert_eq!(world.entity_hero(site, 0xa000_0102), None);
        assert_eq!(world.entity_hero(site, 0xa000_0104), None);
        assert_eq!(world.hero_body(site, HERO), Some(DEFINITION));
        assert_eq!(world.hero_body(site, HERO + 1), None);
        // Another body's hero is the one its create published, or none.
        for published in [Some(Some(HERO + 1)), Some(None)] {
            let mut bodies = world.targets.clone().unwrap();
            let other = bodies
                .iter_mut()
                .find(|body| body.entity == 0xa000_0102)
                .unwrap();
            other.published_hero = published;
            let unpublished = world.targets.replace(bodies);
            assert_eq!(world.entity_hero(site, 0xa000_0102), published);
            world.targets = unpublished;
        }
        assert_eq!(world.entity_hero(other_site, BODY), None);

        let component = Component::start(
            Arc::clone(&world.graphs),
            BODY,
            Variables::from([
                (900, Value::Entity(BODY)),
                (901, Value::Entity(CONTROLLER)),
                (902, Value::Entity(0xa000_0104)),
            ]),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        let owner = json!({"$":"STU_B5A0CAF0","m_EE729DCB":0});
        let dynamic = |id| json!({"$":"STUConfigVarDynamic","m_identifier":id,"m_60DB8F99":1});
        let hero = |entity| {
            json!({
                "$":"STU_93DCDDFD","m_entity":entity,"m_resourceKey":null,"m_EE729DCB":0
            })
        };
        // Actual 01CA node 207: selected hero of the body's own primary
        // possessor, sent as 01A3.025's 005D parameter. No graph/site exception.
        for entity in [owner.clone(), dynamic(900)] {
            let nested = hero(json!({
                "$":"STU_DB742151","m_entity":entity,"m_EE729DCB":0
            }));
            assert_eq!(
                component.evaluate_state_config(1, 0, &nested, &mut world),
                Ok(Value::Asset(HERO))
            );
        }
        for entity in [owner, dynamic(901)] {
            assert_eq!(
                component.evaluate_state_config(1, 0, &hero(entity), &mut world),
                Ok(Value::Asset(HERO))
            );
        }
        assert_eq!(
            component.evaluate_state_config(1, 0, &hero(dynamic(902)), &mut world),
            Err(crate::expr::EvalError::UnsupportedConfig(
                "STU_93DCDDFD".into()
            ))
        );
        // The exact headless AI template lacks 123, and no runtime 75 is
        // injected into its server-only entity: native hero is known null,
        // independently of the ordinary controller's selected hero.
        const AI: u32 = 0x8000_7001;
        world.ai = Some(crate::ai_definitions::AiControl {
            entity: AI,
            definition: 0x0400_0000_0000_11f4,
            difficulty: crate::ai_definitions::EASY,
        });
        assert_eq!(
            world.related_entity(site, EntityRelation::Controller, BODY),
            Some(AI)
        );
        assert_eq!(world.entity_hero(site, AI), Some(None));
        assert_eq!(world.entity_hero(site, CONTROLLER), Some(Some(HERO)));
        let ai_primary = hero(json!({
            "$":"STU_DB742151","m_entity":dynamic(900),"m_EE729DCB":0
        }));
        assert_eq!(
            component.evaluate_state_config(1, 0, &ai_primary, &mut world),
            Ok(Value::Null)
        );
        // A template with 123 but no published resource, or an unknown
        // template, cannot be mistaken for known absence.
        for definition in [0x0400_0000_0000_11f5, 0x0400_0000_0000_ffff] {
            world.ai.as_mut().unwrap().definition = definition;
            assert_eq!(world.entity_hero(site, AI), None);
            assert_eq!(
                component.evaluate_state_config(1, 0, &ai_primary, &mut world),
                Err(crate::expr::EvalError::UnsupportedConfig(
                    "STU_93DCDDFD".into()
                ))
            );
        }
        world.ai = None;
        // Unknown body metadata (including a different actor definition)
        // cannot borrow the selected hero merely because this world knows it.
        for definition in [None, Some(DEFINITION + 1)] {
            world.body = definition;
            assert_eq!(world.entity_hero(site, BODY), None);
            assert_eq!(
                component.evaluate_state_config(
                    1,
                    0,
                    &hero(json!({"$":"STU_B5A0CAF0"})),
                    &mut world,
                ),
                Err(crate::expr::EvalError::UnsupportedConfig(
                    "STU_93DCDDFD".into()
                ))
            );
            assert_eq!(world.entity_hero(site, CONTROLLER), Some(Some(HERO)));
        }
        world.hero = 0;
        assert_eq!(world.entity_hero(site, CONTROLLER), Some(None));
        assert_eq!(
            component.evaluate_state_config(1, 0, &hero(dynamic(901)), &mut world),
            Ok(Value::Null)
        );

        // Ability graphs raise criteria on their own speaker too. Keep the
        // audience (including a bot recipient), but never speak for a
        // foreign source or target.
        let ability_site = Site {
            graph: 0x0b9e,
            ..site
        };
        let raised = RaisedCriteria {
            identifier: 0x0d80_0000_0000_1fdd,
            target: BODY,
            audience: Some(vec![BODY, 0x8000_8805]),
        };
        world.criteria(ability_site, raised.clone());
        let controller_line = RaisedCriteria {
            target: CONTROLLER,
            ..raised.clone()
        };
        world.criteria(ability_site, controller_line.clone());
        world.criteria(
            Site {
                entity: 0xa000_0102,
                ..ability_site
            },
            raised.clone(),
        );
        world.criteria(
            ability_site,
            RaisedCriteria {
                target: 0xa000_0102,
                ..raised.clone()
            },
        );
        assert_eq!(world.take_criteria(), [raised, controller_line]);
        assert!(world.take_criteria().is_empty());
    }

    #[test]
    fn published_actor_existence_follows_membership_not_health_or_creator_cache() {
        let graphs =
            GraphStore::from_json(br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#)
                .unwrap();
        let mut world = PlayerWorld::new(Arc::new(graphs), CONTROLLER, BODY, 0, 0, 0);
        let site = Site {
            entity: BODY,
            instance: 1,
            graph: 1,
            node: None,
        };
        let actor = world
            .create_entity(
                site,
                EntityCreation {
                    definition: 0x0400_0000_0000_1234,
                    ..EntityCreation::default()
                },
            )
            .unwrap();
        assert_eq!(world.entity_exists(site, actor), Some(true));
        world.take_entity_changes();
        // Admitted, not published yet: D.Va's next command asks here for
        // the mech she called (`026A` pos28), and `false` ends Call Mech.
        assert_eq!(world.entity_exists(site, actor), Some(true));
        let published: Arc<[(u32, Variables)]> = Arc::from([(actor, Variables::new())]);
        world.install_foreign_snapshot(&published);
        assert_eq!(world.entity_exists(site, actor), Some(true));
        assert!(world.entity_position(site, actor).is_some());
        world.install_foreign_snapshot(&Arc::from([]));
        assert_eq!(world.entity_exists(site, actor), Some(false));
        assert_eq!(world.entity_position(site, actor), None);
        // A foreign zero-variable actor needs no source body, health pool
        // or local creation cache to exist in this world.
        world.install_foreign_snapshot(&published);
        assert_eq!(world.entity_exists(site, actor), Some(true));
    }

    /// An AI hero's body is possessed by its AI entity, which has component
    /// 92 and answers the AI parameters from its profile; another listed
    /// AI hero's body (an aura's instigator, `#27`) answers the same from
    /// the match's list. A human's body has his controller, no AI, and
    /// takes the graphs' fallbacks.
    #[test]
    fn an_ai_hero_s_body_is_possessed_by_its_ai_entity() {
        use crate::ai_definitions::{AiControl, AiDefinitions, EASY, HARD};

        const DAMAGE: u64 = 0x0d80_0000_0000_1961;
        const DEFINITION: u64 = 0x0400_0000_0000_11f4;
        const AI: u32 = 0x8000_7001;
        const OTHER_BODY: u32 = 0xa000_0201;
        const OTHER_AI: u32 = 0x8000_7002;
        let definitions = AiDefinitions::from_json(
            br#"{"heroes": {}, "definitions": {"0x04000000000011F4": {
                    "component_92": true,
                    "component_123": false,
                    "difficulty_profiles": {
                        "0x0D8000000000195E": "0x0B50000000000013",
                        "0x0D80000000001960": "0x0B50000000000014"}}},
                "profiles": {
                    "0x0B50000000000013": {"values": {"0x0D80000000001961": 4.0}},
                    "0x0B50000000000014": {"values": {"0x0D80000000001961": 20.0}}}}"#,
        )
        .unwrap();
        let graphs =
            GraphStore::from_json(br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#)
                .unwrap()
                .with_ai_definitions(Arc::new(definitions));
        let mut world = PlayerWorld::new(Arc::new(graphs), CONTROLLER, BODY, 0x0004_0001, 0, 0);
        let site = Site {
            entity: BODY,
            instance: 1,
            graph: 42,
            node: None,
        };
        let control = |entity, difficulty| AiControl {
            entity,
            definition: DEFINITION,
            difficulty,
        };
        world.targets = Some(vec![TargetCandidate {
            controller: Some(OTHER_AI),
            ai: true,
            ai_control: Some(control(OTHER_AI, HARD)),
            ..body(OTHER_BODY, Some(1), [0.0; 3])
        }]);

        // A human's body.
        let controller = EntityRelation::Controller;
        assert_eq!(
            world.related_entity(site, controller, BODY),
            Some(CONTROLLER)
        );
        assert_eq!(world.controller_is_ai(site, CONTROLLER), Some(false));
        assert_eq!(world.ai_parameter(site, BODY, DAMAGE), Some(None));

        world.ai = Some(control(AI, EASY));
        assert_eq!(world.related_entity(site, controller, BODY), Some(AI));
        assert_eq!(world.related_entity(site, controller, AI), Some(AI));
        assert_eq!(
            world.related_entity(site, EntityRelation::PossessedBody, AI),
            Some(BODY)
        );
        assert_eq!(world.entity_exists(site, AI), Some(true));
        assert_eq!(world.controller_is_ai(site, AI), Some(true));
        assert_eq!(world.controller_is_ai(site, CONTROLLER), Some(false));
        for entity in [BODY, AI] {
            assert_eq!(world.ai_parameter(site, entity, DAMAGE), Some(Some(4.0)));
        }
        // A value the profile lacks: the graphs' fallback.
        assert_eq!(world.ai_parameter(site, BODY, DAMAGE + 1), Some(None));

        // The other AI hero's body, by the match's list.
        assert_eq!(
            world.related_entity(site, controller, OTHER_BODY),
            Some(OTHER_AI)
        );
        assert_eq!(world.controller_is_ai(site, OTHER_AI), Some(true));
        for entity in [OTHER_BODY, OTHER_AI] {
            assert_eq!(world.ai_parameter(site, entity, DAMAGE), Some(Some(20.0)));
        }
        assert_eq!(world.ai_parameter(site, 0xa000_0301, DAMAGE), None);
    }

    /// Listed bodies' target tags and filter words come from the match's
    /// list; a tag a body definition carries lists the map's placeables,
    /// the body and the listed bodies with it, once every listed body's
    /// tags are known.
    #[test]
    fn listed_bodies_answer_their_tags_and_filter_words() {
        const HERO: u64 = 0x0d60_0000_0000_00f8;
        const PLACE: u64 = 0x0d60_0000_0000_0310;
        const OTHER: u32 = 0xa000_0102;
        const BOT: u32 = 0xa000_0103;
        let graphs = Arc::new(
            GraphStore::from_json(
                br#"{"version":1,"graphs":[],"missing":[],"bodies":{"0x0400000000000001":
                {"hero":null,"name":"Hero","manager":null,"weapons":[],"graphs":[],
                "target_tags":["0x0D600000000000F8"]}}}"#,
            )
            .unwrap(),
        );
        let filter = 0x0001_0041 | 0x80_0000;
        let mut world = PlayerWorld::new(Arc::clone(&graphs), CONTROLLER, BODY, filter, 0, 0);
        world.target_tags = Some(BTreeSet::from([HERO]));
        let placed = TaggedEntity {
            entity: 0x8000_0010,
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            tags: BTreeSet::from([HERO, PLACE]),
        };
        world.map_tags = Some(Arc::new(MapTags::new(vec![placed], &graphs)));
        let tagged = |entity, team, tags: Option<&[u64]>| TargetCandidate {
            tags: tags.map(|tags| Arc::new(tags.iter().copied().collect())),
            ..body(entity, team, [0.0; 3])
        };
        world.targets = Some(vec![
            tagged(BODY, Some(0), Some(&[HERO])),
            tagged(OTHER, Some(1), Some(&[HERO])),
            tagged(BOT, Some(1), None),
        ]);
        let site = Site {
            entity: BODY,
            instance: 1,
            graph: 42,
            node: None,
        };
        assert_eq!(world.has_target_tag(site, OTHER, HERO), Some(true));
        assert_eq!(world.has_target_tag(site, OTHER, PLACE), Some(false));
        assert_eq!(world.has_target_tag(site, BOT, HERO), None);
        assert_eq!(
            world.entity_filter_flags(site, OTHER),
            Some(0x80_0000 << 1 | 0x0001_0041)
        );
        assert_eq!(world.entity_filter_flags(site, 0xa000_0104), None);
        assert_eq!(
            world.entities_with_tag(site, PLACE),
            Some(vec![0x8000_0010])
        );
        // The bot's tags are unknown: it might carry the hero's tag.
        assert_eq!(world.entities_with_tag(site, HERO), None);
        world.targets.as_mut().unwrap()[2] = tagged(BOT, Some(1), Some(&[]));
        assert_eq!(
            world.entities_with_tag(site, HERO),
            Some(vec![0x8000_0010, BODY, OTHER])
        );
    }

    /// A hit Soldier: 76 survives reaches his body as the damage message
    /// `0011.025`, as the match sends it. `004B` rates the hurt (#10417e),
    /// `02C5` starts the networked knockback anim st7 for a splash hit
    /// (Helix Rocket explosion tags: `078D`, not `0302`) with the hit's
    /// direction, `01CF` asks for the attacker's pet owner (#9737, `STU_F76C486C`:
    /// component 72's owner, so none for a hero body or a bot), and
    /// 0.15 s later `01CA` raises the pain criteria on the body: severe
    /// `0609` for a Training Bot's 120 (0.6 + 0.3 × 120 / 125 = 0.888), minor
    /// `0608` for his own rocket's 40 at his feet (0.2 + 0.3 × 40 / 125 =
    /// 0.296), each with `191D` (above 0.1). The pain criteria's audience
    /// is the body and its attacker (once: his own rocket's lists him
    /// alone). The wait ends in the 10th frame after the hit (150 ms of
    /// 16 ms frames). Nothing in the path is unsupported.
    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn a_hit_the_hero_survives_raises_his_pain_line_and_knockback() {
        use crate::bot::{DAMAGE_AMOUNT, DAMAGE_DIRECTION, DAMAGE_SOURCE, DAMAGE_TAGS, DAMAGED};
        use crate::vitals::Death;
        use crate::vm::{Component, MAX_INIT_WORK};
        use lucy_content::{heroes::SOLDIER, maps::PRACTICE_RANGE_MODE};

        const FIRST: u32 = 1000;
        const BOT: u32 = 0x8000_8800;
        const BOT_CONTROLLER: u32 = 0x8000_8000;
        // Another player's body, whose controller is its id less the low
        // byte (`lucy_sim::combat` `target_candidates`).
        const ENEMY: u32 = 0xa000_0201;
        const KNOCKBACK: u16 = 7;
        const MINOR: u64 = 0x0d80_0000_0000_0608;
        const SEVERE: u64 = 0x0d80_0000_0000_0609;
        const ABOVE_A_TENTH: u64 = 0x0d80_0000_0000_191d;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let soldier = &graphs.bodies()[&0x0400_0000_0000_03cf];
        let tags = |ids: &[u64]| -> crate::weapons::DamageTags {
            ids.iter().map(|tag| 0x0d80_0000_0000_0000 | tag).collect()
        };
        let explosion = tags(&[0x03bf, 0x04b1, 0x078d, 0x0980, 0x2d30]);
        // The Heavy Pulse Rifle's bullet (`0254` rid 23), less its one tag
        // read from a variable.
        let bullet = tags(&[0x03bf, 0x09a2, 0x1e1e, 0x2d2f, 0x4d29]);
        let hurt = |source: u32, amount: f64, tags: crate::weapons::DamageTags, direction| {
            let filter = 0x0004_0001 | (0x80_0000 << 1);
            let mut world = PlayerWorld::new(
                Arc::clone(&graphs),
                CONTROLLER,
                BODY,
                filter,
                PRACTICE_RANGE_MODE,
                SOLDIER,
            );
            world.pool_types_known = true;
            world.target_tags = soldier.target_tags.clone();
            world.targets = Some(vec![
                body(BODY, Some(0), [0.0; 3]),
                body(ENEMY, Some(1), [0.0, 0.0, 10.0]),
                TargetCandidate {
                    controller: Some(BOT_CONTROLLER),
                    ..body(BOT, Some(1), [0.0, 0.0, 10.0])
                },
            ]);
            let mut component = Component::start(
                Arc::clone(&graphs),
                BODY,
                crate::vm::player_entity_variables(soldier, 200.0, 200.0),
                crate::vm::player_roots(soldier, &graphs).unwrap(),
                FIRST,
                &mut world,
                MAX_INIT_WORK,
            )
            .unwrap();
            component.advance_frame(FIRST, &mut world).unwrap();
            let hit = Death {
                time: 0.0,
                frame: FIRST,
                killer: source,
            };
            assert_eq!(world.vitals.damage(amount, hit).dealt, amount);
            let health = Value::Float(world.vitals.total());
            for id in [253, 1732] {
                component
                    .set_entity_variable(id, health.clone(), &mut world)
                    .unwrap();
            }
            let parameters = Variables::from([
                (DAMAGE_TAGS, tags.to_value()),
                (DAMAGE_SOURCE, Value::Entity(source)),
                (DAMAGE_AMOUNT, Value::Float(amount)),
                (DAMAGE_DIRECTION, Value::Vector(direction)),
            ]);
            assert_ne!(
                component
                    .receive_message(0, DAMAGED, parameters, &mut world)
                    .unwrap(),
                0
            );
            let snapshot = component.snapshot().unwrap();
            let instance = |graph| {
                snapshot
                    .instances
                    .values()
                    .find(|instance| instance.graph == graph)
                    .unwrap()
            };
            let flinch = instance(0x02c5);
            let knockback = flinch
                .states
                .get(&KNOCKBACK)
                .is_some_and(|state| state.active);
            let strength = flinch.variables.get(&1024).cloned();
            assert_eq!(flinch.variables[&1018], Value::Vector(direction));
            // `STU_F76C486C` is component 72's (STUPetComponent's) owner in the
            // client's evaluator (`0x7FF789BF2CF0` → `0x7FF789C2BEE0`, which
            // reads `GetComp72`); a hero body or a Training Bot has none, so
            // `01CF` keeps no assist attacker for a direct hit (see loose ends).
            assert_eq!(instance(0x01cf).variables[&9737], Value::Entity(0));
            let Value::Float(rating) = snapshot.variables[&10417] else {
                panic!("004B rates the hurt");
            };
            assert!(world.take_criteria().is_empty(), "the pain waits 0.15 s");
            let mut criteria = Vec::new();
            for frame in FIRST + 1..FIRST + 20 {
                component.advance_frame(frame, &mut world).unwrap();
                criteria.extend(
                    world
                        .take_criteria()
                        .into_iter()
                        .map(|raised| (frame - FIRST, raised.identifier, raised.audience)),
                );
            }
            let snapshot = component.snapshot().unwrap();
            assert!(
                snapshot.diagnostics.is_empty(),
                "{:?}",
                snapshot.diagnostics
            );
            (rating, criteria, knockback, strength)
        };

        let (rating, criteria, knockback, _) = hurt(BOT, 120.0, explosion, [0.0, 0.0, -1.0]);
        assert!((rating - 0.888).abs() < 1e-6, "{rating}");
        // The pain's audience (`01CA` #1839) is the hurt body and its
        // attacker, once each; `191D` names none.
        assert_eq!(
            criteria,
            [
                (10, SEVERE, Some(vec![BODY, BOT])),
                (10, ABOVE_A_TENTH, None)
            ]
        );
        assert!(knockback, "the knockback anim");
        let (rating, criteria, knockback, _) = hurt(BODY, 40.0, explosion, [0.0, 1.0, 0.0]);
        assert!((rating - 0.296).abs() < 1e-6, "{rating}");
        assert_eq!(
            criteria,
            [(10, MINOR, Some(vec![BODY])), (10, ABOVE_A_TENTH, None)]
        );
        assert!(knockback, "the knockback anim");
        // An enemy Soldier: 76's bullet of 19: the gun tag `09A2` flinches
        // (0.4), no knockback; 0.095 + 0.3 × 19 / 125 = 0.1406. The pain's
        // audience is the hurt body and the enemy player's body.
        let (rating, criteria, knockback, strength) = hurt(ENEMY, 19.0, bullet, [0.0, 0.0, -1.0]);
        assert!((rating - 0.1406).abs() < 1e-6, "{rating}");
        assert_eq!(
            criteria,
            [
                (10, MINOR, Some(vec![BODY, ENEMY])),
                (10, ABOVE_A_TENTH, None)
            ]
        );
        assert!(!knockback);
        assert_eq!(strength, Some(Value::Float(f64::from(0.4_f32))));
        // The same bullet from an Easy AI Soldier: 76 deals his profile's 4
        // (`1961` at `195E`, `crate::ai_definitions`): 0.02 +
        // 0.3 × 4 / 125 = 0.0296, at most 0.1, so it flinches but raises no
        // pain line.
        let (rating, criteria, _, strength) = hurt(ENEMY, 4.0, bullet, [0.0, 0.0, -1.0]);
        assert!((rating - 0.0296).abs() < 1e-6, "{rating}");
        assert!(criteria.is_empty(), "{criteria:?}");
        assert_eq!(strength, Some(Value::Float(f64::from(0.4_f32))));
        // The rocket's message without its tags: `004B` rates the amount and `01CA`
        // leaves out only `191F`/`0262`, so the rating and the pain line
        // stay; `02C5` finds no gun tag and no `078D`: no flinch, no
        // knockback.
        let (rating, criteria, knockback, strength) = hurt(
            BOT,
            120.0,
            crate::weapons::DamageTags::NONE,
            [0.0, 0.0, -1.0],
        );
        assert!((rating - 0.888).abs() < 1e-6, "{rating}");
        assert_eq!(
            criteria,
            [
                (10, SEVERE, Some(vec![BODY, BOT])),
                (10, ABOVE_A_TENTH, None)
            ]
        );
        assert!(!knockback);
        assert_eq!(strength, None, "no flinch");
    }

    /// The common graph `02C5` waits random(6, 12) s (st17), then plays the
    /// idle fidget st19 (`StateAnim`, alias `0C8:043C`, no authored
    /// length) and waits again when it finishes. Reaper's blend tree set
    /// (`0007.021`) lists the alias at 4.77 s, so his st19 is active at the
    /// end of 298 frames (its finish is due 4767 ms after the begin, and
    /// 297 × 16 < 4767 ≤ 298 × 16), then the wait begins again.
    /// Soldier: 76's set (`011C.021`) lacks it; the client's lookup
    /// then gives the length 0 and its `Anim` state posts its timer and its
    /// finish at the begin (`0x7FF789BD1E70`, OwnerPrediction.md
    /// "DayFirstShot2"), so his st19 ends in the frame it began: never
    /// active at a frame's end, and the wait runs again after it.
    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn the_idle_fidget_ends_at_once_on_a_body_without_its_animation() {
        use crate::vm::{Component, MAX_INIT_WORK};
        use lucy_content::{heroes::SOLDIER, maps::PRACTICE_RANGE_MODE};

        const FIRST: u32 = 1000;
        const REAPER: u64 = 0x02e0_0000_0000_0002;
        const FIDGET: u16 = 19;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        // The frames (from the first) in which the fidget began, and the
        // frame ends that found it active.
        let fidgets = |hero: u64| {
            let body = &graphs.bodies()[&graphs.hero_body(hero).unwrap()];
            let mut world = PlayerWorld::new(
                Arc::clone(&graphs),
                CONTROLLER,
                BODY,
                0x0004_0001 | (0x80_0000 << 1),
                PRACTICE_RANGE_MODE,
                hero,
            );
            world.pool_types_known = true;
            world.target_tags = body.target_tags.clone();
            world.targets = Some(vec![self::body(BODY, Some(0), [0.0; 3])]);
            let mut component = Component::start(
                Arc::clone(&graphs),
                BODY,
                crate::vm::player_entity_variables(body, 200.0, 200.0),
                crate::vm::player_roots(body, &graphs).unwrap(),
                FIRST,
                &mut world,
                MAX_INIT_WORK,
            )
            .unwrap();
            let mut began = Vec::new();
            let mut active = Vec::new();
            let mut activation = 0;
            // 30 s: at least two waits of at most 12 s.
            for frame in FIRST..FIRST + 1875 {
                component.advance_frame(frame, &mut world).unwrap();
                let snapshot = component.snapshot().unwrap();
                let fidget = snapshot
                    .instances
                    .values()
                    .find(|instance| instance.graph == 0x02c5)
                    .unwrap()
                    .states
                    .get(&FIDGET);
                let (begins, on) =
                    fidget.map_or((0, false), |state| (state.activation, state.active));
                if begins != activation {
                    activation = begins;
                    began.push(frame - FIRST);
                }
                if on {
                    active.push(frame - FIRST);
                }
            }
            let snapshot = component.snapshot().unwrap();
            assert!(
                snapshot.diagnostics.is_empty(),
                "{:?}",
                snapshot.diagnostics
            );
            (began, active)
        };

        let (began, active) = fidgets(REAPER);
        assert!(began.len() >= 2, "{began:?}");
        let first: Vec<u32> = (began[0]..began[0] + 298).collect();
        assert_eq!(active[..298], first);
        assert!(active[298] > began[0] + 298, "{active:?}");
        let (began, active) = fidgets(SOLDIER);
        assert!(began.len() >= 2, "{began:?}");
        assert!(active.is_empty(), "{began:?} {active:?}");
    }

    /// The hero's own lines from `01CA`. An elimination (`0093.025` with
    /// the final blow) of a Training Bot waits 0.7 s (the 44th 16 ms frame),
    /// then begins the server-only `VoiceStimulus` st46: his elimination
    /// line `0008.078`, said 0.5 s later (the 75th); a melee kill (tag
    /// `0302` in `0355`) begins st45 instead: `0032.078`. A kill while he
    /// speaks says nothing, one past the stimulus's 20 s cooldown his next
    /// line: the state finished with the first. The revive message
    /// (`0013.025`, `00C6` on) raises the respawn line `05D8` on his
    /// controller 1.5 s later (the 94th frame). Nothing in the paths is
    /// unsupported.
    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn the_hero_says_his_elimination_and_respawn_lines() {
        use crate::bot::RESET;
        use crate::controller::ELIMINATION;
        use crate::vm::{Component, MAX_INIT_WORK, RaisedCriteria};
        use lucy_content::{heroes::SOLDIER, maps::PRACTICE_RANGE_MODE};

        const FIRST: u32 = 1000;
        const BOT: u32 = 0x8000_8800;
        const TRAINING_BOT_TAG: u64 = 0x0d60_0000_0000_02ed;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let soldier = &graphs.bodies()[&0x0400_0000_0000_03cf];
        let tags = |ids: &[u64]| -> crate::weapons::DamageTags {
            ids.iter().map(|tag| 0x0d80_0000_0000_0000 | tag).collect()
        };
        let start = || {
            let filter = 0x0004_0001 | (0x80_0000 << 1);
            let mut world = PlayerWorld::new(
                Arc::clone(&graphs),
                CONTROLLER,
                BODY,
                filter,
                PRACTICE_RANGE_MODE,
                SOLDIER,
            );
            world.pool_types_known = true;
            world.body = Some(0x0400_0000_0000_03cf);
            world.target_tags = soldier.target_tags.clone();
            world.targets = Some(vec![
                body(BODY, Some(0), [0.0; 3]),
                TargetCandidate {
                    controller: Some(0x8000_8000),
                    ..body(BOT, Some(1), [0.0, 0.0, 10.0])
                },
            ]);
            let mut component = Component::start(
                Arc::clone(&graphs),
                BODY,
                crate::vm::player_entity_variables(soldier, 200.0, 200.0),
                crate::vm::player_roots(soldier, &graphs).unwrap(),
                FIRST,
                &mut world,
                MAX_INIT_WORK,
            )
            .unwrap();
            component.advance_frame(FIRST, &mut world).unwrap();
            // The game identifier the match sends every body as it starts
            // (`002D.025`, `0029`): `01C7` rid33 sets #1928e from it.
            let identifier = Variables::from([(0x29, Value::Asset(0))]);
            component
                .receive_message(0, 0x0240_0000_0000_002d, identifier, &mut world)
                .unwrap();
            (world, component)
        };
        // The frames after `message` at which the body said a line (its
        // stimulus and key) or raised a criteria.
        type Said = (Vec<(u32, u64, u64)>, Vec<(u32, RaisedCriteria)>);
        let said = |message: u64, parameters: Variables| -> Said {
            let (mut world, mut component) = start();
            world.victim_tags = Some((BOT, BTreeSet::from([TRAINING_BOT_TAG])));
            assert_ne!(
                component
                    .receive_message(0, message, parameters, &mut world)
                    .unwrap(),
                0
            );
            let (mut voices, mut criteria) = (Vec::new(), Vec::new());
            for frame in FIRST + 1..FIRST + 120 {
                component.advance_frame(frame, &mut world).unwrap();
                voices.extend(
                    world
                        .take_voices()
                        .into_iter()
                        .map(|said| (frame - FIRST, said.stimulus, said.line)),
                );
                criteria.extend(
                    world
                        .take_criteria()
                        .into_iter()
                        .map(|c| (frame - FIRST, c)),
                );
            }
            let snapshot = component.snapshot().unwrap();
            assert!(
                snapshot.diagnostics.is_empty(),
                "{:?}",
                snapshot.diagnostics
            );
            (voices, criteria)
        };
        let kill = |tags: crate::weapons::DamageTags| {
            Variables::from([
                (0x15, Value::Entity(BOT)),
                (0x12, Value::Entity(BODY)),
                (0x91, Value::Bool(true)),
                (0x3d, tags.to_value()),
                (0x355, tags.to_value()),
            ])
        };
        let bullet = tags(&[0x03bf, 0x09a2, 0x1e1e, 0x2d2f, 0x4d29]);
        assert_eq!(
            said(ELIMINATION, kill(bullet)),
            (
                vec![(75, 0x0ee0_0000_0000_0008, 0x0760_0000_0000_702d)],
                Vec::new()
            )
        );
        let melee = tags(&[0x0302]);
        assert_eq!(
            said(ELIMINATION, kill(melee)),
            (
                vec![(75, 0x0ee0_0000_0000_0032, 0x0760_0000_0000_7033)],
                Vec::new()
            )
        );
        let (mut world, mut component) = start();
        world.victim_tags = Some((BOT, BTreeSet::from([TRAINING_BOT_TAG])));
        let mut said_lines = Vec::new();
        for frame in 1..1400 {
            if matches!(frame, 1 | 61 | 1261) {
                component
                    .receive_message(0, ELIMINATION, kill(bullet), &mut world)
                    .unwrap();
            }
            component.advance_frame(FIRST + frame, &mut world).unwrap();
            said_lines.extend(
                world
                    .take_voices()
                    .into_iter()
                    .map(|said| (frame, said.line)),
            );
        }
        assert_eq!(
            said_lines,
            [(75, 0x0760_0000_0000_702d), (1335, 0x0760_0000_0000_702f)]
        );
        let respawn = Variables::from([(0xc6, Value::Bool(true))]);
        assert_eq!(
            said(RESET, respawn),
            (
                Vec::new(),
                vec![(
                    94,
                    RaisedCriteria {
                        identifier: 0x0d80_0000_0000_05d8,
                        target: CONTROLLER,
                        audience: None,
                    }
                )]
            )
        );
    }
}
