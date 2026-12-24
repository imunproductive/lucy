//! The statescript of an NPC body, shared by all observers, as the Python
//! reference ran it (`ow174/game/script/bot.py`): the body's graphs, the
//! Practice Range firing behavior, the AI weapon buttons, the practice
//! nameplate and the bot's death.
//!
//! [`BotBody`] mirrors `BotScript`; the match owns the observer streams and
//! projects [`BotBody::snapshot`] with [`BotBody::encoder`].

use std::{error::Error, fmt, ops::Range, sync::Arc};

use serde_json::Value as Json;

use crate::{
    codecs::CodecTable,
    expr::{EntityRelation, EvalError, native_shape},
    graph::{GraphStore, Node},
    snapshot::SnapshotEncoder,
    target_tags::{TargetTagLists, TargetTags},
    timeline::FRAME_MS,
    vitals::{HealthScope, PoolKind, SharedVitals},
    vm::{
        AiMoveRequest, AuraChange, BodyEffects, BodyMove, CombatMod, Component, GameMessage,
        HealthChange, InitFault, Knockback, MAX_INIT_WORK, MapRays, Motion, PlayRequest,
        RaisedCriteria, RevivePlacement, Scaled, SeenBodies, ShotEvent, Site, Snapshot,
        TargetCandidate, TargetTagEffect, UnkillableFloor, Unknowns, VoiceRequest, World,
        body_roots,
    },
    voice_lines::{VoiceLine, VoiceState},
    weapons::DamageTags,
    wire::{Value, Variables},
};
use lucy_content::maps::{PRACTICE_RANGE_MODE, TUTORIAL_MODE};
use lucy_physics::mover::modifiers::MovementModifiers;
use lucy_wire::entity::GAME_MODE_ENTITY;

/// `003E.025`: the body's authoritative death message.
pub const DIED: u64 = 0x0240_0000_0000_003e;
/// `0011.025`: the body took damage. Entries of many body graphs take it
/// (the Training Bot's `0033` rid 3, `0C17` rid 0 and `0E8C` rid 8, all
/// server-only; `01CA` rid 6 in every hero body); no graph sends it, so the
/// server does, as for `003E`. Its parameters, by the low 16 bits of their
/// `026` identifiers: [`DAMAGE_TAGS`], [`DAMAGE_SOURCE`], [`DAMAGE_AMOUNT`],
/// [`DAMAGE_DIRECTION`].
pub const DAMAGED: u64 = 0x0240_0000_0000_0011;
/// `00C8.025`: a damaging contact on the body, whether or not its pools
/// took any, with [`DAMAGED`]'s parameters (its amount the damage the hit
/// brought). Entries: Zarya's barrier aura `025D` rid1 forwards it to the
/// barrier as `0055.025` (the body it protects is Invincible and takes no
/// `0011`), Mei's freeze `0B77` rid10 renews its hold on it, rid27 adds to
/// its meter on it for a body tagged `03D5` (rid26, where rid0 adds on
/// `0011`), every hero's `02C5` rid58 flinches on it as rid8 does on
/// `0011`. The client has no code that names it (nor `0011`): its sender
/// was the retail server. Assumption, from those entries: every damaging
/// contact sends it, after the `0011` of a hit that dealt damage.
pub const CONTACT: u64 = 0x0240_0000_0000_00c8;
/// `003D.0A4`: the damage tags of the health change, an array of
/// identifiers (`0E8C` #1017 picks the flinch by them; `0C17` skips the pain
/// line for `0262`).
pub const DAMAGE_TAGS: u32 = 0x003d;
/// `0012.0A4`: who dealt it, an entity (`0C17` #41). `003E` carries its
/// killer under the same parameter.
pub const DAMAGE_SOURCE: u32 = 0x0012;
/// `0013.0A4`: how much, a number (`0C17` #337 adds it up over a second
/// and compares the sum with the health left, #7404 / #520, to pick the
/// minor or severe pain line). Assumption: the damage dealt.
pub const DAMAGE_AMOUNT: u32 = 0x0013;
/// `0065.0A4`: a vector (`0E8C` #1018, synced to the clients by st17; its
/// client-only part turns it into the flinch's direction against the
/// body's facing, `2C5` / `1688` the same way). Assumption: the direction
/// the damage travels, from the attacker to the body.
pub const DAMAGE_DIRECTION: u32 = 0x0065;
/// `0013.025`: the native revival message (also resets a firing placement).
pub const RESET: u64 = 0x0240_0000_0000_0013;
/// The Training Bot's body graph that puts a respawned bot together: its
/// entry for [`RESET`] plays Anim state 0 or 1 (alias `0451.0C8`, 2.5 s;
/// state 1 while entity variable 7143 is unset), and its Entry sets
/// [`RANGE_BOT`] (upstream kjs `a667ef27`, `bot-rebuild.md`).
pub const REBUILD_GRAPH: u32 = 0x0ba8;
/// Entity variable `#7082`, set by [`REBUILD_GRAPH`]'s Entry on every
/// Practice Range bot body. The bot's death graph `0C18` sends its kill
/// feed message only when the victim or the killer lacks it.
pub const RANGE_BOT: u32 = 7082;
/// The Practice Range firing placement behavior (`FIRING` in
/// `ow174/game/bots.py`).
pub const FIRING_GRAPH: u32 = 0x0b92;
/// The Training Bot patrol behavior (bot bundle; the Practice Range's
/// walking spawners list it, `ai_spawners_174.json`). Read 2026-11-18:
/// Entry → #6960 = #39 → BooleanSwitch on the owner's health > 0 → the AI
/// candidate `STU_91EF24A9` (st0), whose selected subgraph starts StateWait
/// 2 s (st1) and the AI movement state `STU_ECAEE401` (st6, goals move-to
/// and face-to #6948). The 2 s wait goes on to StateWait 1 s (st5), which
/// sets `#39 = (#39 + 1) % count(#6947)` and `#6948 = #6947[#39]` and asks
/// the movement state for the walk (its input `m_8CBFEBB9`). The walk's end
/// (`m_1B09389D`) begins the 1 s wait again; its other plugs `m_881FC2B2`
/// and `m_3D5F729C` begin the 2 s one. So the first walk sets off 3 s
/// after the behavior starts and each next one 1 s after the last ended.
pub const PATROL_GRAPH: u32 = 0x0b8e;
/// The patrol's route `#6947` (`1B23.0D80`): the spawner's AI hint points,
/// in order. Retail's value lists the hint entities; the server gives their
/// positions, which the move goal's `STU_71A87E92` passes through as they
/// are (assumption: the hints don't move).
pub const PATROL_ROUTE: u32 = 6947;
/// The patrol's route index `#39` (`0027.0D80`), the spawner's override (2
/// on every Practice Range route).
pub const PATROL_INDEX: u32 = 39;
/// The nameplate and overhead health bar graph (client-only presenters; for
/// a player under `01CF` state 29, for a training bot under `0C18` state 3).
pub const PRACTICE_NAMEPLATE: u32 = 0x0d24;
pub const PRACTICE_NAMEPLATE_PARENT: u32 = 0x0c18;
/// `0D24`'s text override #8812 (`226C.01C`, a public schema entry and a
/// synced instance variable with a presence bit). Its name field (`01D0.01C`
/// of presenters st42 and st53) shows `#17476 = #8812 || STU_CD7F3617(…)`,
/// the entity's own name, which a bot body doesn't have: the elimination
/// label (`1FC0`) reads the same name and shows none. The stock `0C18`
/// passes no override; graph `0D00` passes a UX display text this way. The
/// server sets it to the bot hero's name as a string, the type the native
/// name has. Assumption, not seen in retail traffic.
pub const NAMEPLATE_TEXT: u32 = 8812;
/// The body's dead flag, entity variable #478 (`01DE.01C`). No graph writes
/// it; 111 graphs read it, and `0D24` shares it with the clients (st76,
/// remote 2). The overhead health bar (st51) needs `#17549 = !#478e && …`
/// (st38), so a bar that is up hides when this goes true. leafall903/ORPHEUS
/// (MIT), commit c239a84, sets it in combat.py `_bot_died` for its
/// Junkenstein NPCs only ("2B33/10 watches the body death flag").
pub const DEAD_FLAG: u32 = 478;
const PRACTICE_BOT_HEROES: Range<u64> = 0x02e0_0000_0000_016b..0x02e0_0000_0000_016f;
const OWNER_HEALTH: u32 = 253;
/// A bot's movement sample on the ground (bit 1 of the 13 movement bits,
/// `lucy_physics::mover::sample_movement_flags`).
pub const BOT_MOVEMENT_SAMPLE: u16 = 1 << 1;

/// Every nameplate (`0D24`) instance of a body's script.
fn nameplates(component: &Component) -> Vec<u16> {
    component
        .snapshot()
        .into_iter()
        .flat_map(|snapshot| &snapshot.instances)
        .filter(|(_, instance)| instance.graph == PRACTICE_NAMEPLATE)
        .map(|(&id, _)| id)
        .collect()
}

/// The practice nameplate instance: graph `0D24` under state 3 of a `0C18`
/// instance (`practice_nameplate` in bot.py).
pub fn practice_nameplate(snapshot: &Snapshot) -> Option<u16> {
    snapshot.instances.iter().find_map(|(&id, instance)| {
        let (parent, state) = instance.parent?;
        (instance.graph == PRACTICE_NAMEPLATE
            && state == 3
            && snapshot
                .instances
                .get(&parent)
                .is_some_and(|parent| parent.graph == PRACTICE_NAMEPLATE_PARENT))
        .then_some(id)
    })
}

/// What an NPC body's graphs ask outside the body (`BotWorld` in bot.py).
/// The rest answers as the reference's base world: ruleset defaults, the
/// mode entity's variables, nothing else.
pub struct BotWorld {
    pub graphs: Arc<GraphStore>,
    /// The body entity and its native pose, available before Entry.
    pub entity: u32,
    pub position: [f64; 3],
    /// Movement-record units, 65536 per turn.
    pub yaw: i32,
    pub hero: u64,
    /// The bot's body definition (`003`), which names its animation data.
    pub body: u64,
    pub mode: u64,
    /// The game's ruleset ([`GraphStore::mode_variables`]).
    pub ruleset: u64,
    /// The logical button each AI weapon slot holds (the body's
    /// `ai_weapon_buttons`).
    pub weapon_buttons: Vec<(i64, u8)>,
    /// Where the firing behavior's owner stands; none without the behavior.
    pub owner_position: Option<[f64; 3]>,
    /// The bodies a target search can find, as the match placed them this
    /// tick; none: the world lists no bodies.
    pub targets: Option<Vec<TargetCandidate>>,
    /// Other bodies', controllers' and spawned entities' effective variables.
    pub foreign_variables: Arc<[(u32, Variables)]>,
    pub unknowns: Unknowns,
    /// The same authoritative pools the match's native combat uses.
    pub vitals: SharedVitals,
    /// The criteria the body raised on itself ([`World::criteria`]) since
    /// the match last took them, in order.
    pub criteria: Vec<RaisedCriteria>,
    /// The body's voice: its stimuli's cooldowns and its lines' turns.
    pub voice: VoiceState,
    /// Its 13 movement bits as the match moves it: on the ground
    /// ([`BOT_MOVEMENT_SAMPLE`]) unless a knockback threw it. Assumption:
    /// on the ground the other bits stay off, moving (bit 4) too on a patrol
    /// route, as the match keeps no velocity for a walking bot.
    pub movement_sample: u16,
    /// The health changes the body's graphs made (an aura's heal or
    /// damage), for the match to apply.
    pub health_changes: Vec<HealthChange>,
    /// The auras the body's ApplyAura states put on bodies or took off,
    /// for the match to apply.
    pub aura_changes: Vec<AuraChange>,
    /// The knockbacks the body's graphs reported (`STU_AFBB59E9`: a
    /// punch's `0D07` played on it), for the match.
    pub knockbacks: Vec<Knockback>,
    /// Body placements requested by the graphs, routed by the room to their targets.
    pub body_moves: Vec<BodyMove>,
    /// The game messages its graphs sent other entities since the match
    /// last took them ([`World::send_message`]).
    pub outbox: Vec<GameMessage>,
    /// The statuses and combat modifiers its states hold.
    pub effects: BodyEffects,
    /// The tags its own states add and suppress (Biotic Grenade's enemy
    /// aura `0C72` st4 grants `02FB`), as a player's body keeps them.
    pub target_tags: TargetTags,
    /// The map's collision the body's ray casts meet; none: no map.
    pub map_rays: Option<Arc<dyn MapRays>>,
    /// A native self-revival waiting for the match to restore the body.
    revive: Option<RevivePlacement>,
}

impl World for BotWorld {
    fn unknowns(&self) -> Unknowns {
        self.unknowns
    }

    fn map_rays(&self) -> Option<&dyn MapRays> {
        self.map_rays.as_deref()
    }

    fn position(&mut self, entity: u32) -> [f64; 3] {
        if entity == self.entity {
            return self.position;
        }
        self.targets
            .as_deref()
            .and_then(|targets| targets.iter().find(|body| body.entity == entity))
            .map_or([0.0; 3], |body| body.feet)
    }

    fn entity_position(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some(self.position);
        }
        self.targets
            .as_deref()?
            .iter()
            .find(|body| body.entity == entity)
            .map(|body| body.feet)
    }

    fn entity_facing(&self, _site: Site, entity: u32) -> Option<[i32; 2]> {
        (entity == self.entity).then_some([self.yaw, 0])
    }

    fn revive(&mut self, _site: Site, body: u32, placement: RevivePlacement) -> bool {
        if body != self.entity {
            return false;
        }
        self.revive.get_or_insert(placement);
        true
    }

    /// As a player's body ([`crate::player::PlayerWorld`]).
    fn knockback(&mut self, _site: Site, knockback: Knockback) -> bool {
        self.knockbacks.push(knockback);
        true
    }

    fn move_body(&mut self, _site: Site, body_move: BodyMove) -> bool {
        self.body_moves.push(body_move);
        true
    }

    /// As a player's body ([`crate::player::PlayerWorld`]): its messages to
    /// other entities wait for the match. The Chain Hook's victim graph
    /// `01C9` tells the hooker (`#40`) the pull is over with `00C6` (rid3,
    /// at its MoveTo's end) and `01B3`, which end Roadhog's `01C8`.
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

    fn assumption(&self, class: &str) -> Option<&'static str> {
        match class {
            // As `PlayerWorld`: the tunable's authored value, not scaled for
            // the entity.
            "STU_082FA44E" => Some("the tunable's authored value"),
            "STU_AC829876" => Some("true (a bot is of entity kind 1)"),
            // As `PlayerWorld`: a server-only entity query whose meaning is
            // open. `0C17` rid 23 starts its pain lines' audience (#1839)
            // with it, and rid 22 and 21 add the bot and its attacker.
            "STU_ED45C5E8" => Some("no entities"),
            _ => None,
        }
    }

    fn ruleset(&mut self, id: u32) -> Option<Value> {
        self.graphs
            .ruleset_value(id, self.hero, self.mode, self.ruleset)
    }

    fn entity_variable(&mut self, entity: u32, id: u32) -> Value {
        if let Some(value) = self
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
        self.graphs
            .mode_variables(self.mode, self.ruleset)
            .and_then(|variables| variables.get(&id).copied())
            .map_or(Value::Null, Value::from)
    }

    fn ai_weapon_button(&mut self, slot: i64) -> Option<u8> {
        self.weapon_buttons
            .iter()
            .find_map(|&(item, button)| (item == slot).then_some(button))
    }

    fn body_health(
        &self,
        _site: Site,
        scope: HealthScope,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        Some(
            self.vitals
                .lock()
                .expect("bot vitals poisoned")
                .scoped_amount(scope, kind, maximum),
        )
    }

    fn add_health_pool(
        &mut self,
        _site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        self.vitals
            .lock()
            .expect("bot vitals poisoned")
            .add_pool(kind, maximum, current)
    }

    fn add_temporary_pool(
        &mut self,
        _site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
        name: Option<u64>,
    ) -> Option<u32> {
        self.vitals
            .lock()
            .expect("bot vitals poisoned")
            .add_temporary_pool(kind, maximum, current, name)
    }

    fn health_pool_current(&self, _site: Site, pool: u32) -> Option<f64> {
        self.vitals
            .lock()
            .expect("bot vitals poisoned")
            .pool_current(pool)
    }

    fn remove_health_pool(&mut self, _site: Site, pool: u32) -> Option<f64> {
        self.vitals
            .lock()
            .expect("bot vitals poisoned")
            .remove_pool(pool)
    }

    fn drain_named_pool(&mut self, _site: Site, name: u64, amount: f64) -> Option<f64> {
        Some(
            self.vitals
                .lock()
                .expect("bot vitals poisoned")
                .drain_named(name, amount),
        )
    }

    fn drain_health_pool(&mut self, _site: Site, pool: u32, amount: f64) -> Option<f64> {
        self.vitals
            .lock()
            .expect("bot vitals poisoned")
            .drain_pool(pool, amount)
    }

    /// The criteria a bot raises on itself (its pain lines); one aimed at
    /// another entity (`0C17` rid16's kill criteria `05E9` on its
    /// controller) has no voice set to answer it here.
    fn criteria(&mut self, site: Site, raised: RaisedCriteria) {
        if raised.target == site.entity {
            self.criteria.push(raised);
        }
    }

    /// Only the length counts: a bot's voice stimuli aren't said
    /// ([`crate::voice_lines`]).
    fn voice_stimulus(&mut self, site: Site, request: VoiceRequest) -> Option<f64> {
        if !request.targets.contains(&site.entity) {
            return None;
        }
        let set = self.graphs.voice_sets().for_body(self.body);
        self.voice.length(set, &request)
    }

    fn modify_health(&mut self, change: HealthChange) -> bool {
        self.health_changes.push(change);
        true
    }

    fn change_aura(&mut self, _site: Site, change: AuraChange) -> bool {
        self.aura_changes.push(change);
        true
    }

    /// A target tag a state of the bot's own grants or removes on it
    /// (Biotic Grenade's enemy aura `0C72` st4 grants `02FB`), kept as a
    /// player's body keeps them; the match sends them as its component 76.
    fn set_target_tag_effect(&mut self, site: Site, effect: TargetTagEffect, active: bool) -> bool {
        effect.entity == site.entity && self.target_tags.set(effect, active)
    }

    /// Live owner effects override its authored tags; foreign actors use
    /// their published tags, as PlayerWorld's queries do.
    fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        if entity == site.entity {
            if let Some(held) = self.target_tags.has(tag) {
                return Some(held);
            }
            return self
                .graphs
                .entity_body(self.body)?
                .target_tags
                .as_ref()
                .map(|tags| tags.contains(&tag));
        }
        self.targets
            .as_deref()?
            .iter()
            .find(|target| target.entity == entity)?
            .tags
            .as_ref()
            .map(|tags| tags.contains(&tag))
    }

    fn set_status(&mut self, site: Site, status: Option<i64>) -> bool {
        self.effects.set_status(site, status)
    }

    fn set_unkillable(&mut self, site: Site, floor: Option<UnkillableFloor>) -> bool {
        self.effects.set_unkillable(site, floor)
    }

    fn set_invincible(&mut self, site: Site, target: Option<u32>) -> bool {
        self.effects.set_invincible(site, target)
    }

    fn combat_mod(&mut self, site: Site, modifier: Option<CombatMod>) -> bool {
        self.effects.combat_mod(site, modifier)
    }

    /// The body's movement sampler (`STU_96F1DBCF`): what the match gave
    /// ([`BotBody::set_movement_sample`]). `0E8C`'s knockback anim (st7,
    /// which a splash hit starts) ends once this says grounded (bit 1, st11
    /// on #545), 0.25 s on at the soonest; before, no answer left it for
    /// ever.
    fn movement_sample(&self, _site: Site) -> Option<u16> {
        Some(self.movement_sample)
    }

    fn body_scale(&mut self, site: Site, entity: u32, value: &Value) -> Option<f64> {
        self.target_candidates(site)?
            .iter()
            .find(|body| body.entity == entity)?;
        match value {
            Value::Null | Value::Integer(1) => Some(1.0),
            Value::Float(value) if *value == 1.0 => Some(1.0),
            _ => None,
        }
    }

    fn body_radius(&self, site: Site, entity: u32) -> Option<f64> {
        self.target_candidates(site)?
            .iter()
            .find(|body| body.entity == entity)
            .map(|body| body.radius)
    }

    fn eye(&self, site: Site, entity: u32) -> Option<([f64; 3], [i32; 2])> {
        let body = self
            .target_candidates(site)?
            .iter()
            .find(|body| body.entity == entity)?;
        Some((body.eye_position?, [body.yaw_units(), 0]))
    }

    /// From the body's compiled animation data
    /// ([`crate::anim_lengths::AnimLengths`]).
    fn animation_length(
        &self,
        _site: Site,
        trees: &[u64],
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        self.graphs
            .anim_lengths()
            .length(self.body, trees, alias, category)
    }

    fn animation_output(
        &self,
        _site: Site,
        trees: &[u64],
        query: crate::vm::AnimationQuery,
    ) -> Option<Value> {
        self.graphs.anim_lengths().output(self.body, trees, query)
    }

    /// [INFERENCE] The reconstruction policy for the behaviors the server
    /// starts on its collapsed AI host: the single authored firing placement
    /// selects with an owner position, the patrol always (one candidate each;
    /// the client has no scoring code, AiDefinitions.md).
    fn selects_ai_behavior(&mut self, site: Site) -> Option<bool> {
        Some(match site.graph {
            FIRING_GRAPH => self.owner_position.is_some(),
            PATROL_GRAPH => true,
            _ => false,
        })
    }

    /// [INFERENCE] Only this body's active firing root is a collapsed AI host.
    /// This is metadata for the VM's explicit AI-state lifetime admission,
    /// not native body self-possession or a retail-server implementation.
    fn collapsed_ai_host(&self, site: Site) -> bool {
        site.entity == self.entity && site.graph == FIRING_GRAPH && self.owner_position.is_some()
    }

    /// [INFERENCE] The patrol is written for the AI entity that possesses
    /// the body: it reads the body as `STU_0AC15F78(owner())` (its health
    /// test). Lucy instead aliases that query to its collapsed host's body.
    /// Otherwise as the base world ([`crate::vm::listed_relation`]): a
    /// listed body's controller, which also possesses it now; a spawned
    /// entity's owner, and a projectile's shooter (the damaging Biotic
    /// Orb's aura `1101` on a bot names its instigator
    /// `STU_2B2E2F6D(#40, 0)`, the body that threw the orb).
    /// Bodies have no component 72, so their pet/deployable owner is known
    /// to be entity 0, including this body before targets exist at Entry.
    fn related_entity(&mut self, site: Site, relation: EntityRelation, entity: u32) -> Option<u32> {
        match relation {
            EntityRelation::Owner
                if entity == self.entity
                    || self
                        .targets
                        .as_deref()
                        .is_some_and(|bodies| bodies.iter().any(|body| body.entity == entity)) =>
            {
                Some(0)
            }
            // [INFERENCE] Lucy's collapsed host has no separate AI-control
            // entity. Native requests to that absent entity finish at once.
            EntityRelation::AiControlEntity if entity == self.entity => Some(0),
            EntityRelation::PossessedBody | EntityRelation::CurrentBody
                if site.graph == PATROL_GRAPH && entity == site.entity =>
            {
                Some(entity)
            }
            _ => crate::vm::listed_relation(self.target_candidates(site)?, relation, entity),
        }
    }

    fn target_candidates(&self, _site: Site) -> Option<&[TargetCandidate]> {
        self.targets.as_deref()
    }

    fn entity_filter_flags(&self, _site: Site, entity: u32) -> Option<u64> {
        self.targets
            .as_deref()?
            .iter()
            .find(|body| body.entity == entity)
            .map(TargetCandidate::filter_word)
    }

    /// A bot has no player: it sees the bodies where they are.
    fn seen_bodies(&self, _site: Site) -> Option<SeenBodies<'_>> {
        Some(SeenBodies::Listed)
    }

    /// `STU_4049CF77`: the bot's AI definition (`1404`, `14AF`) has no
    /// difficulty profiles (`m_difficultyProfiles` null, BotDamage.md), so
    /// the graphs take their authored fallback (the Training Bot's rocket,
    /// `0BA3` node 178: `1961`, 8); another listed body's AI as the match
    /// gives it.
    fn ai_parameter(&mut self, site: Site, entity: u32, identifier: u64) -> Option<Option<f64>> {
        if entity == site.entity {
            return Some(None);
        }
        self.targets
            .as_deref()?
            .iter()
            .find(|body| body.entity == entity || body.controller == Some(entity))
            .map(|body| body.ai_parameter(self.graphs.ai_definitions(), identifier))
    }

    fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        let class = config.get("$")?.as_str()?;
        // The bot's knockback scale (mover mod 26) for Rocket Punch's victim
        // graph `0D07` on it: a Training Bot's graphs hold no movement mod
        // 26, so its default 1 (`lucy_physics::mover::Mover::knockback_scale`).
        if class == "STU_ABE57332" && is_owner(config.get("m_entity")) {
            return Some(Value::Float(1.0));
        }
        if class == "STU_AC829876"
            && self.mode == PRACTICE_RANGE_MODE
            && PRACTICE_BOT_HEROES.contains(&self.hero)
            && site.graph == PRACTICE_NAMEPLATE_PARENT
            && is_owner(config.get("m_entity"))
            && config.get("m_filter").is_some_and(is_nameplate_filter)
        {
            // The stock 0C18 owner gate for its authored 0D24 child. What
            // filter flag 0x100 means natively is unverified.
            return Some(Value::Bool(true));
        }
        // [INFERENCE] Collapsed-host adapters for the firing root's possessed
        // body position, body-yaw aim and absent player, not native possession.
        if site.graph == FIRING_GRAPH && self.owner_position.is_some() {
            let owner = config.get("m_entity");
            let possessed = owner
                .filter(|owner| owner.get("$").and_then(Json::as_str) == Some("STU_0AC15F78"))
                .and_then(|owner| owner.get("m_entity"))
                .is_some_and(|entity| {
                    entity.get("$").and_then(Json::as_str) == Some("STU_B5A0CAF0")
                });
            if possessed {
                match class {
                    "STU_71A87E92" => return self.owner_position.map(Value::Vector),
                    "STU_2200A66D" => {
                        return Some(Value::Vector(crate::expr::aim([self.yaw, 0])));
                    }
                    // This NPC has no player possessor.
                    "STU_295D117D" => return Some(Value::Null),
                    _ => (),
                }
            }
        }
        match class {
            "STU_A3DEF368"
                if self
                    .graphs
                    .mode_variables(self.mode, self.ruleset)
                    .is_some() =>
            {
                Some(Value::Entity(GAME_MODE_ENTITY))
            }
            // See `assumption`.
            "STU_082FA44E" => self.graphs.tunables().value(config).map(Value::Float),
            // See `assumption`.
            "STU_ED45C5E8" => Some(Value::Array(Vec::new())),
            // Is the bot itself of entity kind 1 (Biotic Grenade's auras
            // `0C72` node 16 and `0B99` node 4 ask before their effect):
            // yes, as the target searches take bots (`vm/targets.rs`).
            // Assumption.
            "STU_AC829876"
                if is_owner(config.get("m_entity"))
                    && config.get("m_filter").is_some_and(is_kind_filter) =>
            {
                Some(Value::Bool(true))
            }
            // Whether the body's primary possessor (`STU_DB742151` of the
            // owner) has component 92 (`STU_76AF64F0`): the 104319 reader
            // `CDB700` tests that component (leafall903/ORPHEUS (MIT)
            // `scene.py` `native`, `driver.py` `TRUSTED_NATIVES`; false for
            // a player's controller). An NPC body is possessed by its AI
            // definition (`m_8B9A461F`: `1404` for the Range bodies `1403`,
            // `143E`, `146E`, `14ED`; `14AF` for `14A9`, `14D2`), and both
            // declare component 92. So true: the Training Bot's rocket
            // (`0BA3` node 178) takes its AI damage, not the 19 a player's
            // copy of the volley would deal.
            "STU_D3EB8D87" if is_own_possessor(config.get("m_00903303")) => Some(Value::Bool(true)),
            // IsTutorial (CE8580), as `PlayerWorld` answers it.
            "STU_A77AC2AC" if native_shape(config, class, None) => {
                Some(Value::Bool(self.mode == TUTORIAL_MODE))
            }
            _ => None,
        }
    }
}

/// `{"$": "STU_B5A0CAF0"}`, optionally with a zero `m_EE729DCB`.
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

/// A filter whose only set field is the entity kind 1.
fn is_kind_filter(filter: &Json) -> bool {
    filter.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| match key.as_str() {
            "$" => value.as_str() == Some("STUConfigVarFilter"),
            "m_84065FD1" => value.as_u64() == Some(1),
            _ => matches!(value, Json::Null) || value.as_u64() == Some(0),
        })
    })
}

/// `STU_DB742151` (the primary possessor) of the owner.
fn is_own_possessor(config: Option<&Json>) -> bool {
    config.is_some_and(|config| {
        native_shape(config, "STU_DB742151", Some("m_entity")) && is_owner(config.get("m_entity"))
    })
}

/// The stock filter: its set fields (not null, not zero) are exactly the
/// candidate mask and the 0x100 exclusion.
fn is_nameplate_filter(filter: &Json) -> bool {
    let Some(fields) = filter.as_object() else {
        return false;
    };
    let set = |value: &Json| match value {
        Json::Null | Json::Bool(false) => false,
        Json::Number(number) => number.as_f64() != Some(0.0),
        _ => true,
    };
    let mut expected = [("$", false), ("m_84065FD1", false), ("m_4EA686DB", false)];
    for (key, value) in fields.iter().filter(|(_, value)| set(value)) {
        let matches = match key.as_str() {
            "$" => value.as_str() == Some("STUConfigVarFilter"),
            "m_84065FD1" => value.as_u64() == Some(0x3fff_ffff),
            "m_4EA686DB" => value.as_u64() == Some(0x100),
            _ => false,
        };
        let Some(seen) = expected.iter_mut().find(|(name, _)| name == key) else {
            return false;
        };
        if !matches {
            return false;
        }
        seen.1 = true;
    }
    expected.iter().all(|(_, seen)| *seen)
}

#[derive(Debug, Eq, PartialEq)]
pub enum BotError {
    MissingBody(u64),
    DeathOrder { frame: u32, last: u32 },
    Script(InitFault),
}

impl fmt::Display for BotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBody(body) => write!(f, "no statescript data for entity body {body:016X}"),
            Self::DeathOrder { frame, last } => {
                write!(
                    f,
                    "bot death at frame {frame} predates its script frame {last}"
                )
            }
            Self::Script(error) => error.fmt(f),
        }
    }
}

impl Error for BotError {}

impl From<InitFault> for BotError {
    fn from(error: InitFault) -> Self {
        Self::Script(error)
    }
}

/// Where and as what an NPC body starts.
#[derive(Clone, Debug)]
pub struct BotSpawn<'a> {
    /// The entity body definition (`0x0400…`).
    pub body: u64,
    pub hero: u64,
    /// The hero's display name (`075` `m_0EDCE350`, "Training Bot"); empty
    /// for none. See [`NAMEPLATE_TEXT`].
    pub name: &'a str,
    pub entity: u32,
    /// Native pose, bound before any body graph's Entry runs.
    pub position: [f64; 3],
    /// Movement-record units, 65536 per turn.
    pub yaw: i32,
    pub frame: u32,
    pub mode: u64,
    pub ruleset: u64,
    pub vitals: SharedVitals,
    /// The firing placement's position; none for a bot without one.
    pub firing_position: Option<[f64; 3]>,
    /// The patrol's route, for a spawner that lists [`PATROL_GRAPH`]: the
    /// behavior starts with the body and asks the server's walker for each
    /// walk ([`BotBody::move_goal`]).
    pub patrol: Option<Patrol<'a>>,
    /// The map's collision, for the body's ray casts; none: no map.
    pub map_rays: Option<&'a Arc<dyn MapRays>>,
}

/// A patrolling spawner's overrides of [`PATROL_GRAPH`]'s variables.
#[derive(Clone, Copy, Debug)]
pub struct Patrol<'a> {
    /// [`PATROL_ROUTE`]: the hint points' positions, in order.
    pub route: &'a [[f64; 3]],
    /// [`PATROL_INDEX`].
    pub index: i64,
}

/// An NPC body's statescript on the server clock (`BotScript` in bot.py).
pub struct BotBody {
    component: Component,
    world: BotWorld,
    /// The AI behaviors the server started (firing, patrol): the server's
    /// own, so the observers' frames leave them out.
    behaviors: Vec<u16>,
    frame: u32,
    death_frame: Option<u32>,
}

impl BotBody {
    /// Run the body's graphs through their spawn frame and start the AI
    /// behaviors the server gives it: with a firing position and AI weapon
    /// buttons the firing behavior with its scoped reset, with a route the
    /// patrol. Each nameplate instance (`0D24`) then gets the name as
    /// its text override ([`NAMEPLATE_TEXT`]). Nothing enables the plate
    /// (`#8807`): the client shows it by itself (`docs/notes/behavior.md`,
    /// "When a bot's plate shows").
    pub fn start(
        graphs: Arc<GraphStore>,
        spawn: BotSpawn<'_>,
        unknowns: Unknowns,
    ) -> Result<Self, BotError> {
        let body = graphs
            .entity_body(spawn.body)
            .ok_or(BotError::MissingBody(spawn.body))?;
        let weapon_buttons: Vec<_> = body
            .ai_weapon_buttons
            .iter()
            .filter_map(|(slot, button)| {
                Some((slot.parse().ok()?, u8::try_from(button.as_u64()?).ok()?))
            })
            .collect();
        let firing = !weapon_buttons.is_empty() && graphs.graph(FIRING_GRAPH).is_some();
        let mut roots = body_roots(body)?;
        // Hero-body defaults (players use the same schema). Non-hero
        // definitions can declare entity references, which need world
        // binding context: docs/dev/loose-ends.md "Non-hero root defaults".
        if body.hero.is_some() {
            crate::vm::body_defaults(&mut roots, &graphs)?;
        }
        // Native construction bootstraps base HP before scripts are available.
        // The body's HealthPool states now own the actual pool records.
        let previous_vitals = std::mem::replace(
            &mut *spawn.vitals.lock().expect("bot vitals poisoned"),
            crate::vitals::Vitals::empty(),
        );
        let health = previous_vitals.total();
        let mut world = BotWorld {
            graphs: Arc::clone(&graphs),
            entity: spawn.entity,
            position: spawn.position,
            yaw: spawn.yaw,
            hero: spawn.hero,
            body: spawn.body,
            mode: spawn.mode,
            ruleset: spawn.ruleset,
            weapon_buttons,
            owner_position: spawn.firing_position.filter(|_| firing),
            targets: None,
            foreign_variables: Arc::from([]),
            unknowns,
            vitals: Arc::clone(&spawn.vitals),
            criteria: Vec::new(),
            voice: VoiceState::default(),
            movement_sample: BOT_MOVEMENT_SAMPLE,
            health_changes: Vec::new(),
            aura_changes: Vec::new(),
            knockbacks: Vec::new(),
            body_moves: Vec::new(),
            outbox: Vec::new(),
            effects: BodyEffects::default(),
            target_tags: TargetTags::default(),
            map_rays: spawn.map_rays.cloned(),
            revive: None,
        };
        // Pool registration commits only after every startup operation succeeds.
        let initialize = || -> Result<Self, BotError> {
            let mut component = Component::start(
                graphs,
                spawn.entity,
                Variables::from([(OWNER_HEALTH, Value::Float(health))]),
                roots,
                spawn.frame,
                &mut world,
                MAX_INIT_WORK,
            )?;
            component.advance_frame(spawn.frame, &mut world)?;
            let mut behaviors = Vec::new();
            if world.owner_position.is_some()
                && let Some(id) =
                    component.add_instance(FIRING_GRAPH, Variables::new(), &mut world)?
            {
                behaviors.push(id);
                // The reconstructed spawn reset goes to this instance only;
                // other 0013 receivers have their own rules.
                component.queue_message(id, RESET, Variables::new())?;
                component.run_now(&mut world)?;
            }
            if let Some(patrol) = spawn.patrol {
                let route = patrol.route.iter().copied().map(Value::Vector).collect();
                let variables = Variables::from([
                    (PATROL_ROUTE, Value::Array(route)),
                    (PATROL_INDEX, Value::Integer(patrol.index)),
                ]);
                if let Some(id) = component.add_instance(PATROL_GRAPH, variables, &mut world)? {
                    behaviors.push(id);
                    component.run_now(&mut world)?;
                }
            }
            if !spawn.name.is_empty() {
                for id in nameplates(&component) {
                    component.set_instance_variable(
                        id,
                        NAMEPLATE_TEXT,
                        Value::String(spawn.name.to_owned()),
                        &mut world,
                    )?;
                }
            }
            Ok(Self {
                component,
                world,
                behaviors,
                frame: spawn.frame,
                death_frame: None,
            })
        };
        let result = initialize();
        if result.is_err() {
            *spawn.vitals.lock().expect("bot vitals poisoned") = previous_vitals;
        }
        result
    }

    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.component.snapshot()
    }

    pub fn set_foreign_variables(
        &mut self,
        variables: &Arc<[(u32, Variables)]>,
    ) -> Result<(), BotError> {
        if Arc::ptr_eq(&self.world.foreign_variables, variables) {
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.world.foreign_variables, Arc::clone(variables));
        self.component
            .foreign_snapshot_changed(&previous, variables, &mut self.world)?;
        Ok(())
    }

    /// The observer frames' encoder: it leaves the AI behaviors out.
    pub fn encoder<'a>(
        &'a self,
        graphs: &'a GraphStore,
        codecs: &'a CodecTable,
    ) -> SnapshotEncoder<'a> {
        SnapshotEncoder::new(graphs, codecs)
            .with_unknowns(self.world.unknowns)
            .hiding(&self.behaviors)
    }

    pub fn component(&self) -> &Component {
        &self.component
    }

    pub fn world(&self) -> &BotWorld {
        &self.world
    }

    /// What a health change of `kind` with `tags` that `other` is the other
    /// party of (its attacker or healer) becomes on the body
    /// ([`BodyEffects::scale`]): its states' modifiers, their party filters
    /// tested on `other`.
    pub fn combat_scale(&mut self, kind: u64, tags: &mut DamageTags, other: u32) -> Scaled {
        let passed = self.component.passed_party_filters(
            &mut self.world,
            |world| &world.effects,
            kind,
            other,
        );
        self.world.effects.scale(kind, tags, &passed)
    }

    /// The tags the body's states add and suppress now, when a tag came or
    /// went since the last call ([`TargetTags::take_change`]).
    pub fn take_target_tag_change(&mut self) -> Option<TargetTagLists> {
        self.world.target_tags.take_change()
    }

    /// The dashes and velocity actions the body's graphs began since the
    /// last call, for its mover ([`Component::take_motions`]).
    pub fn take_motions(&mut self) -> Vec<Motion> {
        self.component.take_motions()
    }

    /// Authoritative movement states for this body's mover, as on players.
    pub fn movement_modifiers(&mut self) -> Result<Option<MovementModifiers>, BotError> {
        self.component
            .movement_modifiers(&mut self.world)
            .map_err(Into::into)
    }

    /// The game messages the graphs sent other entities since the last
    /// call, in order.
    pub fn take_messages(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.world.outbox)
    }

    /// Body placements the graphs requested since the last call, in order.
    pub fn take_body_moves(&mut self) -> Vec<BodyMove> {
        std::mem::take(&mut self.world.body_moves)
    }

    /// Native movement rows for posed `frame`, as on a player's body
    /// ([`Component::take_move_requests`]).
    pub fn take_move_requests(&mut self, frame: u32) -> Vec<crate::vm::MoveRequest> {
        self.component.take_move_requests(frame)
    }

    /// As on a player's body, report the native arrival/abort at the frame
    /// it occurred; its state takes that plug at the corresponding VM time.
    pub fn finish_move(
        &mut self,
        request: crate::vm::MoveRequest,
        arrived: bool,
        frame: u32,
    ) -> Result<(), BotError> {
        let delay = (u64::from(frame) * FRAME_MS).saturating_sub(self.component.now_ms());
        self.component.finish_move(
            request.instance,
            request.raw_state,
            arrived,
            delay,
            &mut self.world,
        )?;
        Ok(())
    }

    pub fn native_movement_active(&self) -> bool {
        !self.component.owner_dead() && self.component.has_move_requests()
    }

    /// Its movement bits from now on (the body's sampler reads them as its
    /// frames run); true when they changed, so a frame should run to see it.
    pub fn set_movement_sample(&mut self, sample: u16) -> bool {
        std::mem::replace(&mut self.world.movement_sample, sample) != sample
    }

    /// The AI behaviors' instances (firing, patrol) while they run.
    pub fn behaviors(&self) -> &[u16] {
        &self.behaviors
    }

    /// The point the patrol's movement state asks the walker to walk to,
    /// with the state ([`Component::ai_move_requests`]); none between
    /// walks or once dead.
    pub fn move_goal(&self) -> Option<AiMoveRequest> {
        if self.component.owner_dead() {
            return None;
        }
        self.component.ai_move_requests().into_iter().next()
    }

    /// The direction its firing behavior holds the body to
    /// ([`Component::ai_facing`]): `0B92` pos6 the aim it started with,
    /// while the body stands at its place; none on its way back there.
    pub fn facing(&self) -> Option<[f64; 3]> {
        if self.component.owner_dead() {
            return None;
        }
        self.component.ai_facing()
    }

    /// The walker's report that the walk to `goal` ended at world tick
    /// `frame` ([`Component::ai_move_arrived`]); the graph takes it at that
    /// frame's time, when the body next runs.
    pub fn move_arrived(&mut self, goal: AiMoveRequest, frame: u32) -> Result<(), BotError> {
        let delay = u64::from(frame.saturating_sub(self.frame)) * FRAME_MS;
        self.component
            .ai_move_arrived(goal.instance, goal.raw_state, delay, &mut self.world)?;
        Ok(())
    }

    pub fn frame(&self) -> u32 {
        self.frame
    }

    pub fn death_frame(&self) -> Option<u32> {
        self.death_frame
    }

    /// Update the native pose without changing the graph's saved spawn.
    pub fn positioned(&mut self, position: [f64; 3], yaw: i32) {
        self.world.position = position;
        self.world.yaw = yaw;
        if self.world.owner_position.is_some() {
            self.world.owner_position = Some(position);
        }
    }

    /// Whether the body's own graph revives it after a death
    /// ([`REBUILD_GRAPH`]; the tutorial's bots list none).
    pub fn revives_itself(&self) -> bool {
        self.component.snapshot().is_some_and(|snapshot| {
            snapshot
                .instances
                .values()
                .any(|instance| instance.graph == REBUILD_GRAPH)
        })
    }

    /// The authored native revival waiting for the match, once.
    pub fn take_revive(&mut self) -> Option<RevivePlacement> {
        self.world.revive.take()
    }

    /// Restore the shared native pools and this retained runtime at the
    /// revived pose. Every recipient sees 0013, including the firing
    /// placement and 0BA8's rebuild; pool ids, variables and instances stay.
    pub fn revive(&mut self, frame: u32, position: [f64; 3], yaw: i32) -> Result<bool, BotError> {
        if !self.component.owner_dead() {
            return Ok(false);
        }
        self.positioned(position, yaw);
        self.frame = self.frame.max(frame);
        self.component.set_native_frame(self.frame);
        self.world
            .vitals
            .lock()
            .expect("bot vitals poisoned")
            .revive();
        self.health_changed()?;
        self.component.set_owner_dead(false);
        self.component
            .set_entity_variable(DEAD_FLAG, Value::Bool(false), &mut self.world)?;
        self.death_frame = None;
        self.world.revive = None;
        self.component
            .receive_message(0, RESET, Variables::new(), &mut self.world)?;
        Ok(true)
    }

    pub fn take_shots(&mut self) -> Vec<ShotEvent> {
        self.component.take_shots().unwrap_or_default()
    }

    /// Read the authored volley a shot came from, evaluating its configs in
    /// the shot's state (`state.evaluate` in combat.py `_shoot`). None: the
    /// shot's state is no longer a weapon volley of this body.
    pub fn with_shot<T>(
        &mut self,
        shot: &ShotEvent,
        read: impl FnOnce(&Node, &mut dyn FnMut(&Json) -> Result<Value, EvalError>) -> T,
    ) -> Option<T> {
        let Self {
            component, world, ..
        } = self;
        let node = component.shot_node(shot)?;
        let mut evaluate = |config: &Json| component.evaluate_shot_config(shot, config, world);
        Some(read(node, &mut evaluate))
    }

    pub fn passes_weapon_filter(
        &mut self,
        shot: &ShotEvent,
        path: crate::weapons::HitFilterPath,
        candidate: u32,
    ) -> Result<bool, EvalError> {
        self.component
            .passes_weapon_filter(shot, path, candidate, &mut self.world)
    }

    /// The volley count of the state a shot came from, which the other
    /// clients' shot record names (projectiles.py `_show_others`:
    /// `state.volleys`); 0 when that state is gone.
    pub fn shot_volleys(&self, shot: &ShotEvent) -> u8 {
        self.component
            .snapshot()
            .and_then(|snapshot| snapshot.instances.get(&shot.instance))
            .and_then(|instance| instance.states.get(&shot.raw_state))
            .map_or(0, |state| match state.kind {
                crate::vm::StateKind::WeaponVolley { volleys, .. } => volleys,
                _ => 0,
            })
    }

    /// Mirror the shared native pools into the body's health input.
    pub fn health_changed(&mut self) -> Result<(), BotError> {
        let health = self
            .world
            .vitals
            .lock()
            .expect("bot vitals poisoned")
            .total();
        self.component
            .set_entity_variable(OWNER_HEALTH, Value::Float(health), &mut self.world)?;
        self.component.health_changed(&mut self.world)?;
        Ok(())
    }

    /// Set one of the body's entity variables now; the next frame carries
    /// it to the clients when a graph shares it.
    pub fn set_entity_variable(&mut self, id: u32, value: Value) -> Result<(), BotError> {
        self.component
            .set_entity_variable(id, value, &mut self.world)?;
        Ok(())
    }

    /// One of the body's entity variables as stored now (none: never set).
    pub fn entity_variable(&self, id: u32) -> Option<&Value> {
        self.component.snapshot()?.variables.get(&id)
    }

    /// The hit the body took and survived: `0011.025` ([`DAMAGED`]) with
    /// its parameters runs now. The Training Bot's `0E8C` sets its flinch
    /// (#1024, #6500, #1018, synced by st17 for the clients' own flinch
    /// anim) and `0C17` raises its pain criteria 0.1 s later. A body that
    /// doesn't fire never advances on its own, so the script first catches
    /// up to the frame before `frame`; a firing body still runs that frame
    /// for its weapons. False: it is dead or no entry took the message.
    pub fn take_damage(&mut self, frame: u32, parameters: Variables) -> Result<bool, BotError> {
        self.receive_message(frame, 0, DAMAGED, parameters)
    }

    /// A game message from `sender` at world frame `frame` (to the body or
    /// to every entity): its entries run now, after the script caught up
    /// to the frame before (as [`Self::take_damage`]). False: the body is
    /// dead or no entry took it.
    pub fn receive_message(
        &mut self,
        frame: u32,
        sender: u32,
        message: u64,
        parameters: Variables,
    ) -> Result<bool, BotError> {
        if self.component.owner_dead() {
            return Ok(false);
        }
        let before = frame.saturating_sub(1);
        if before > self.frame {
            self.frame = before;
            self.component.advance_frame(before, &mut self.world)?;
        }
        Ok(self
            .component
            .receive_message(sender, message, parameters, &mut self.world)?
            != 0)
    }

    /// A persistent sender (`sender`) let its message to the body go
    /// ([`Component::end_message`]).
    pub fn end_message(&mut self, sender: u32, message: u64) -> Result<(), BotError> {
        Ok(self
            .component
            .end_message(sender, message, &mut self.world)?)
    }

    /// Apply an aura change to the live body at `frame`
    /// ([`Component::change_aura`]): an aura put on it (by a hit or an
    /// ApplyAura elsewhere) or taken off. False: nothing changed (a dead
    /// body takes no aura; the bundle lacks the aura; it already left).
    pub fn change_aura(&mut self, frame: u32, change: &AuraChange) -> Result<bool, BotError> {
        if matches!(change, AuraChange::Apply { .. }) && self.component.owner_dead() {
            return Ok(false);
        }
        let before = frame.saturating_sub(1);
        if before > self.frame {
            self.frame = before;
            self.component.advance_frame(before, &mut self.world)?;
        }
        Ok(self.component.change_aura(change, &mut self.world)?)
    }

    /// The health changes the body's graphs made since the last call.
    pub fn take_health_changes(&mut self) -> Vec<HealthChange> {
        std::mem::take(&mut self.world.health_changes)
    }

    /// The aura changes the body's graphs made since the last call.
    pub fn take_aura_changes(&mut self) -> Vec<AuraChange> {
        std::mem::take(&mut self.world.aura_changes)
    }

    /// Another body's ability graph played `request.graph` on the live
    /// body at `frame` (Rocket Punch's `0D07`, `vm/play.rs`
    /// `Plays::Others`): played as its PlayScript would. False on a dead
    /// body.
    pub fn play_script(&mut self, frame: u32, request: &PlayRequest) -> Result<bool, BotError> {
        if self.component.owner_dead() {
            return Ok(false);
        }
        let before = frame.saturating_sub(1);
        if before > self.frame {
            self.frame = before;
            self.component.advance_frame(before, &mut self.world)?;
        }
        self.component.play_script(request, &mut self.world)?;
        Ok(true)
    }

    /// The knockbacks the body's graphs reported since the last call.
    pub fn take_knockbacks(&mut self) -> Vec<Knockback> {
        std::mem::take(&mut self.world.knockbacks)
    }

    /// Whether the live body has something to run by the end of `frame`.
    /// Graph timers, continuous health changes and native movement keep the
    /// body VM advancing. Idle uncontrolled bots retain the due-only clock.
    pub fn due_by(&self, frame: u32) -> bool {
        !self.component.owner_dead()
            && (self.component.changes_health()
                || self.native_movement_active()
                || self
                    .component
                    .next_due_ms()
                    .is_some_and(|due| due / crate::timeline::FRAME_MS <= u64::from(frame)))
    }

    /// The criteria the body raised on itself since the last call, in order
    /// ([`World::criteria`]).
    pub fn take_criteria(&mut self) -> Vec<RaisedCriteria> {
        std::mem::take(&mut self.world.criteria)
    }

    /// The line the bot says at world tick `tick` for a criteria it raised,
    /// if its voice set answers it now.
    pub fn answer_criteria(&mut self, raised: RaisedCriteria, tick: u32) -> Option<VoiceLine> {
        let set = self.world.graphs.voice_sets().for_body(self.world.body);
        self.world
            .voice
            .answer(set, self.world.entity, raised, tick)
    }

    /// The bodies the body's target searches can find from now on, as the
    /// match placed them this tick.
    pub fn set_target_candidates(&mut self, candidates: &[TargetCandidate]) {
        if let Some(body) = candidates
            .iter()
            .find(|body| body.entity == self.world.entity)
        {
            self.world.position = body.feet;
            let yaw = (body.yaw * 65_536.0 / std::f64::consts::TAU).round_ties_even();
            self.world.yaw = ((yaw + 32_768.0).rem_euclid(65_536.0) - 32_768.0) as i32;
            if self.world.owner_position.is_some() {
                self.world.owner_position = Some(body.feet);
            }
        }
        let targets = self.world.targets.get_or_insert_with(Vec::new);
        targets.clear();
        targets.extend_from_slice(candidates);
    }

    /// Advance a live body one server frame; the firing behavior's owner
    /// moves to `position` (`BotScript.advance_live`). False: nothing ran
    /// (an old frame or a dead bot).
    pub fn advance_live(
        &mut self,
        frame: u32,
        position: Option<[f64; 3]>,
    ) -> Result<bool, BotError> {
        if frame <= self.frame || self.component.owner_dead() {
            return Ok(false);
        }
        self.frame = frame;
        if let Some(position) = position {
            self.positioned(position, self.world.yaw);
        }
        self.component.advance_frame(frame, &mut self.world)?;
        Ok(true)
    }

    /// Deliver the death message (`BotScript.die`): retain the behaviors,
    /// release shots and held buttons, run the frame, set the dead flag
    /// ([`DEAD_FLAG`]) and health 0, then run `003E.025` now. A
    /// bot that dies in its spawn frame runs the death in the next frame,
    /// after its initial frame. False: it was already dead or no entry took
    /// the message. The caller freezes the last live observer baseline
    /// before calling this.
    ///
    /// The dead flag is set for every bot, in upstream's order (before the
    /// health and 003E); upstream sets it for Junkenstein's NPCs only.
    /// Assumption: the retail server set it for any body that died, as no
    /// graph does and the clients' plates and death checks read it.
    pub fn die(&mut self, frame: u32, parameters: Variables) -> Result<bool, BotError> {
        if self.component.owner_dead() {
            return Ok(false);
        }
        if frame < self.frame {
            return Err(BotError::DeathOrder {
                frame,
                last: self.frame,
            });
        }
        self.frame = frame.max(self.frame.saturating_add(1));
        self.component.set_owner_dead(true);
        self.component.discard_shots();
        self.component.release_ai_buttons(&mut self.world)?;
        self.component.advance_frame(self.frame, &mut self.world)?;
        self.component.release_buttons();
        self.component
            .set_entity_variable(DEAD_FLAG, Value::Bool(true), &mut self.world)?;
        // Native combat already owns the death and has emptied these pools.
        self.component
            .set_entity_variable(OWNER_HEALTH, Value::Float(0.0), &mut self.world)?;
        self.death_frame = Some(frame);
        let received = self
            .component
            .receive_message(0, DIED, parameters, &mut self.world)?
            != 0;
        self.component.discard_shots();
        self.component.release_buttons();
        Ok(received)
    }

    /// Run due death events up to the current frame, stopping as soon as a
    /// native revival awaits the match. `each` sees every frame that ran.
    pub fn advance_death(
        &mut self,
        frame: u32,
        mut each: impl FnMut(u32, &Snapshot),
    ) -> Result<(), BotError> {
        if self.death_frame.is_none() {
            return Ok(());
        }
        while self.world.revive.is_none() {
            let Some(due) = self.component.next_due_ms() else {
                break;
            };
            let Ok(due) = u32::try_from(due / crate::timeline::FRAME_MS) else {
                break;
            };
            if due > frame {
                break;
            }
            self.frame = due;
            self.component.advance_frame(due, &mut self.world)?;
            self.component.discard_shots();
            self.component.release_buttons();
            if let Some(snapshot) = self.component.snapshot() {
                each(due, snapshot);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BODY: u64 = 0x0400_0000_0000_1403;
    const NAMED_BODY: u64 = 0x0400_0000_0000_f0fd;
    const TRAINING_BOT: u64 = 0x02e0_0000_0000_016b;
    const ENTITY: u32 = 0xc000_1000;
    const WEAPON: u32 = 0xf0fe;
    const LIVE: u32 = 32;

    fn node(position: u16, class: &str, state: Option<u16>, mut fields: Json) -> Json {
        fields["m_2BBEEAB8"] = json!(state.is_some());
        fields["m_ADEB6E05"] = json!(class.contains("Action"));
        json!({
            "pos":position, "class":class, "uid":position, "rid":position, "remote":-1,
            "state":state, "client_only":false, "server_only":false, "fields":fields,
        })
    }

    fn plug(target: u16, input: &str) -> Json {
        json!({"$":"Plug","links":[[target, input]],"m_FF3DAF1E":[]})
    }

    fn on_message(position: u16, message: u64, target: u16, input: &str) -> Json {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":format!("0x{message:016X}")},
                "m_outPlug":plug(target, input),
            }),
        )
    }

    fn mark(position: u16) -> Json {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({
                "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":LIVE},
                "m_value":{"$":"STUConfigVarBool","m_value":1},
            }),
        )
    }

    fn graph(index: u32, nodes: Vec<Json>, states: Json, entries: Json) -> Json {
        json!({
            "index":index, "items":nodes.len(), "nodes":nodes, "states":states,
            "entries":entries, "remote":[], "sync_vars":[], "containers":{},
            "unknown_nodes":[], "fields":{"m_680A2CB2":[0]},
            "header":{
                "m_nodesBitCount":4, "m_statesBitCount":4, "m_remoteSyncNodesBitCount":4,
                "m_syncVarsBitCount":4
            }
        })
    }

    /// A weapon whose button 20 starts a volley, and a firing behavior whose
    /// reset holds AI weapon slot 0 (button 20) down.
    fn graphs() -> Arc<GraphStore> {
        let weapon = graph(
            WEAPON,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(1, "m_beginPlug")}),
                ),
                node(
                    1,
                    "STUStatescriptStateLogicalButton",
                    Some(0),
                    json!({
                        "m_logicalButton":{"$":"STUConfigVarInt","m_value":20},
                        "m_onGoingDownPlug":plug(2, "m_beginPlug"),
                    }),
                ),
                node(2, "STUStatescriptStateWeaponVolley", Some(1), json!({})),
                on_message(3, RESET, 5, "m_inPlug"),
                on_message(4, DIED, 5, "m_inPlug"),
                mark(5),
            ],
            json!([1, 2]),
            json!([0, 3, 4]),
        );
        let firing = graph(
            FIRING_GRAPH,
            vec![
                on_message(0, RESET, 1, "m_inPlug"),
                node(
                    1,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({
                        "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":LIVE},
                        "m_value":{"$":"STUConfigVarBool","m_value":1},
                        "m_outPlug":plug(2, "m_beginPlug"),
                    }),
                ),
                node(
                    2,
                    "STU_D7F9E1C3",
                    Some(0),
                    json!({
                        "m_14EDDDA7":{"$":"STU_B5A0CAF0"},
                        "m_20BCEE62":{"$":"STUConfigVarBool","m_value":1},
                        "m_A60150E2":{"$":"STUConfigVarInt","m_value":0},
                    }),
                ),
            ],
            json!([2]),
            json!([0]),
        );
        // A body whose one graph is a nameplate stand-in: as the stock 0D24
        // (st56, st57), a state waits for `0C3C.025` and then holds #8807
        // true.
        let nameplate = graph(
            PRACTICE_NAMEPLATE,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(1, "m_beginPlug")}),
                ),
                node(
                    1,
                    "STUStatescriptStateGameMessageEntry",
                    Some(0),
                    json!({
                        "m_gameMessage":{
                            "m_gameMessage":"0x0240000000000C3C"
                        },
                        "m_452862E6":{"$":"Plug","links":[[2, "m_beginPlug"]],"m_FF3DAF1E":[1]},
                    }),
                ),
                node(
                    2,
                    "STUStatescriptStateStack",
                    Some(1),
                    json!({
                        "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":8807},
                        "m_value":{"$":"STUConfigVarBool","m_value":1},
                    }),
                ),
            ],
            json!([1, 2]),
            json!([0]),
        );
        let body = json!({
            "hero":null, "name":"Fixture", "manager":null, "weapons":[],
            "graphs":[{"graph":WEAPON, "m_1EB5A024":null, "m_75408640":0}],
            "ai_weapon_buttons":{"0":20},
        });
        let named = json!({
            "hero":null, "name":"Named", "manager":null, "weapons":[],
            "graphs":[{"graph":PRACTICE_NAMEPLATE, "m_1EB5A024":null, "m_75408640":0}],
            "ai_weapon_buttons":{},
        });
        Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&json!({
                    "version":1, "graphs":[weapon, firing, nameplate], "bodies":{},
                    "entities":{
                        format!("0x{BODY:016X}"):body,
                        format!("0x{NAMED_BODY:016X}"):named,
                    },
                    "missing":[]
                }))
                .unwrap(),
            )
            .unwrap(),
        )
    }

    fn spawn(firing_position: Option<[f64; 3]>) -> BotSpawn<'static> {
        BotSpawn {
            body: BODY,
            hero: TRAINING_BOT,
            name: "Training Bot",
            entity: ENTITY,
            position: firing_position.unwrap_or([0.0; 3]),
            yaw: 0,
            frame: 100,
            mode: PRACTICE_RANGE_MODE,
            ruleset: 0,
            vitals: Arc::new(std::sync::Mutex::new(crate::vitals::Vitals::new(
                200.0, 0.0, 0.0,
            ))),
            firing_position,
            patrol: None,
            map_rays: None,
        }
    }

    /// Match native combat empties the shared pools before notifying scripts.
    fn kill_pools(bot: &mut BotBody, frame: u32) {
        assert!(
            bot.world
                .vitals
                .lock()
                .unwrap()
                .damage(
                    200.0,
                    crate::vitals::Death {
                        time: f64::from(frame) * FRAME_MS as f64 / 1000.0,
                        frame,
                        killer: 0,
                    },
                )
                .killed
        );
        bot.health_changed().unwrap();
    }

    #[test]
    fn failed_start_restores_the_native_pools_after_partial_graph_registration() {
        let owner = json!({"$":"STU_B5A0CAF0","m_EE729DCB":0});
        let current = json!({"$":"STUConfigVarDynamic","m_identifier":9000});
        // Only a registered pool publishes `current`; gate the bounded
        // action cycle on that output so the InitFault proves a mutation.
        let failing = graph(
            WEAPON,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":{"$":"Plug",
                        "links":[[1,"m_beginPlug"],[2,"m_beginPlug"]],"m_FF3DAF1E":[]}}),
                ),
                node(
                    1,
                    "STUStatescriptStateBooleanSwitch",
                    Some(0),
                    json!({
                        "m_condition":current,
                        "m_onTruePlug":plug(3, "m_inPlug"),
                    }),
                ),
                node(
                    2,
                    "STUStatescriptStateHealthPool",
                    Some(1),
                    json!({
                        "m_FA3ECC43":owner,
                        "m_amount":{"$":"STUConfigVarFloat","m_value":25.0},
                        "m_BCFDD2E9":null,
                        "m_7BE02F89":null,
                        "m_7E8B666C":0,
                        "m_69A20070":{"$":"STU_FEDD683C","m_entity":owner},
                        "m_0E8A5C8E":{"$":"STUConfigVarBool","m_value":0},
                        "m_4895B8B6":{"$":"STUConfigVarBool","m_value":1},
                        "m_64839023":{"$":"STUConfigVarBool","m_value":0},
                        "m_CEAB19E8":current,
                    }),
                ),
                node(
                    3,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({
                        "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":LIVE},
                        "m_value":true,
                        "m_outPlug":plug(3, "m_inPlug"),
                    }),
                ),
            ],
            json!([1, 2]),
            json!([0]),
        );
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&json!({
                    "version":1,
                    "graphs":[failing],
                    "bodies":{},
                    "entities":{
                        format!("0x{BODY:016X}"):{
                            "hero":null, "name":"Fixture", "manager":null,
                            "weapons":[], "ai_weapon_buttons":{},
                            "graphs":[{"graph":WEAPON,"m_1EB5A024":null,"m_75408640":0}],
                        },
                    },
                    "missing":[],
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        let spawn = spawn(None);
        let native = Arc::clone(&spawn.vitals);
        let shield = {
            let mut vitals = native.lock().unwrap();
            vitals.damage(
                20.0,
                crate::vitals::Death {
                    time: 0.0,
                    frame: 1,
                    killer: ENTITY,
                },
            );
            vitals
                .add_temporary_pool(PoolKind::Shields, 35.0, 35.0, None)
                .unwrap()
        };
        let Err(error) = BotBody::start(graphs, spawn, Unknowns::Refuse) else {
            panic!("the bounded cyclic action must fail after pool registration");
        };
        assert!(
            matches!(&error, BotError::Script(InitFault::PlugDepth)),
            "{error}"
        );
        let vitals = native.lock().unwrap();
        assert_eq!(vitals.amount(Some(PoolKind::Health), false), 180.0);
        assert_eq!(vitals.amount(Some(PoolKind::Health), true), 200.0);
        assert_eq!(vitals.pool_current(shield), Some(35.0));
        assert_eq!(vitals.total(), 215.0);
        assert!(vitals.death().is_none());
    }

    #[test]
    fn native_movement_keeps_the_bot_vm_clock_running_until_its_completion() {
        let movement = graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(1, "m_beginPlug")}),
                ),
                node(
                    1,
                    "STUStatescriptStateMoveTo",
                    Some(0),
                    json!({
                        "m_B060F688":0,
                        "m_speed":{"$":"STUConfigVarFloat","m_value":5.5},
                        "m_865F3D01":{"$":"STUConfigVarVec3","m_value":{"X":1,"Y":2,"Z":-3}}
                    }),
                ),
            ],
            json!([1]),
            json!([0]),
        );
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&json!({
                    "version":1,"graphs":[movement],"bodies":{},"missing":[],
                    "entities":{format!("0x{BODY:016X}"):{
                        "hero":null,"name":"Native bot","manager":null,"weapons":[],
                        "graphs":[{"graph":42,"m_1EB5A024":null,"m_75408640":0}],
                        "ai_weapon_buttons":{}
                    }}
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        let mut bot = BotBody::start(graphs, spawn(None), Unknowns::Refuse).unwrap();
        let request = bot.take_move_requests(101)[0];
        assert!(bot.native_movement_active());
        assert!(bot.due_by(101), "there are no Wait timers in this graph");
        assert!(bot.advance_live(101, Some([0.0; 3])).unwrap());
        assert!(bot.due_by(102));
        bot.finish_move(request, true, 102).unwrap();
        assert!(bot.advance_live(102, Some([0.0; 3])).unwrap());
        assert!(!bot.native_movement_active());
        // Only the retired row remains, delivered through its native end.
        assert!(
            bot.take_move_requests(102)
                .iter()
                .all(|row| row.end_frame.is_some())
        );
        assert!(!bot.due_by(103));
    }

    /// The Chain Hook's shape: a graph another body played on the bot
    /// names its player (`#40`, its start entry's `m_B60ABDA4`) and sends
    /// him a message (`01C9` rid3 sends `00C6` to `#40` as its pull ends,
    /// which Roadhog's `01C8` waits for). The message waits for the match,
    /// from the bot to him, once.
    #[test]
    fn a_graph_played_on_the_bot_sends_its_player_a_message_through_the_match() {
        const VICTIM: u32 = 43;
        const HOOKER: u32 = 0xa000_0101;
        const PULLED: u64 = 0x0240_0000_0000_00c6;
        let player = json!({"$":"STUConfigVarDynamic","m_identifier":40});
        let victim = graph(
            VICTIM,
            vec![
                node(
                    0,
                    "STU_BB4AC733",
                    None,
                    json!({"m_B60ABDA4":player, "m_outPlug":plug(1, "m_inPlug")}),
                ),
                node(
                    1,
                    "STUStatescriptActionSendGameMessage",
                    None,
                    json!({
                        "m_targets":player,
                        "m_gameMessage":{"$":"STUConfigVarGameMessage",
                            "m_gameMessage":format!("0x{PULLED:016X}")},
                    }),
                ),
            ],
            json!([]),
            json!([0]),
        );
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&json!({
                    "version":1,"graphs":[victim],"bodies":{},"missing":[],
                    "entities":{format!("0x{BODY:016X}"):{
                        "hero":null,"name":"Hooked bot","manager":null,"weapons":[],
                        "graphs":[],"ai_weapon_buttons":{}
                    }}
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        let mut bot = BotBody::start(graphs, spawn(None), Unknowns::Refuse).unwrap();
        let request = PlayRequest {
            target: ENTITY,
            graph: VICTIM,
            variables: Variables::new(),
            creator: HOOKER,
            parameters: Vec::new(),
            policy: 0,
            caller: HOOKER,
            site: Site {
                entity: HOOKER,
                instance: 1,
                graph: 0x01c8,
                node: Some(14),
            },
        };
        assert!(bot.play_script(101, &request).unwrap());
        assert_eq!(
            bot.take_messages(),
            [GameMessage {
                sender: ENTITY,
                target: HOOKER,
                message: PULLED,
                parameters: Variables::new(),
            }]
        );
        assert_eq!(bot.take_messages(), []);
    }

    #[test]
    fn a_nameplate_instance_takes_the_bots_name_as_its_text() {
        let graphs = graphs();
        let named = BotSpawn {
            body: NAMED_BODY,
            ..spawn(None)
        };
        let bot = BotBody::start(Arc::clone(&graphs), named.clone(), Unknowns::Refuse).unwrap();
        let snapshot = bot.snapshot().unwrap();
        let (_, nameplate) = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == PRACTICE_NAMEPLATE)
            .unwrap();
        assert_eq!(
            nameplate.variables.get(&NAMEPLATE_TEXT),
            Some(&Value::String("Training Bot".into()))
        );
        // No name, no override; other graphs never get one.
        let nameless = BotSpawn { name: "", ..named };
        let bot = BotBody::start(Arc::clone(&graphs), nameless, Unknowns::Refuse).unwrap();
        let snapshot = bot.snapshot().unwrap();
        assert!(
            snapshot
                .instances
                .values()
                .all(|instance| !instance.variables.contains_key(&NAMEPLATE_TEXT))
        );
        let bot = BotBody::start(graphs, spawn(None), Unknowns::Refuse).unwrap();
        assert!(
            bot.snapshot()
                .unwrap()
                .instances
                .values()
                .all(|instance| !instance.variables.contains_key(&NAMEPLATE_TEXT))
        );
    }

    #[test]
    fn the_firing_behavior_holds_the_weapon_button_until_the_bot_dies() {
        let graphs = graphs();
        let codecs = CodecTable::client();
        // Without a firing position nothing presses the button.
        let mut idle = BotBody::start(Arc::clone(&graphs), spawn(None), Unknowns::Refuse).unwrap();
        assert!(idle.behaviors().is_empty());
        assert!(
            !idle.due_by(101),
            "idle uncontrolled bodies keep the due-only clock"
        );
        assert!(idle.advance_live(101, None).unwrap());
        assert!(idle.take_shots().is_empty());

        let mut bot = BotBody::start(
            Arc::clone(&graphs),
            spawn(Some([0.0, 0.0, 3.0])),
            Unknowns::Refuse,
        )
        .unwrap();
        assert_eq!(bot.behaviors(), [2]);
        assert_eq!(bot.world().position, [0.0, 0.0, 3.0]);
        let snapshot = bot.snapshot().unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        // The reset reached the behavior only.
        assert_eq!(snapshot.instances[&2].variables[&LIVE], Value::Bool(true));
        assert!(!snapshot.instances[&1].variables.contains_key(&LIVE));
        // The held button went down and fired its one-shot volley.
        assert_eq!(
            snapshot.instances[&1].states[&0].kind,
            crate::vm::StateKind::LogicalButton { down: true }
        );
        assert_eq!(snapshot.instances[&1].states[&1].activation, 1);
        let observed = bot
            .encoder(&graphs, &codecs)
            .project(snapshot, crate::snapshot::View::Observer)
            .unwrap();
        assert_eq!(observed.instance_count(), 1);
        assert!(!bot.advance_live(100, None).unwrap());
        assert!(bot.advance_live(101, Some([1.0, 0.0, 3.0])).unwrap());
        assert_eq!(bot.world().owner_position, Some([1.0, 0.0, 3.0]));
        assert_eq!(bot.world().position, [1.0, 0.0, 3.0]);
        assert!(!bot.take_shots().is_empty());

        assert_eq!(
            bot.die(100, Variables::new()),
            Err(BotError::DeathOrder {
                frame: 100,
                last: 101
            })
        );
        assert!(bot.die(101, Variables::new()).unwrap());
        assert!(bot.component().owner_dead());
        assert_eq!(bot.behaviors(), [2]);
        assert_eq!(bot.frame(), 102);
        assert_eq!(bot.death_frame(), Some(101));
        let snapshot = bot.snapshot().unwrap();
        assert_eq!(
            snapshot.instances.keys().copied().collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(snapshot.instances[&1].variables[&LIVE], Value::Bool(true));
        assert_eq!(snapshot.variables[&OWNER_HEALTH], Value::Float(0.0));
        assert_eq!(
            snapshot.instances[&1].states[&0].kind,
            crate::vm::StateKind::LogicalButton { down: false }
        );
        assert!(bot.take_shots().is_empty());
        // A dead bot neither dies again nor advances live.
        assert!(!bot.die(103, Variables::new()).unwrap());
        assert!(!bot.advance_live(103, None).unwrap());
        let mut frames = Vec::new();
        bot.advance_death(200, |frame, _| frames.push(frame))
            .unwrap();
        assert!(frames.is_empty());
    }

    #[test]
    fn collapsed_ai_states_refuse_unauthorized_bot_contexts() {
        use crate::vm::Root;

        let mut bot =
            BotBody::start(graphs(), spawn(Some([1.0, 2.0, 3.0])), Unknowns::Refuse).unwrap();
        for class in ["STU_E88BA88B", "STU_066B4605"] {
            for (active, entity, graph_id, remote, admitted) in [
                (true, ENTITY, FIRING_GRAPH, -1, true),
                (false, ENTITY, FIRING_GRAPH, -1, false),
                (true, ENTITY, WEAPON, -1, false),
                (true, ENTITY + 1, FIRING_GRAPH, -1, false),
                (true, ENTITY, FIRING_GRAPH, 0, false),
            ] {
                bot.world.owner_position = active.then_some([1.0, 2.0, 3.0]);
                let mut state = node(
                    1,
                    class,
                    Some(0),
                    // No known-absent-target form: 066B4605 retains its
                    // separate existing admission outside the collapsed host.
                    json!({"m_00D49978":{"$":"STU_UnimplementedAiConfig"}}),
                );
                // Preserve the authored client/server flags, including the
                // positive case's is_networked() == true with no remote index.
                state["remote"] = json!(remote);
                let mut fixture = graph(
                    graph_id,
                    vec![
                        node(
                            0,
                            "STUStatescriptEntry",
                            None,
                            json!({"m_outPlug":plug(1, "m_beginPlug")}),
                        ),
                        state,
                    ],
                    json!([1]),
                    json!([0]),
                );
                if remote >= 0 {
                    fixture["remote"] = json!([1]);
                }
                let graphs = Arc::new(
                    GraphStore::from_json(
                        &serde_json::to_vec(&json!({
                            "version":1, "graphs":[fixture], "bodies":{}, "missing":[],
                        }))
                        .unwrap(),
                    )
                    .unwrap(),
                );
                let component = Component::start(
                    graphs,
                    entity,
                    Variables::new(),
                    vec![Root::new(1, graph_id)],
                    0,
                    &mut bot.world,
                    MAX_INIT_WORK,
                )
                .unwrap();
                let snapshot = component.snapshot().unwrap();
                let states = &snapshot.instances[&1].states;
                if admitted {
                    assert!(snapshot.initialization_complete());
                    assert!(snapshot.diagnostics.is_empty());
                    assert!(states[&0].active);
                    assert_eq!(states[&0].kind, crate::vm::StateKind::CollapsedAi);
                } else {
                    assert!(states.is_empty());
                    assert!(matches!(
                        snapshot.diagnostics.as_slice(),
                        [crate::vm::Diagnostic {
                            issue: crate::vm::Issue::UnsupportedState(unsupported),
                            ..
                        }] if unsupported == class
                    ));
                }
            }
        }
    }

    #[test]
    fn the_world_answers_only_the_stock_nameplate_gate_and_firing_owner() {
        let filter = json!({
            "$":"STUConfigVarFilter", "m_84065FD1":0x3fff_ffff_u32, "m_4EA686DB":0x100,
            "m_27CF71D5":0, "m_condition":null,
        });
        let gate = json!({"$":"STU_AC829876", "m_entity":{"$":"STU_B5A0CAF0"}, "m_filter":filter});
        let site = |graph| Site {
            entity: ENTITY,
            instance: 1,
            graph,
            node: Some(1),
        };
        let mut bot = BotBody::start(
            graphs(),
            BotSpawn {
                position: [1.0, 2.0, 3.0],
                yaw: -16384,
                ..spawn(Some([1.0, 2.0, 3.0]))
            },
            Unknowns::Refuse,
        )
        .unwrap();
        let world = &mut bot.world;
        assert_eq!(
            world.entity_position(site(REBUILD_GRAPH), ENTITY),
            Some([1.0, 2.0, 3.0])
        );
        assert_eq!(
            world.entity_facing(site(REBUILD_GRAPH), ENTITY),
            Some([-16384, 0])
        );
        assert_eq!(world.position(ENTITY), [1.0, 2.0, 3.0]);
        assert_eq!(world.entity_position(site(REBUILD_GRAPH), ENTITY + 1), None);
        assert_eq!(world.entity_facing(site(REBUILD_GRAPH), ENTITY + 1), None);
        assert_eq!(
            world.related_entity(site(REBUILD_GRAPH), EntityRelation::AiControlEntity, ENTITY),
            Some(0)
        );
        assert_eq!(
            world.related_entity(
                site(REBUILD_GRAPH),
                EntityRelation::AiControlEntity,
                ENTITY + 1
            ),
            None
        );
        // Entry runs before the match supplies target candidates. A known
        // body has no component 72; an unknown entity is not a known null.
        assert_eq!(
            world.related_entity(site(REBUILD_GRAPH), EntityRelation::Owner, ENTITY),
            Some(0)
        );
        assert_eq!(
            world.related_entity(site(REBUILD_GRAPH), EntityRelation::Owner, ENTITY + 1),
            None
        );
        let other = ENTITY + 1;
        let controller = ENTITY + 2;
        let projectile = ENTITY + 3;
        let deployable = ENTITY + 4;
        world.targets = Some(vec![TargetCandidate {
            possession: crate::expr::BodyPossession::same(Some(other)),
            transform: None,
            model_frames: None,
            eye_position: None,
            published_hero: None,
            entity: other,
            movement_parent: None,
            team: Some(1),
            dead: false,
            filter: 0,
            controller: Some(controller),
            player: Some(controller),
            ai: false,
            ai_control: None,
            feet: [0.0; 3],
            height: 1.8,
            velocity: Some(crate::vm::BodyVelocity::unparented([0.0; 3])),
            radius: 0.4,
            yaw: 0.0,
            tags: None,
            health: None,
            spawned: vec![
                crate::vm::OwnedEntity {
                    entity: projectile,
                    projectile: true,
                    health: None,
                },
                crate::vm::OwnedEntity {
                    entity: deployable,
                    projectile: false,
                    health: None,
                },
            ],
            hardpoints: None,
        }]);
        for (relation, entity, expected) in [
            (EntityRelation::Owner, ENTITY, Some(0)),
            (EntityRelation::Owner, other, Some(0)),
            (EntityRelation::Owner, projectile, Some(controller)),
            (EntityRelation::Owner, deployable, Some(controller)),
            (EntityRelation::Owner, ENTITY + 5, None),
            (EntityRelation::Shooter, projectile, Some(other)),
            (EntityRelation::Shooter, deployable, Some(0)),
            (EntityRelation::Shooter, other, Some(0)),
            (EntityRelation::Shooter, ENTITY + 5, None),
            (EntityRelation::Controller, other, Some(controller)),
            (EntityRelation::PossessedBody, controller, Some(other)),
            (EntityRelation::PossessedBody, ENTITY, None),
        ] {
            assert_eq!(
                world.related_entity(site(REBUILD_GRAPH), relation, entity),
                expected,
                "{relation:?} of {entity:08X}"
            );
        }
        assert_eq!(
            world.related_entity(site(PATROL_GRAPH), EntityRelation::PossessedBody, ENTITY),
            Some(ENTITY)
        );
        let placement = RevivePlacement {
            position: Some([4.0, 5.0, 6.0]),
            heading: Some(90.0),
        };
        assert!(!world.revive(site(REBUILD_GRAPH), ENTITY + 1, placement));
        assert_eq!(world.revive, None);
        assert!(world.revive(site(REBUILD_GRAPH), ENTITY, placement));
        assert_eq!(world.revive.take(), Some(placement));
        assert_eq!(
            world.native(site(PRACTICE_NAMEPLATE_PARENT), &gate),
            Some(Value::Bool(true))
        );
        assert_eq!(world.native(site(0x0a5b), &gate), None);
        let mut other_filter = gate.clone();
        other_filter["m_filter"]["m_66747E7D"] = json!(2);
        assert_eq!(
            world.native(site(PRACTICE_NAMEPLATE_PARENT), &other_filter),
            None
        );
        let mut other_owner = gate.clone();
        other_owner["m_entity"] = json!({"$":"STU_1FF67CA6"});
        assert_eq!(
            world.native(site(PRACTICE_NAMEPLATE_PARENT), &other_owner),
            None
        );
        world.hero = 0x02e0_0000_0000_0170;
        assert_eq!(world.native(site(PRACTICE_NAMEPLATE_PARENT), &gate), None);

        let possessed = json!({"$":"STU_0AC15F78","m_entity":{"$":"STU_B5A0CAF0"}});
        let position = json!({"$":"STU_71A87E92","m_entity":possessed});
        let possessor = json!({"$":"STU_295D117D","m_entity":possessed});
        let facing = json!({"$":"STU_2200A66D","m_entity":possessed});
        let firing_test_yaw = world.yaw;
        world.yaw = 0;
        assert_eq!(
            world.native(site(FIRING_GRAPH), &facing),
            Some(Value::Vector([0.0, 0.0, 1.0]))
        );
        world.yaw = 16_384;
        assert_eq!(
            world.native(site(FIRING_GRAPH), &facing),
            Some(Value::Vector([
                1.0,
                0.0,
                f64::from(std::f64::consts::FRAC_PI_2.cos() as f32)
            ]))
        );
        assert_eq!(
            world.related_entity(site(FIRING_GRAPH), EntityRelation::PossessedBody, ENTITY),
            None,
            "the collapsed-host native adapter is not native body self-possession"
        );
        world.yaw = firing_test_yaw;
        assert_eq!(world.native(site(WEAPON), &facing), None);
        let mut foreign_facing = facing.clone();
        foreign_facing["m_entity"]["m_entity"] = json!({"$":"STU_1FF67CA6"});
        assert_eq!(world.native(site(FIRING_GRAPH), &foreign_facing), None);
        assert_eq!(world.selects_ai_behavior(site(FIRING_GRAPH)), Some(true));
        assert!(world.collapsed_ai_host(site(FIRING_GRAPH)));
        assert!(!world.collapsed_ai_host(site(WEAPON)));
        assert!(!world.collapsed_ai_host(site(PATROL_GRAPH)));
        assert!(!world.collapsed_ai_host(Site {
            entity: ENTITY + 1,
            ..site(FIRING_GRAPH)
        }));
        assert_eq!(
            world.native(site(FIRING_GRAPH), &position),
            Some(Value::Vector([1.0, 2.0, 3.0]))
        );
        assert_eq!(
            world.native(site(FIRING_GRAPH), &possessor),
            Some(Value::Null)
        );
        assert_eq!(world.native(site(WEAPON), &position), None);
        assert_eq!(world.ai_weapon_button(0), Some(20));
        assert_eq!(world.ai_weapon_button(1), None);
        world.owner_position = None;
        assert_eq!(
            world.entity_position(site(REBUILD_GRAPH), ENTITY),
            Some([1.0, 2.0, 3.0])
        );
        assert_eq!(world.selects_ai_behavior(site(FIRING_GRAPH)), Some(false));
        assert!(!world.collapsed_ai_host(site(FIRING_GRAPH)));
        assert_eq!(world.native(site(FIRING_GRAPH), &position), None);
        assert_eq!(world.native(site(FIRING_GRAPH), &facing), None);

        world.owner_position = Some([1.0, 2.0, 3.0]);
        let mut candidate = TargetCandidate {
            possession: crate::expr::BodyPossession::same(Some(ENTITY + 1)),
            velocity: None,
            transform: None,
            model_frames: None,
            eye_position: None,
            published_hero: None,
            entity: ENTITY + 1,
            movement_parent: None,
            team: None,
            dead: false,
            filter: 0,
            controller: None,
            player: None,
            ai: false,
            ai_control: None,
            feet: [4.0, 5.0, 6.0],
            height: 1.8,
            radius: 0.4,
            yaw: std::f64::consts::PI,
            tags: None,
            health: None,
            spawned: Vec::new(),
            hardpoints: None,
        };
        bot.set_target_candidates(std::slice::from_ref(&candidate));
        assert_eq!(
            bot.world
                .entity_filter_flags(site(REBUILD_GRAPH), ENTITY + 1),
            Some(candidate.filter_word())
        );
        assert_eq!(
            bot.world.entity_filter_flags(site(REBUILD_GRAPH), ENTITY),
            None
        );
        assert_eq!(
            bot.world.entity_position(site(REBUILD_GRAPH), ENTITY),
            Some([1.0, 2.0, 3.0])
        );
        assert_eq!(
            bot.world.entity_facing(site(REBUILD_GRAPH), ENTITY),
            Some([-16384, 0])
        );
        assert_eq!(
            bot.world.entity_position(site(REBUILD_GRAPH), ENTITY + 1),
            Some([4.0, 5.0, 6.0])
        );
        assert_eq!(
            bot.world
                .related_entity(site(REBUILD_GRAPH), EntityRelation::Owner, ENTITY + 1),
            Some(0)
        );
        assert_eq!(
            bot.world
                .related_entity(site(REBUILD_GRAPH), EntityRelation::Owner, ENTITY + 2),
            None
        );
        assert_eq!(bot.world.owner_position, Some([1.0, 2.0, 3.0]));
        candidate.entity = ENTITY;
        bot.set_target_candidates(std::slice::from_ref(&candidate));
        assert_eq!(
            bot.world.entity_filter_flags(site(REBUILD_GRAPH), ENTITY),
            Some(candidate.filter_word())
        );
        assert_eq!(
            bot.world.entity_position(site(REBUILD_GRAPH), ENTITY),
            Some([4.0, 5.0, 6.0])
        );
        assert_eq!(
            bot.world.entity_facing(site(REBUILD_GRAPH), ENTITY),
            Some([-32768, 0])
        );
        assert_eq!(bot.world.position(ENTITY), [4.0, 5.0, 6.0]);
        assert_eq!(bot.world.owner_position, Some([4.0, 5.0, 6.0]));
    }

    /// `0B92`: pos7 and pos11 save the place and aim it starts with; pos10
    /// has it walk back there (pos22) from more than 0.4 m away, and hold
    /// that aim (pos6) once it is back, whichever way it came.
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn a_firing_bot_pulled_away_walks_back_and_faces_as_before() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let home = [0.0, 0.0, 3.0];
        let mut bot = BotBody::start(
            graphs,
            BotSpawn {
                yaw: 16_384,
                ..spawn(Some(home))
            },
            Unknowns::Tolerate,
        )
        .unwrap();
        let mut frame = 100;
        let mut stand = |bot: &mut BotBody, position, yaw, frames| {
            bot.positioned(position, yaw);
            for _ in 0..frames {
                frame += 1;
                assert!(bot.advance_live(frame, Some(position)).unwrap());
            }
            (bot.move_goal().map(|goal| goal.target), bot.facing())
        };
        let aim = Some(crate::expr::aim([16_384, 0]));
        // pos8 waits 0.5 s (32 frames) before it saves them.
        assert_eq!(stand(&mut bot, home, 16_384, 40), (None, aim));
        // Pulled 5 m off and turned about.
        let away = [5.0, 0.0, 3.0];
        assert_eq!(stand(&mut bot, away, -16_384, 5), (Some(home), None));
        assert_eq!(stand(&mut bot, home, -16_384, 5), (None, aim));
    }

    /// Every authored Range spawner must start without diagnostics and
    /// produce an observer frame, as the match's readiness gate requires.
    /// The firing Training Bot also mounts its nameplate, sends its name
    /// to observers, and runs its death to the end.
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn the_practice_training_bot_starts_its_behavior_and_dies() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let codecs = CodecTable::client();
        let catalog = lucy_testkit::runtime_json("data/ai_spawners_174.json");
        let map = format!("0x{:016X}", lucy_content::maps::PRACTICE_RANGE_MAP);
        let range = &catalog["maps"][map.as_str()];
        let guid = |value: &Json| {
            u64::from_str_radix(value.as_str().unwrap().strip_prefix("0x").unwrap(), 16).unwrap()
        };
        let point = |value: &Json| [0, 1, 2].map(|index| value[index].as_f64().unwrap());
        let mut started = 0;
        for row in range["spawners"].as_array().unwrap() {
            if !row["identifier"].is_null() {
                continue;
            }
            let hero = &catalog["heroes"][row["hero"].as_str().unwrap()];
            let has_graph = |graph| {
                row["graphs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|value| guid(value) as u32 == graph)
            };
            let route: Vec<_> = row["vars"]["0x0D80000000001B23"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|hint| point(&range["hints"][hint.as_str().unwrap()]))
                .collect();
            let position = point(&row["position"]);
            // Match sim::bots::yaw_of for the authored Y-axis quaternion.
            let y = row["rotation"][1].as_f64().unwrap();
            let w = row["rotation"][3].as_f64().unwrap();
            let yaw = (y.atan2(w) * 65536.0 / std::f64::consts::PI).round_ties_even() as i64 as i16
                as i32;
            let bot = BotBody::start(
                Arc::clone(&graphs),
                BotSpawn {
                    body: guid(&hero["body"]),
                    hero: guid(&row["hero"]),
                    name: hero["name"].as_str().unwrap(),
                    position,
                    yaw,
                    ruleset: lucy_content::maps::PRACTICE_RANGE_RULESET,
                    vitals: Arc::new(std::sync::Mutex::new(crate::vitals::Vitals::new(
                        hero["health"].as_f64().unwrap(),
                        hero["armor"].as_f64().unwrap(),
                        hero["shields"].as_f64().unwrap(),
                    ))),
                    firing_position: has_graph(FIRING_GRAPH).then_some(position),
                    patrol: has_graph(PATROL_GRAPH).then(|| Patrol {
                        route: &route,
                        index: row["vars"]["0x0D80000000000027"].as_i64().unwrap(),
                    }),
                    ..spawn(None)
                },
                Unknowns::Tolerate,
            )
            .unwrap();
            let snapshot = bot.snapshot().expect("a running Range body");
            assert!(
                snapshot.initialization_complete(),
                "Range spawner {} (body {:016X}): {:?}",
                row["placeable"],
                bot.world().body,
                snapshot.diagnostics
            );
            assert!(!snapshot.instances.is_empty(), "Range spawner {row:?}");
            let encoder = bot.encoder(&graphs, &codecs);
            let observed = encoder
                .project(snapshot, crate::snapshot::View::Observer)
                .unwrap();
            assert!(observed.instance_count() > 0, "Range spawner {row:?}");
            let full = encoder.full(&observed).unwrap();
            assert!(full.bit_len() > 0);
            started += 1;
        }
        assert_eq!(started, 15, "every standard Range spawner must be ready");
        let mut bot = BotBody::start(
            Arc::clone(&graphs),
            spawn(Some([0.0, 0.0, 3.0])),
            Unknowns::Tolerate,
        )
        .unwrap();
        let snapshot = bot.snapshot().unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        let [behavior] = *bot.behaviors() else {
            panic!("one behavior: {:?}", bot.behaviors());
        };
        assert_eq!(snapshot.instances[&behavior].graph, FIRING_GRAPH);
        let nameplate = practice_nameplate(snapshot).unwrap();
        let parent = snapshot.instances[&nameplate].parent.unwrap();
        assert_eq!(
            snapshot.instances[&parent.0].graph,
            PRACTICE_NAMEPLATE_PARENT
        );
        let name = Value::String("Training Bot".into());
        assert_eq!(
            snapshot.instances[&nameplate]
                .variables
                .get(&NAMEPLATE_TEXT),
            Some(&name)
        );
        let encoder = bot.encoder(&graphs, &codecs);
        let observed = encoder
            .project(snapshot, crate::snapshot::View::Observer)
            .unwrap();
        assert_eq!(observed.instance_count(), snapshot.instances.len() - 1);
        assert_eq!(
            observed.instance_variable(nameplate, NAMEPLATE_TEXT),
            Some(&name)
        );
        let full = encoder.full(&observed).unwrap();
        let mut text = lucy_core::bits::BitWriter::new();
        crate::wire::write_value(&mut text, &name, crate::wire::ValueEncoding::Compact).unwrap();
        assert!(lucy_testkit::contains_bits(
            full.as_bytes(),
            full.bit_len(),
            text.as_bytes(),
            text.bit_len()
        ));
        for frame in 101..=160 {
            assert!(bot.advance_live(frame, Some([0.0, 0.0, 3.0])).unwrap());
        }
        kill_pools(&mut bot, 161);
        assert!(bot.die(161, Variables::new()).unwrap());
        assert_eq!(bot.behaviors(), [behavior]);
        // The death raises the dead flag the health bar reads (0D24 st38),
        // and the observers' frame carries it.
        let dead = bot
            .encoder(&graphs, &codecs)
            .project_next(bot.snapshot().unwrap(), &observed)
            .unwrap();
        assert_eq!(dead.entity_variable(DEAD_FLAG), Some(&Value::Bool(true)));
        assert_ne!(
            observed.entity_variable(DEAD_FLAG),
            Some(&Value::Bool(true))
        );
        let mut frames = Vec::new();
        bot.advance_death(161 + 120, |frame, _| frames.push(frame))
            .unwrap();
        assert!(!frames.is_empty());
        assert!(frames.iter().all(|&frame| frame <= 161 + 120));
        let snapshot = bot.snapshot().unwrap();
        assert!(snapshot.initialization_complete());
        encoder_full(&graphs, &codecs, &bot);
    }

    /// Every Training Bot of the Range lists `0BA8`; the tutorial's don't,
    /// and nothing else in their script asks for a revival: a killed one
    /// waits for the match ([`BotBody::revives_itself`]).
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn only_the_tutorials_training_bots_do_not_revive_themselves() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let start = |body| {
            let spawn = BotSpawn {
                body,
                ..spawn(None)
            };
            BotBody::start(Arc::clone(&graphs), spawn, Unknowns::Tolerate).unwrap()
        };
        for body in [0x1403, 0x143E, 0x146E, 0x14ED] {
            assert!(
                start(0x0400_0000_0000_0000 | body).revives_itself(),
                "{body:04X}"
            );
        }
        for body in [0x14A9, 0x14D2] {
            let mut bot = start(0x0400_0000_0000_0000 | body);
            assert!(!bot.revives_itself(), "{body:04X}");
            kill_pools(&mut bot, 200);
            assert!(bot.die(200, Variables::new()).unwrap());
            // Twice `0BA8`'s 188 ticks.
            bot.advance_death(200 + 2 * 188, |_, _| {}).unwrap();
            assert_eq!(bot.take_revive(), None, "{body:04X}");
        }
    }

    /// 0BA8 saves the actual spawn pose before target candidates exist,
    /// counts down its three seconds while dead and revives the same body.
    /// Its native 0013 rebuild and the firing placement run on retained
    /// instances over two complete lives, with no Rust variable resets.
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn a_respawned_training_bot_rebuilds_itself() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let spawn_position = [12.0, 3.0, -7.0];
        let spawn = BotSpawn {
            position: spawn_position,
            yaw: 16384,
            ..spawn(Some(spawn_position))
        };
        let vitals = Arc::clone(&spawn.vitals);
        let mut bot = BotBody::start(Arc::clone(&graphs), spawn, Unknowns::Tolerate).unwrap();
        assert!(Arc::ptr_eq(&bot.world().vitals, &vitals));
        let initial_pools = vitals.lock().unwrap().component();
        let snapshot = bot.snapshot().unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        assert_eq!(snapshot.entity, ENTITY);
        assert_eq!(
            snapshot.variables.get(&RANGE_BOT).map(crate::expr::truthy),
            Some(true)
        );
        let rebuild = snapshot
            .instances
            .iter()
            .find_map(|(&id, instance)| (instance.graph == REBUILD_GRAPH).then_some(id))
            .expect("the bot body lists 0BA8");
        let permanent: Vec<_> = snapshot
            .instances
            .iter()
            .map(|(&id, instance)| (id, instance.graph))
            .collect();
        let behaviors = bot.behaviors().to_vec();
        assert!(bot.revives_itself());
        let rebuilding = |bot: &BotBody| {
            [0, 1].map(|raw| {
                bot.snapshot().unwrap().instances[&rebuild]
                    .states
                    .get(&raw)
                    .is_some_and(|state| state.active)
            })
        };
        assert_eq!(rebuilding(&bot), [false, false]);
        assert_eq!(
            snapshot.instances[&rebuild].variables.get(&9465),
            Some(&Value::Vector(spawn_position))
        );
        assert_eq!(
            snapshot.instances[&rebuild].variables.get(&13403),
            Some(&Value::Float(90.0))
        );
        bot.set_entity_variable(60000, Value::Integer(123)).unwrap();
        for death in [200, 1000] {
            for frame in bot.frame() + 1..death {
                bot.advance_live(frame, None).unwrap();
            }
            let _ = bot.take_shots();
            bot.positioned([100.0, 4.0, 50.0], -8192);
            kill_pools(&mut bot, death);
            assert!(bot.die(death, Variables::new()).unwrap());
            assert_eq!(bot.behaviors(), behaviors);
            let mut advanced = Vec::new();
            // 3 s starts at the end of the death frame: (death * 16 + 15
            // + 3000) / 16 floors to death + 188, not the old 187 limit.
            let revival = death + 188;
            bot.advance_death(revival - 1, |frame, _| advanced.push(frame))
                .unwrap();
            assert_eq!(bot.take_revive(), None);
            assert!(bot.take_shots().is_empty());
            bot.advance_death(revival + 100, |frame, _| advanced.push(frame))
                .unwrap();
            assert_eq!(bot.frame(), revival);
            assert_eq!(advanced.last(), Some(&revival));
            let paused = bot.component().now_ms();
            bot.advance_death(revival + 200, |_, _| panic!("pending native must pause"))
                .unwrap();
            assert_eq!(bot.component().now_ms(), paused);
            assert_eq!(
                bot.take_revive(),
                Some(RevivePlacement {
                    position: Some(spawn_position),
                    heading: Some(90.0),
                })
            );
            assert_eq!(bot.take_revive(), None);
            assert!(bot.revive(revival, spawn_position, 16384).unwrap());
            assert!(!bot.revive(revival, spawn_position, 16384).unwrap());
            assert_eq!(bot.death_frame(), None);
            assert!(!bot.component().owner_dead());
            assert_eq!(bot.world().position, spawn_position);
            assert_eq!(bot.world().yaw, 16384);
            assert!(Arc::ptr_eq(&bot.world().vitals, &vitals));
            assert_eq!(vitals.lock().unwrap().total(), 200.0);
            assert_eq!(vitals.lock().unwrap().death(), None);
            assert_eq!(vitals.lock().unwrap().component(), initial_pools);
            assert_eq!(bot.entity_variable(DEAD_FLAG), Some(&Value::Bool(false)));
            assert_eq!(
                bot.entity_variable(OWNER_HEALTH),
                Some(&Value::Float(200.0))
            );
            assert_eq!(bot.entity_variable(60000), Some(&Value::Integer(123)));
            assert_eq!(bot.behaviors(), behaviors);
            for &(id, graph) in &permanent {
                assert_eq!(bot.snapshot().unwrap().instances[&id].graph, graph);
            }
            assert_eq!(rebuilding(&bot), [false, true]);
            let mut shots = Vec::new();
            let mut rebuilt = None;
            for frame in revival + 1..=revival + 500 {
                bot.advance_live(frame, None).unwrap();
                if rebuilding(&bot) == [false, false] && rebuilt.is_none() {
                    rebuilt = Some(frame);
                }
                shots.extend(bot.take_shots().into_iter().map(|shot| (frame, shot)));
            }
            // 0BA8's 2.5 s anim starts at the end of revival's frame.
            assert_eq!(rebuilt, Some(revival + 157));
            assert!(!shots.is_empty(), "retained firing behavior must resume");
            // 0013 disables firing for the authored 0B92 2.75 s wait.
            assert!(shots.iter().all(|(frame, _)| *frame >= revival + 172));
        }
        encoder_full(&graphs, &CodecTable::client(), &bot);
    }

    #[test]
    #[ignore = "requires the derived 104319 bot and aura graphs"]
    fn sound_barrier_uses_the_native_bots_shared_pools() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let spawn = spawn(None);
        let vitals = Arc::clone(&spawn.vitals);
        let mut bot = BotBody::start(graphs, spawn, Unknowns::Tolerate).unwrap();
        // The body HealthPool graph replaces the bootstrap; never 200 + 200.
        assert_eq!(vitals.lock().unwrap().total(), 200.0);
        let change = AuraChange::Apply {
            source: None,
            host: ENTITY,
            target: ENTITY,
            aura: 0x04a0_0000_0000_0191,
            instigator: 0xa000_0201,
            creator: 0xa000_0201,
            parameters: vec![(0x0a40_0000_0000_002b, Value::Float(6.0))],
        };
        assert!(bot.change_aura(100, &change).unwrap());
        assert_eq!(vitals.lock().unwrap().total(), 950.0);
        for frame in 101..=475 {
            bot.advance_live(frame, None).unwrap();
            if frame == 101 {
                // Authored 750 / 6 = 125 per second: 16 ms takes 2.
                assert_eq!(vitals.lock().unwrap().total(), 948.0);
            }
            for change in bot.take_health_changes() {
                // 0033 node5's passive shield regen still runs after 3 s.
                // No 073B combat hit is allowed, and those ordinary heals
                // cannot refill a temporary Sound Barrier pool.
                assert_eq!(
                    (change.site.graph, change.site.node, change.heal),
                    (0x0033, Some(5), true)
                );
                assert_eq!(vitals.lock().unwrap().heal(change.amount), 0.0);
            }
        }
        assert_eq!(vitals.lock().unwrap().total(), 200.0);
    }

    /// The pack's Training Bot takes a Heavy Pulse Rifle hit it survives
    /// (`0011.025` with the rifle's tags, graph `0254` rid 25): its flinch
    /// graph `0E8C` sets the strength #1024 to 0.2 for tag `09A2`, with the
    /// direction #1018, and the observers' frame carries both (st17 syncs
    /// them for the clients' own flinch anim); 0.1 s later `0C17` raises one
    /// pain criteria (`0608` or `0609`) on the bot, heard by the bot and its
    /// attacker, and the flinch ends (#1024 back to 0) after its 0.1 s.
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn the_practice_training_bot_flinches_and_raises_its_pain_criteria() {
        const FLINCH: u32 = 0x0e8c;
        const STRENGTH: u32 = 1024;
        const DIRECTION: u32 = 1018;
        // The authored 0.2 as the client's float32.
        let rifle_flinch = Value::Float(f64::from(0.2_f32));
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let codecs = CodecTable::client();
        let mut bot = BotBody::start(Arc::clone(&graphs), spawn(None), Unknowns::Tolerate).unwrap();
        let snapshot = bot.snapshot().unwrap();
        let flinch = snapshot
            .instances
            .iter()
            .find_map(|(&id, instance)| (instance.graph == FLINCH).then_some(id))
            .unwrap();
        let observed = bot
            .encoder(&graphs, &codecs)
            .project(snapshot, crate::snapshot::View::Observer)
            .unwrap();
        assert_ne!(
            observed.instance_variable(flinch, STRENGTH),
            Some(&rifle_flinch)
        );
        let rifle: crate::weapons::DamageTags = [0x03bf, 0x09a2, 0x1e1e, 0x2d2f, 0x4d29]
            .map(|tag| 0x0d80_0000_0000_0000 | tag)
            .into_iter()
            .collect();
        let hit = 130;
        bot.world.vitals.lock().unwrap().damage(
            19.0,
            crate::vitals::Death {
                time: 0.0,
                frame: hit,
                killer: 0,
            },
        );
        bot.health_changed().unwrap();
        assert!(
            bot.take_damage(
                hit,
                Variables::from([
                    (DAMAGE_TAGS, rifle.to_value()),
                    (DAMAGE_SOURCE, Value::Entity(0xa000_0101)),
                    (DAMAGE_AMOUNT, Value::Float(19.0)),
                    (DAMAGE_DIRECTION, Value::Vector([0.0, 0.0, 1.0])),
                ]),
            )
            .unwrap()
        );
        let snapshot = bot.snapshot().unwrap();
        assert!(snapshot.initialization_complete());
        let hurt = bot
            .encoder(&graphs, &codecs)
            .project_next(snapshot, &observed)
            .unwrap();
        assert_eq!(
            hurt.instance_variable(flinch, STRENGTH),
            Some(&rifle_flinch)
        );
        assert_eq!(
            hurt.instance_variable(flinch, DIRECTION),
            Some(&Value::Vector([0.0, 0.0, 1.0]))
        );
        assert!(bot.take_criteria().is_empty(), "the pain waits 0.1 s");
        let mut criteria = Vec::new();
        for frame in hit..hit + 40 {
            if bot.due_by(frame) {
                assert!(bot.advance_live(frame, None).unwrap());
            }
            criteria.extend(
                bot.take_criteria()
                    .into_iter()
                    .map(|raised| (frame, raised.identifier, raised.audience)),
            );
        }
        // 19 of the 181 left is a tenth or more (#7404 / #520, rid 3): the
        // severe pain `0609` (voice set `011D`'s "PnSvr" stimulus `0004`),
        // with `0C17`'s `191D` (more than 5 %, rid 38), which the voice set
        // doesn't answer. The message ran at the start of frame 129 (the one
        // before the hit); its 0.1 s wait (rid 20), in whole frames, is over
        // in frame 136. The pain's audience (#1839, `m_297E0B63`) is the
        // `STU_ED45C5E8` query (no entities, an assumption), then the bot
        // (rid 22) and its attacker (rid 21); `191D` names none.
        let attacker = 0xa000_0101;
        assert_eq!(
            criteria,
            [
                (hit + 6, 0x0d80_0000_0000_0609, Some(vec![ENTITY, attacker])),
                (hit + 6, 0x0d80_0000_0000_191d, None)
            ],
            "{criteria:x?}"
        );
        let settled = bot
            .encoder(&graphs, &codecs)
            .project_next(bot.snapshot().unwrap(), &hurt)
            .unwrap();
        assert_ne!(
            settled.instance_variable(flinch, STRENGTH),
            Some(&rifle_flinch)
        );

        // A Helix Rocket's explosion (`0254` rid 35, its `m_D2D11CE9` tags)
        // carries the splash tag `078D` and not `0302`, so `0E8C` (rid 13,
        // 15) also starts its networked knockback anim, st7 (alias `0174`,
        // no timer: `m_37EE887D`). Its subgraph's movement sampler (st10)
        // writes #545, the body's grounded bit; after its 0.25 s wait (st12)
        // st11 ends the anim once #545 is true. A training bot stands on the
        // ground, so the anim ends then. Before, the bot's world answered no
        // movement sample, #545 stayed unset and the clients played the anim
        // for ever.
        const KNOCKBACK: u16 = 7;
        let explosion: crate::weapons::DamageTags = [0x03bf, 0x04b1, 0x078d, 0x0980, 0x2d30]
            .map(|tag| 0x0d80_0000_0000_0000 | tag)
            .into_iter()
            .collect();
        let blast = hit + 60;
        assert!(
            bot.take_damage(
                blast,
                Variables::from([
                    (DAMAGE_TAGS, explosion.to_value()),
                    (DAMAGE_SOURCE, Value::Entity(0xa000_0101)),
                    (DAMAGE_AMOUNT, Value::Float(40.0)),
                    (DAMAGE_DIRECTION, Value::Vector([0.0, 0.0, 1.0])),
                ]),
            )
            .unwrap()
        );
        let knocked = bot
            .encoder(&graphs, &codecs)
            .project_next(bot.snapshot().unwrap(), &settled)
            .unwrap();
        assert!(knocked.state(flinch, KNOCKBACK).is_some());
        let knockback = |bot: &BotBody| {
            bot.snapshot().unwrap().instances[&flinch]
                .states
                .get(&KNOCKBACK)
                .is_some_and(|state| state.active)
        };
        let mut ended = None;
        for frame in blast..blast + 120 {
            if bot.due_by(frame) {
                assert!(bot.advance_live(frame, None).unwrap());
            }
            if !knockback(&bot) {
                ended = Some(frame);
                break;
            }
        }
        // The message ran at the start of frame `blast - 1`; the 250 ms wait
        // is over in frame `blast - 1 + ceil(250 / 16)`.
        assert_eq!(ended, Some(blast + 15));
        // The observers' frame turns it off.
        let recovered = bot
            .encoder(&graphs, &codecs)
            .project_next(bot.snapshot().unwrap(), &knocked)
            .unwrap();
        assert_ne!(
            recovered.state(flinch, KNOCKBACK),
            knocked.state(flinch, KNOCKBACK)
        );

        // A bot the knockback throws: the match gives it its mover's bits
        // from its next frame on (in the air, rising, moving) until it lands
        // 40 frames on, and runs its frame when they change, as when it is
        // due. The 0.25 s wait is only the anim's minimum: it ends on the
        // landing frame.
        const THROWN: u16 = 1 | 1 << 2 | 1 << 4;
        let throw = blast + 60;
        let landing = throw + 40;
        assert!(
            bot.take_damage(
                throw,
                Variables::from([
                    (DAMAGE_TAGS, explosion.to_value()),
                    (DAMAGE_SOURCE, Value::Entity(0xa000_0101)),
                    (DAMAGE_AMOUNT, Value::Float(40.0)),
                    (DAMAGE_DIRECTION, Value::Vector([0.0, 0.0, 1.0])),
                ]),
            )
            .unwrap()
        );
        assert!(knockback(&bot));
        let mut ended = None;
        for frame in throw..throw + 120 {
            let sample = if (throw + 1..landing).contains(&frame) {
                THROWN
            } else {
                BOT_MOVEMENT_SAMPLE
            };
            if bot.set_movement_sample(sample) || bot.due_by(frame) {
                assert!(bot.advance_live(frame, None).unwrap());
            }
            if !knockback(&bot) {
                ended = Some(frame);
                break;
            }
        }
        assert_eq!(ended, Some(landing));
        encoder_full(&graphs, &codecs, &bot);
    }

    /// The patrol `0B8E` on the Training Bot asks the walker for its route
    /// points on its own timings. The body's spawn frame 100 runs first; the
    /// behavior starts at the end of it (the clock at 1615 ms): its 2 s wait
    /// ends at 3615 ms, its 1 s wait at 4615 ms, in frame 288 (4615 / 16 =
    /// 288.4): `#39` goes from 2 to (2 + 1) % 3 = 0 and the movement state
    /// asks for route point 0. The walker reports the walk over at frame
    /// 300, taken at that frame's end (4815 ms): the point goes, the 1 s
    /// wait runs to 5815 ms, frame 363, and asks for point 1; over at 400,
    /// point 2 at 7415 ms, frame 463; over at 500, point 0 again at 9015
    /// ms, frame 563. The behavior is the server's: the observers' frames
    /// leave it out. A dead bot asks for nothing.
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn the_patrol_asks_for_its_route_points_on_its_graphs_timings() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let codecs = CodecTable::client();
        let route = [[1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]];
        let mut bot = BotBody::start(
            Arc::clone(&graphs),
            BotSpawn {
                patrol: Some(Patrol {
                    route: &route,
                    index: 2,
                }),
                yaw: 16384,
                ..spawn(None)
            },
            Unknowns::Tolerate,
        )
        .unwrap();
        let snapshot = bot.snapshot().unwrap();
        assert!(
            snapshot.initialization_complete(),
            "{:?}",
            snapshot.diagnostics
        );
        let [patrol] = *bot.behaviors() else {
            panic!("one behavior: {:?}", bot.behaviors());
        };
        assert_eq!(snapshot.instances[&patrol].graph, PATROL_GRAPH);
        let observed = bot
            .encoder(&graphs, &codecs)
            .project(snapshot, crate::snapshot::View::Observer)
            .unwrap();
        assert_eq!(observed.instance_count(), snapshot.instances.len() - 1);
        // Runs the body as the match does (a frame when something is due)
        // up to `last`; the first frame it asks for a point, and the point.
        let next_goal = |bot: &mut BotBody, frames: std::ops::RangeInclusive<u32>| {
            for frame in frames {
                if bot.due_by(frame) {
                    assert!(bot.advance_live(frame, None).unwrap());
                }
                if let Some(goal) = bot.move_goal() {
                    return Some((frame, goal));
                }
            }
            None
        };
        let (mut asked, mut goal) = next_goal(&mut bot, 101..=600).unwrap_or_else(|| {
            let snapshot = bot.snapshot().unwrap();
            panic!(
                "no walk asked for: {:?} {:?} {:?}",
                snapshot.diagnostics,
                snapshot.instances[&patrol].variables,
                snapshot.instances[&patrol].states
            )
        });
        assert_eq!((asked, goal.target), (288, route[0]));
        assert_eq!(goal.instance, patrol);
        let mut walks = Vec::new();
        for arrived in [300, 400, 500] {
            // Still asked for until the walk is over.
            assert_eq!(
                next_goal(&mut bot, asked + 1..=arrived - 1),
                Some((asked + 1, goal))
            );
            bot.move_arrived(goal, arrived).unwrap();
            assert!(bot.due_by(arrived));
            assert!(bot.advance_live(arrived, None).unwrap());
            assert_eq!(bot.move_goal(), None);
            (asked, goal) = next_goal(&mut bot, arrived + 1..=arrived + 100).unwrap();
            walks.push((asked, goal.target));
        }
        assert_eq!(walks, [(363, route[1]), (463, route[2]), (563, route[0])]);
        kill_pools(&mut bot, 563);
        assert!(bot.die(563, Variables::new()).unwrap());
        assert_eq!(bot.behaviors(), [patrol]);
        assert_eq!(bot.move_goal(), None);
        // Native combat's health_changed signal ends the retained candidate.
        let revival = bot.frame() + 188;
        bot.advance_death(revival, |_, _| {}).unwrap();
        assert!(!bot.snapshot().unwrap().instances[&patrol].states[&0].active);
        assert_eq!(
            bot.take_revive(),
            Some(RevivePlacement {
                position: Some(spawn(None).position),
                heading: Some(90.0),
            })
        );
        assert!(bot.revive(revival, spawn(None).position, 16384).unwrap());
        assert_eq!(bot.behaviors(), [patrol]);
        // The true branch (pos7 -> pos0) starts pos2's 2 s wait AND
        // pos11's movement state in parallel. Unlike its first entry, this
        // retained instance already has #6948: pos3 reads the last route
        // point immediately. No graph clears that point on death.
        let resumed = bot.move_goal().expect("the retained route resumes now");
        assert_eq!((resumed.target, resumed.instance), (route[0], patrol));
        let restarted = (u64::from(revival) + 1) * FRAME_MS - 1;
        let instance = &bot.snapshot().unwrap().instances[&patrol];
        assert_eq!(instance.states[&1].start_ms, restarted);
        assert_eq!(instance.variables[&PATROL_INDEX], Value::Integer(2));
        assert_eq!(instance.variables[&6948], Value::Vector(route[0]));

        // Death 563 runs through frame564. 0BA8 requests revival at
        // 564*16+15+3000 = 12039 ms, frame752, whose end is 12047 ms.
        // The parallel pos2 wait then finishes at 14047 ms (frame877);
        // its finished plug begins pos10's 1 s wait, ending at 15047 ms
        // (frame940). Only then pos6 increments #39 and pos5 writes #6948.
        let wait_finished = u32::try_from((restarted + 2000) / FRAME_MS).unwrap();
        let advanced = u32::try_from((restarted + 3000) / FRAME_MS).unwrap();
        assert_eq!((revival, wait_finished, advanced), (752, 877, 940));
        for frame in revival + 1..=advanced {
            if bot.due_by(frame) {
                assert!(bot.advance_live(frame, None).unwrap());
            }
            let instance = &bot.snapshot().unwrap().instances[&patrol];
            assert_eq!(
                instance.variables[&PATROL_INDEX],
                if frame < advanced {
                    Value::Integer(2)
                } else {
                    Value::Float(0.0)
                }
            );
            if frame == wait_finished {
                assert!(!instance.states[&1].active);
                assert!(instance.states[&5].active);
                assert_eq!(instance.states[&5].start_ms, restarted + 2000);
            }
        }
        assert_eq!(bot.move_goal(), Some(resumed));
        assert!(!bot.snapshot().unwrap().instances[&patrol].states[&5].active);
        bot.move_arrived(resumed, 950).unwrap();
        assert!(bot.advance_live(950, None).unwrap());
        assert_eq!(bot.move_goal(), None);
        let (asked, goal) = next_goal(&mut bot, 951..=1050).unwrap();
        // pos11's arrival plug starts pos10 at frame950's end, 15215 ms;
        // its 1000 ms timeout reaches pos6/pos5 at frame1013.
        assert_eq!(
            (asked, goal.target, goal.instance),
            (1013, route[1], patrol)
        );
    }

    /// `0C17`'s death branch (rid8, server-only) takes `003E`'s tags
    /// (`003D` → #1605) and killer (`0012` → #392) and, 0.05 s after the
    /// death (frame 200; 3250 ms, in whole frames frame 204), raises `05FB`
    /// on the bot for a killing hit tagged `0644`, else `1C92` for `074E`;
    /// any other hit leaves the line to the clients' own 20 % death cry
    /// (client-only, stimulus `0001`). The kill criteria `071B` names the
    /// killer, not the bot, so the bot keeps none of it. The killing hit's
    /// damage message comes first, with the kill's fields, as the match
    /// sends it (`lucy_sim::bot_script` `BotScripts::died`): it adds no
    /// second cry, but `0C17`'s pain branch still runs (its entry rid0 on
    /// `0011`, server-only; only tag `0262` skips it, rid25): rid34 reads
    /// the health left (#520 = `STU_9B7648C3(self)`, 0 after the kill),
    /// rid35 adds the hit to the last second's damage (#7404 = 200), and
    /// 0.1 s later (rid20; frame 206) rid3 tests `#7404 / #520 < 0.1`. The
    /// VM's division by zero gives 0 (`expr::arithmetic` opcode 26), so the
    /// test holds and rid5 raises the minor pain `0608`, not rid4's severe
    /// `0609`; rid38's `> 0.05` fails, so no `191D`. The match drops every
    /// criteria of a dead bot but its death cries
    /// (`voice_lines::is_death_cry`), so no client hears it.
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn a_dead_training_bot_raises_the_death_cry_its_killing_tags_pick() {
        const KILLER: u32 = 0xa000_0101;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let cry = |tags: &[u64]| {
            let mut bot =
                BotBody::start(Arc::clone(&graphs), spawn(None), Unknowns::Tolerate).unwrap();
            let tags: crate::weapons::DamageTags =
                tags.iter().map(|tag| 0x0d80_0000_0000_0000 | tag).collect();
            let parameters = Variables::from([
                (DAMAGE_TAGS, tags.to_value()),
                (DAMAGE_SOURCE, Value::Entity(KILLER)),
            ]);
            let mut damage = parameters.clone();
            damage.insert(DAMAGE_AMOUNT, Value::Float(200.0));
            bot.world.vitals.lock().unwrap().damage(
                200.0,
                crate::vitals::Death {
                    time: 0.0,
                    frame: 200,
                    killer: KILLER,
                },
            );
            bot.health_changed().unwrap();
            bot.take_damage(200, damage).unwrap();
            assert!(bot.die(200, parameters).unwrap());
            let mut criteria: Vec<_> = Vec::new();
            for frame in 200..=260 {
                bot.advance_death(frame, |_, _| {}).unwrap();
                criteria.extend(
                    bot.take_criteria()
                        .into_iter()
                        .filter(|raised| raised.target == ENTITY)
                        .map(|raised| (frame, raised.identifier)),
                );
            }
            criteria
        };
        const PAIN: (u32, u64) = (206, 0x0d80_0000_0000_0608);
        assert_eq!(cry(&[0x0644]), [(204, 0x0d80_0000_0000_05fb), PAIN]);
        assert_eq!(cry(&[0x03bf, 0x074e]), [(204, 0x0d80_0000_0000_1c92), PAIN]);
        assert_eq!(cry(&[0x03bf, 0x09a2]), [PAIN]);
    }

    /// Biotic Grenade's aura (`053:0267`) on the pack's Training Bot: its
    /// graph `0C71` plays the enemy aura `0C72` on a bot of the other team
    /// than the thrower, whose ModifyHealth (st0) deals 60 from the thrower
    /// at once, and the ally aura `0B99` on a bot of his team, which heals
    /// 100.
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn the_biotic_grenade_aura_damages_an_enemy_bot_and_heals_an_ally() {
        const BIOTIC_GRENADE: u64 = 0x04a0_0000_0000_0267;
        const ANA: u32 = 0xa000_0101;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            Arc::new(GraphStore::load_runtime(&data, "game_graphs_bots_174.json.gz").unwrap());
        let changes = |thrower_team: u8| {
            let mut bot =
                BotBody::start(Arc::clone(&graphs), spawn(None), Unknowns::Tolerate).unwrap();
            let body = |entity, team| TargetCandidate {
                published_hero: None,
                entity,
                velocity: None,
                possession: crate::expr::BodyPossession::same(Some(entity)),
                team: Some(team),
                dead: false,
                filter: (0x80_0000 << team) | 0x1_0041,
                controller: Some(entity & !0xff),
                player: Some(entity & !0xff),
                ai: false,
                ai_control: None,
                feet: [0.0; 3],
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
            bot.set_target_candidates(&[body(ENTITY, 1), body(ANA, thrower_team)]);
            let landed = 130;
            let aura = AuraChange::Apply {
                source: None,
                host: ENTITY,
                target: ENTITY,
                aura: BIOTIC_GRENADE,
                instigator: ANA,
                creator: ANA,
                parameters: Vec::new(),
            };
            assert!(bot.change_aura(landed, &aura).unwrap());
            let mut changes: Vec<_> = bot
                .take_health_changes()
                .into_iter()
                .map(|change| (landed, change))
                .collect();
            for frame in landed..landed + 300 {
                if bot.due_by(frame) {
                    bot.advance_live(frame, None).unwrap();
                }
                changes.extend(
                    bot.take_health_changes()
                        .into_iter()
                        .map(|change| (frame, change)),
                );
            }
            let snapshot = bot.snapshot().unwrap();
            assert!(snapshot.initialization_complete());
            changes
                .into_iter()
                .map(|(frame, change)| {
                    (
                        frame,
                        change.target,
                        change.instigator,
                        change.amount,
                        change.heal,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(changes(0), [(130, ENTITY, ANA, 60.0, false)]);
        assert_eq!(changes(1), [(130, ENTITY, ANA, 100.0, true)]);
    }

    fn status_fixture() -> (Arc<GraphStore>, [TargetCandidate; 2]) {
        const APPLIER: u32 = 0xa000_0101;
        let graphs = Arc::new(
            GraphStore::load_runtime(
                lucy_testkit::runtime_dir().join("data"),
                "game_graphs_bots_174.json.gz",
            )
            .unwrap(),
        );
        // The room supplies these before a real recipient runs.
        // 224E pos9 tests the owner against that actor/tag registry.
        let targets = [(ENTITY, 1), (APPLIER, 0)].map(|(entity, team)| TargetCandidate {
            possession: crate::expr::BodyPossession::same(Some(entity)),
            velocity: None,
            entity,
            team: Some(team),
            dead: false,
            filter: (0x80_0000 << team) | 0x1_0041,
            controller: Some(entity & !0xff),
            player: Some(entity & !0xff),
            ai: false,
            ai_control: None,
            feet: [0.0; 3],
            eye_position: None,
            height: 1.8,
            radius: 0.4,
            yaw: 0.0,
            tags: if entity == ENTITY {
                graphs
                    .entity_body(BODY)
                    .unwrap()
                    .target_tags
                    .clone()
                    .map(Arc::new)
            } else {
                None
            },
            health: None,
            hardpoints: None,
            spawned: Vec::new(),
            movement_parent: None,
            transform: None,
            model_frames: None,
            published_hero: None,
        });
        (graphs, targets)
    }

    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn flashbang_and_sleep_start_the_authored_control_state() {
        const APPLIER: u32 = 0xa000_0101;
        let (graphs, targets) = status_fixture();
        for (aura, kind) in [(0x79, 0x4eb6), (0x26f, 0x676b)] {
            let mut bot = BotBody::start(graphs.clone(), spawn(None), Unknowns::Tolerate).unwrap();
            bot.set_target_candidates(&targets);
            let site = Site {
                entity: ENTITY,
                instance: 1,
                graph: 0x224e,
                node: Some(9),
            };
            assert_eq!(
                bot.world().entity_filter_flags(site, ENTITY),
                Some(targets[0].filter_word())
            );
            assert_eq!(
                bot.world()
                    .has_target_tag(site, ENTITY, 0x0d60_0000_0000_02ed),
                Some(true)
            );
            assert_eq!(
                bot.world()
                    .has_target_tag(site, ENTITY, 0x0d60_0000_0000_02cb),
                Some(false)
            );
            let change = AuraChange::Apply {
                source: None,
                host: ENTITY,
                target: ENTITY,
                aura: 0x04a0_0000_0000_0000 | aura,
                instigator: APPLIER,
                creator: APPLIER,
                parameters: Vec::new(),
            };
            assert!(bot.change_aura(130, &change).unwrap());
            bot.advance_live(130, None).unwrap();
            let snapshot = bot.snapshot().unwrap();
            let reaction = snapshot
                .instances
                .values()
                .find(|instance| instance.graph == 0x224e)
                .expect("the aura must start common CC graph224E");
            assert_eq!(
                reaction.variables[&27606],
                Value::Asset(0x0d80_0000_0000_0000 | kind)
            );
            assert_eq!(reaction.source, APPLIER);
            assert!(
                reaction.states.get(&11).is_some_and(|state| state.active),
                "224E must run its control stack, not only share variables; vars={:?}; active={:?}; diagnostics={:?}; immune={:?}; camera_binding={:?}",
                reaction.variables,
                reaction
                    .states
                    .iter()
                    .filter(|(_, state)| state.active)
                    .collect::<Vec<_>>(),
                snapshot.diagnostics,
                snapshot.entity_variables().get(&2547),
                snapshot.bindings.get(&(0, 888))
            );
            let modifiers = bot
                .movement_modifiers()
                .unwrap()
                .expect("authoritative CC modifiers");
            for index in [17, 18, 19] {
                assert!(
                    modifiers
                        .scalars
                        .values()
                        .any(|modifier| modifier.index == index && modifier.value == 0.0),
                    "CC must export native throttle restriction {index}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn hack_and_emp_start_the_authored_hacked_body_flag() {
        const APPLIER: u32 = 0xa000_0101;
        let (graphs, targets) = status_fixture();
        for (emp, graph, node) in [(false, 0x0b1b, 141), (true, 0x0b32, 6)] {
            let mut bot = BotBody::start(graphs.clone(), spawn(None), Unknowns::Tolerate).unwrap();
            bot.set_target_candidates(&targets);
            // 0B1B pos141 and 0B32 pos6 play the same target graph with
            // 000A=attacker and 006D=false/true for Hack/EMP respectively.
            let request = PlayRequest {
                target: ENTITY,
                graph: 0x0b1f,
                variables: Default::default(),
                creator: APPLIER,
                parameters: vec![
                    (0x0a40_0000_0000_000a, Value::Entity(APPLIER)),
                    (0x0a40_0000_0000_006d, Value::Bool(emp)),
                ],
                policy: 1,
                caller: APPLIER,
                site: Site {
                    entity: APPLIER,
                    instance: 1,
                    graph,
                    node: Some(node),
                },
            };
            assert!(bot.play_script(130, &request).unwrap());
            bot.advance_live(130, None).unwrap();
            let snapshot = bot.snapshot().unwrap();
            assert!(
                snapshot.diagnostics.is_empty(),
                "{:?}",
                snapshot.diagnostics
            );
            let hacked = snapshot
                .instances
                .values()
                .find(|instance| instance.graph == 0x0b1f)
                .expect("the authored hacked-body graph must run on the recipient");
            assert_eq!(hacked.variables.get(&41), Some(&Value::Entity(APPLIER)));
            assert_eq!(hacked.variables.get(&10409), Some(&Value::Bool(emp)));
            // 0B1F pos121/st61 stacks entity #8912=true for this body.
            assert!(hacked.states.get(&61).is_some_and(|state| state.active));
            assert_eq!(
                snapshot.entity_variables().get(&8912),
                Some(&Value::Bool(true))
            );
        }
    }

    /// Mei's spray on a body, a hit every 3 frames: each hit's `0011` and the
    /// contact `00C8` after it (as `sim::bot_script` sends them). `0B77`
    /// counts the hits (`0011` pos0) and the contact refreshes its 1 s hold
    /// (pos11, tags E34/F20), so 30 hits fill the meter and start the
    /// freeze. With `0011` alone the hold ran out at 1 s (hit 30 at 0.428).
    #[test]
    #[ignore = "requires the derived game data's bot graph bundle"]
    fn sustained_freeze_damage_reaches_the_authored_control_state() {
        const APPLIER: u32 = 0xa000_0101;
        let (graphs, targets) = status_fixture();
        let mut bot = BotBody::start(graphs, spawn(None), Unknowns::Tolerate).unwrap();
        bot.set_target_candidates(&targets);
        let change = AuraChange::Apply {
            source: None,
            host: ENTITY,
            target: ENTITY,
            aura: 0x04a0_0000_0000_0169,
            instigator: APPLIER,
            creator: APPLIER,
            parameters: Vec::new(),
        };
        let hit = Variables::from([
            (0x12, Value::Entity(APPLIER)),
            (
                0x3d,
                Value::Array(vec![Value::Asset(0x0d80_0000_0000_0e34)]),
            ),
        ]);
        for number in 0..30 {
            let frame = 130 + number * 3;
            // The direct aura's 0011 listener must exist before its first hit.
            assert!(bot.change_aura(frame, &change).unwrap());
            assert!(bot.take_damage(frame, hit.clone()).unwrap());
            bot.receive_message(frame, 0, CONTACT, hit.clone()).unwrap();
            bot.advance_live(frame, None).unwrap();
            let snapshot = bot.snapshot().unwrap();
            let meters: Vec<_> = snapshot
                .instances
                .values()
                .filter(|instance| instance.graph == 0x0b77)
                .collect();
            assert_eq!(meters.len(), 1);
            if number == 0 {
                // 0B77 pos31/rid28 clamps to the authored binary32 minimum.
                assert_eq!(meters[0].variables[&499], Value::Float(f64::from(0.2_f32)));
            }
            if number == 29 {
                // 0.2 + 29 × 0.0285 reaches the authored clamp's maximum 1.
                assert_eq!(meters[0].variables[&499], Value::Float(1.0));
                assert!(
                    snapshot
                        .instances
                        .values()
                        .any(|instance| instance.graph == 0x224e
                            && instance.states.get(&11).is_some_and(|state| state.active)),
                    "the meter must start the authored freeze reaction"
                );
            }
        }
    }

    fn encoder_full(graphs: &GraphStore, codecs: &CodecTable, bot: &BotBody) {
        let encoder = bot.encoder(graphs, codecs);
        let projected = encoder
            .project(bot.snapshot().unwrap(), crate::snapshot::View::Observer)
            .unwrap();
        encoder.full(&projected).unwrap();
    }
}
