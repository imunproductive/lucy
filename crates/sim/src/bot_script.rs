//! The training bots' statescript: each bot's body script on the server
//! clock, its weapons and its death, and what every client gets of it.
//!
//! The room side follows `ow174/game/match.py` (`_prepare_bot_script`,
//! `_pending_bot_scripts`) and `ow174/game/combat.py` (`_bot_weapons`,
//! `_bot_died`, `_advance_bot_death`, `_respawn_bot`); the script itself is
//! [`BotBody`] (`ow174/game/script/bot.py`). The client side follows
//! `ow174/game/server.py` (`_BotScriptDelivery`, `queue_bot_live`,
//! `queue_bot_death`, `queue_bot_death_update`, `_flush_bot_frames`,
//! `_project_bot_snapshot`, `_flush_bot_nameplates`, `_queue_bot_snapshot`).

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::Arc,
};

use crate::{
    bots::BOT_EYE,
    bots::Bot,
    combat::{
        BotDamage, BotDeath, PosedProjectile, contact_message, damage_direction, damage_message,
        death_message,
    },
    projectiles::{
        DELIVERY_GRACE, ObservedOut, ObservedProjectile, predicted_sync, projectiles_per_shot,
        spawned_definitions,
    },
    replication::kill_feed_fresh,
    scene::target_tags_component,
    voice_lines::{VoiceLine, VoiceState, is_death_cry},
};
use lucy_content::{
    maps::{GameMap, PRACTICE_RANGE_MAP, PRACTICE_RANGE_MODE},
    voice_sets::VoiceCatalog,
};
use lucy_physics::mover::modifiers::MovementModifiers;
use lucy_script::{
    bot::{BotBody, BotSpawn as ScriptSpawn, RANGE_BOT, practice_nameplate},
    codecs::CodecTable,
    graph::GraphStore,
    mode::EVERY_ENTITY,
    snapshot::{ProjectedSnapshot, SnapshotEncoder, SnapshotError, View},
    stream::{BodyStream, ChangeKey, DeltaKind, ScriptChunk},
    timeline::FRAME_MS,
    vm::{
        AiMoveRequest, AuraChange, BodyEffects, BodyMove, GameMessage, HealthChange, Knockback,
        MapRays, MessageEnd, Motion, PlayRequest, RevivePlacement, Scaled, ShotEvent, Snapshot,
        TargetCandidate, Unknowns,
    },
    weapons::{
        ActorRadii, DamageTags, HitDefinition, ProjectileBallistics, authored_number,
        contact_map_radius, launch_lift, ray_profile,
    },
};
use lucy_wire::entity::{Component, EntityUpdate};

/// At most about a second of missed frames replays the firing bots' weapons
/// (combat.py `COMBAT_CATCH_UP`).
const COMBAT_CATCH_UP: u32 = 64;
/// The metres a hitscan volley reaches when it names none (combat.py `RANGE`,
/// unverified).
const RANGE: f64 = 200.0;

/// A bot's observer projection at one frame. In the Practice Range it also
/// carries the same frame without the practice nameplate, which a client
/// gets until its mode UI (0CB6, whose #14206 the client-only 0D24 reads)
/// has arrived (server.py `_project_bot_snapshot`).
#[derive(Debug)]
pub struct BotFrame {
    full: ProjectedSnapshot,
    plain: Option<Plain>,
}

#[derive(Debug)]
struct Plain {
    child: u16,
    descriptor: (u32, Option<(u16, u16)>),
    stripped: ProjectedSnapshot,
}

/// What the room's bot scripts produced since the clients last looked.
#[derive(Clone, Debug)]
pub enum BotEvent {
    /// A bot's changed live frame: a firing bot's (combat.py
    /// `queue_bot_live`), the nameplate a hit enabled, or the bot's
    /// reaction to a hit.
    Live { entity: u32, frame: Arc<BotFrame> },
    /// The bot died; its script's immediate change, if any
    /// (`queue_bot_death`).
    Death {
        entity: u32,
        frame: Option<Arc<BotFrame>>,
    },
    /// A later frame of the death script (`queue_bot_death_update`).
    DeathUpdate { entity: u32, frame: Arc<BotFrame> },
    /// The same entity returned to life; its stream continues from the
    /// existing acknowledged baseline, not a new create/full-frame pair.
    Revive { entity: u32, frame: Arc<BotFrame> },
}

/// A firing bot's shot: the match flies it against the players and the
/// other team's bots (combat.py `_shoot` for an NPC shooter).
pub struct BotShot {
    pub source: u32,
    pub team: u8,
    /// The world tick it was fired in.
    pub tick: u32,
    pub kind: BotShotKind,
    /// The other clients see it (projectiles.py `fired`: `_show_others`).
    pub observed: bool,
    /// The bot's live frame after the advance that fired it, else its
    /// latest (combat.py `_bot_weapons`: `snapshot or script.latest_live`).
    pub frame: Arc<BotFrame>,
}

// A few shots a tick: boxing the projectile buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum BotShotKind {
    Projectile(PosedProjectile),
    Hitscan {
        source: ShotEvent,
        origin: [f64; 3],
        direction: [f64; 3],
        reach: f64,
        hit: HitDefinition,
        actor_radii: ActorRadii,
        map_radius: f64,
        /// The volley's ray profile (`lucy_script::weapons::ray_profile`).
        ray_profile: Option<u64>,
        shot_frame: u32,
    },
}

struct BotScript {
    entity: u32,
    body: BotBody,
    /// The lifetime's first projection: later ones keep its exclusions.
    initial: ProjectedSnapshot,
    latest_live: Arc<BotFrame>,
    /// The last projection handed out (`BotScript._produced`).
    produced: ProjectedSnapshot,
    /// The world tick of the death and the killer's entity
    /// (`Vitals.death_tick`, `Vitals.killer`).
    death: Option<(u32, u32)>,
    /// The lifetime's voice lines ([`crate::voice_lines`]).
    voice: VoiceState,
    /// Its target tags as component 76, at a revision of
    /// [`BotScripts::tag_revision`], once its states touched one.
    tags: Option<(u64, Component)>,
}

/// Every training bot's script in one room, one slot per spawner.
pub struct BotScripts {
    graphs: Option<Arc<GraphStore>>,
    codecs: Arc<CodecTable>,
    unknowns: Unknowns,
    mode: u64,
    ruleset: u64,
    practice: bool,
    slots: Vec<Option<BotScript>>,
    pending: VecDeque<usize>,
    events: Vec<BotEvent>,
    /// The last world tick the weapons ran (combat.py `Combat.tick`).
    weapons_tick: u32,
    /// The bodies the target searches can find, as the match last placed
    /// them; a new script starts with them.
    targets: Vec<TargetCandidate>,
    /// The bodies' voice sets.
    voice_sets: Arc<VoiceCatalog>,
    /// The lines the bots said since the match last looked.
    voices: Vec<(VoiceLine, [f64; 3])>,
    /// The health changes the bots' graphs made (their auras' heals and
    /// damage) since the match last looked.
    health_changes: Vec<HealthChange>,
    /// The map's collision, for the bodies' ray casts.
    map_rays: Arc<dyn MapRays>,
    /// Counts the bots' target tag changes ([`BotScript::tags`]).
    tag_revision: u64,
}

impl BotScripts {
    /// The bots whose body has a graph in the bot bundle wait for their
    /// script (match.py `_pending_bot_scripts`).
    pub fn new(
        graphs: Option<Arc<GraphStore>>,
        codecs: Arc<CodecTable>,
        unknowns: Unknowns,
        voice_sets: Arc<VoiceCatalog>,
        map: &GameMap,
        bots: &[Bot],
        map_rays: Arc<dyn MapRays>,
    ) -> Self {
        let pending = graphs.as_ref().map_or_else(VecDeque::new, |graphs| {
            bots.iter()
                .enumerate()
                .filter(|(_, bot)| graphs.entity_body(bot.spawn.body).is_some())
                .map(|(slot, _)| slot)
                .collect()
        });
        Self {
            graphs,
            codecs,
            unknowns,
            mode: map.mode_guid,
            ruleset: map.ruleset,
            practice: map.map_guid == PRACTICE_RANGE_MAP && map.mode_guid == PRACTICE_RANGE_MODE,
            slots: bots.iter().map(|_| None).collect(),
            pending,
            events: Vec::new(),
            weapons_tick: 0,
            targets: Vec::new(),
            voice_sets,
            voices: Vec::new(),
            health_changes: Vec::new(),
            map_rays,
            tag_revision: 0,
        }
    }

    /// Every bot that has a script has had it prepared (match.py: the world
    /// waits for `_pending_bot_scripts`).
    pub fn ready(&self) -> bool {
        self.pending.is_empty()
    }

    /// The number of bots still waiting for their script.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn running(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    /// The script of the bot in `slot` as of its last run, while it is
    /// that bot's (`entity`).
    pub(crate) fn snapshot(&self, slot: usize, entity: u32) -> Option<&Snapshot> {
        let script = self.slots.get(slot)?.as_ref()?;
        (script.entity == entity)
            .then(|| script.body.snapshot())
            .flatten()
    }

    pub(crate) fn entity_variables(&self) -> Vec<(u32, lucy_script::wire::Variables)> {
        self.slots
            .iter()
            .flatten()
            .filter_map(|script| script.body.snapshot())
            .map(|snapshot| (snapshot.entity, snapshot.entity_variables()))
            .collect()
    }

    pub(crate) fn set_foreign_variables(
        &mut self,
        variables: &Arc<[(u32, lucy_script::wire::Variables)]>,
    ) {
        for slot in &mut self.slots {
            let Some(script) = slot else { continue };
            if let Err(error) = script.body.set_foreign_variables(variables) {
                eprintln!(
                    "bot {:08X}'s body script failed on foreign variables ({error})",
                    script.entity
                );
                *slot = None;
            }
        }
    }

    /// One script per update, within the loading window and off the
    /// world-create burst (match.py `update`).
    pub(crate) fn prepare_next(&mut self, bots: &[Bot], tick: u32) {
        if let Some(slot) = self.pending.pop_front() {
            self.prepare(slot, &bots[slot], tick);
        }
    }

    /// The bodies every script's target searches can find from now on.
    pub(crate) fn set_target_candidates(&mut self, candidates: &[TargetCandidate]) {
        self.targets.clear();
        self.targets.extend_from_slice(candidates);
        for script in self.slots.iter_mut().flatten() {
            script.body.set_target_candidates(candidates);
        }
    }

    /// Prepare the spawner's one retained script. A firing bot starts its
    /// firing behavior and a patrol spawner its authored patrol.
    fn prepare(&mut self, slot: usize, bot: &Bot, tick: u32) {
        self.slots[slot] = None;
        let Some(graphs) = &self.graphs else {
            return;
        };
        let spawn = ScriptSpawn {
            body: bot.spawn.body,
            hero: bot.spawn.hero,
            name: &bot.spawn.name,
            entity: bot.entity,
            position: bot.position,
            yaw: bot.movement(tick).yaw,
            frame: tick,
            mode: self.mode,
            ruleset: self.ruleset,
            vitals: Arc::clone(&bot.vitals),
            firing_position: (bot.spawn.firing && self.practice).then_some(bot.position),
            patrol: bot.patrol(),
            map_rays: Some(&self.map_rays),
        };
        let started = BotBody::start(Arc::clone(graphs), spawn, self.unknowns)
            .map_err(|error| error.to_string())
            .and_then(|mut body| {
                body.set_target_candidates(&self.targets);
                let snapshot = body.snapshot().ok_or("the script halted")?;
                let initial = body
                    .encoder(graphs, &self.codecs)
                    .project(snapshot, View::Observer)
                    .map_err(|error| error.to_string())?;
                let frame = self
                    .frame(&body, snapshot, &initial)
                    .map_err(|error| error.to_string())?;
                Ok(BotScript {
                    entity: bot.entity,
                    produced: frame.full.clone(),
                    latest_live: Arc::new(frame),
                    initial,
                    body,
                    death: None,
                    voice: VoiceState::default(),
                    tags: None,
                })
            });
        match started {
            Ok(script) => {
                self.slots[slot] = Some(script);
                self.take_tags(slot);
            }
            Err(reason) => eprintln!(
                "{}'s statescript could not start ({reason})",
                bot.spawn.name
            ),
        }
    }

    fn frame(
        &self,
        body: &BotBody,
        snapshot: &Snapshot,
        initial: &ProjectedSnapshot,
    ) -> Result<BotFrame, SnapshotError> {
        let graphs = self.graphs.as_deref().expect("a running bot script");
        project_frame(
            graphs,
            &self.codecs,
            self.unknowns,
            self.practice,
            body.behaviors(),
            snapshot,
            initial,
        )
    }

    /// combat.py `_bot_weapons`: each firing bot's script advances on the
    /// world clock, frame by frame across a gap of missed ticks; its volley
    /// reports become shots and its changed frames go to the clients.
    pub(crate) fn weapons(&mut self, bots: &[Bot], tick: u32) -> Vec<BotShot> {
        let firing = bots
            .iter()
            .zip(&self.slots)
            .any(|(bot, script)| bot.spawn.firing && !bot.dead && script.is_some());
        let mut first = tick;
        if self.weapons_tick != 0 && tick > self.weapons_tick + 1 && firing {
            first = (self.weapons_tick + 1).max((tick + 1).saturating_sub(COMBAT_CATCH_UP));
        }
        self.weapons_tick = tick;
        let mut shots = Vec::new();
        for at in first..=tick {
            for (slot, bot) in bots.iter().enumerate() {
                if !bot.spawn.firing || bot.dead {
                    continue;
                }
                if let Err(reason) = self.fire(slot, bot, at, &mut shots) {
                    eprintln!("{}'s weapon script failed ({reason})", bot.spawn.name);
                    self.slots[slot] = None;
                }
            }
        }
        shots
    }

    fn fire(
        &mut self,
        slot: usize,
        bot: &Bot,
        at: u32,
        shots: &mut Vec<BotShot>,
    ) -> Result<(), String> {
        let Some(script) = self.slots[slot]
            .as_mut()
            .filter(|script| script.body.frame() <= at)
        else {
            return Ok(());
        };
        script.body.set_movement_sample(bot.movement_sample());
        script.body.positioned(bot.position, bot.movement(at).yaw);
        if !script
            .body
            .advance_live(at, Some(bot.position))
            .map_err(|error| error.to_string())?
        {
            return Ok(());
        }
        let mut fired = Vec::new();
        for shot in script.body.take_shots() {
            if let Some(found) = shot_kind(&mut script.body, &shot, bot) {
                fired.push(found);
            }
        }
        let script = self.slots[slot].as_ref().expect("a running bot script");
        let frame = script
            .body
            .snapshot()
            .ok_or_else(|| "the script halted".to_string())
            .and_then(|snapshot| {
                self.frame(&script.body, snapshot, &script.initial)
                    .map_err(|error| error.to_string())
            });
        let script = self.slots[slot].as_mut().expect("a running bot script");
        let changed = match frame {
            Ok(frame) if frame.full != script.produced => {
                script.produced = frame.full.clone();
                script.latest_live = Arc::new(frame);
                true
            }
            Ok(_) => false,
            Err(reason) => return Err(reason),
        };
        shots.extend(fired.into_iter().map(|(kind, observed)| BotShot {
            source: bot.entity,
            team: bot.spawn.team,
            tick: at,
            kind,
            observed,
            frame: Arc::clone(&script.latest_live),
        }));
        if changed {
            self.events.push(BotEvent::Live {
                entity: script.entity,
                frame: Arc::clone(&script.latest_live),
            });
        }
        Ok(())
    }

    /// combat.py `_bot_died`'s script part: the killing hit's damage
    /// message `0011.025` with the kill's fields, then the death message
    /// 003E.025 ([`death_message`]), as a player's body takes them
    /// ([`crate::combat::hit_messages`]); the script's health is 0 for
    /// both, as a player's pools are. Every client registers the death,
    /// with the script's immediate change if it made one (one frame for
    /// both messages). `death.tick` is the world tick of the death.
    pub(crate) fn died(&mut self, death: &BotDeath, bots: &[Bot]) {
        let BotDeath {
            bot: entity,
            killer,
            tick,
            ..
        } = *death;
        let Some(slot) = self.slot(entity) else {
            return;
        };
        let direction = self.hit_direction(killer, slot, bots);
        let script = self.slots[slot].as_mut().expect("a running bot script");
        script.death = Some((tick, killer));
        script
            .body
            .positioned(bots[slot].position, bots[slot].movement(tick).yaw);
        // A Training Bot's death credits no assists (StatCredit.md "Open").
        let (_, parameters) =
            death_message(killer, death.critical, death.loadout, death.tags, &[], None);
        let (_, mut damage) = damage_message(killer, death.dealt, death.tags, direction);
        damage.extend(parameters.clone());
        let (contact, contact_parameters) =
            contact_message(killer, death.taken, death.tags, direction);
        let result = script
            .body
            .health_changed()
            .and_then(|()| script.body.take_damage(tick, damage))
            .and_then(|_| {
                script
                    .body
                    .receive_message(tick, 0, contact, contact_parameters)
            })
            .and_then(|_| {
                let frame = tick.max(script.body.frame());
                script.body.die(frame, parameters)
            })
            .map_err(|error| error.to_string())
            .and_then(|took| {
                if !took {
                    return Ok(None);
                }
                let script = self.slots[slot].as_ref().expect("a running bot script");
                let snapshot = script.body.snapshot().ok_or("the script halted")?;
                let frame = self
                    .frame(&script.body, snapshot, &script.initial)
                    .map_err(|error| error.to_string())?;
                Ok((frame.full != script.produced).then_some(frame))
            });
        match result {
            Ok(frame) => {
                let script = self.slots[slot].as_mut().expect("a running bot script");
                let frame = frame.map(|frame| {
                    script.produced = frame.full.clone();
                    Arc::new(frame)
                });
                self.events.push(BotEvent::Death { entity, frame });
            }
            Err(reason) => {
                eprintln!("bot {entity:08X}'s body script failed on 003E ({reason})");
                self.slots[slot] = None;
            }
        }
    }

    /// Run dead bodies' authored timers, including `0BA8`'s revive request.
    pub(crate) fn advance_deaths(&mut self, bots: &[Bot], tick: u32) {
        for (slot, bot) in bots.iter().enumerate() {
            if !bot.dead {
                continue;
            }
            let Some(script) = self.slots[slot]
                .as_mut()
                .filter(|script| script.body.death_frame().is_some())
            else {
                continue;
            };
            script.body.positioned(bot.position, bot.movement(tick).yaw);
            let graphs = self.graphs.as_deref().expect("a running bot script");
            let BotScript {
                entity,
                body,
                initial,
                produced,
                ..
            } = script;
            let mut failure = None;
            let mut frames = Vec::new();
            let result = body.advance_death(tick, |_, snapshot| {
                if failure.is_some() {
                    return;
                }
                match project_frame(
                    graphs,
                    &self.codecs,
                    self.unknowns,
                    self.practice,
                    &[],
                    snapshot,
                    initial,
                ) {
                    Ok(frame) if frame.full != *produced => {
                        *produced = frame.full.clone();
                        frames.push(Arc::new(frame));
                    }
                    Ok(_) => {}
                    Err(error) => failure = Some(error.to_string()),
                }
            });
            let entity = *entity;
            self.events.extend(
                frames
                    .into_iter()
                    .map(|frame| BotEvent::DeathUpdate { entity, frame }),
            );
            if let Some(reason) = result.err().map(|error| error.to_string()).or(failure) {
                eprintln!("bot {entity:08X}'s death script timer failed ({reason})");
                self.slots[slot] = None;
            }
        }
    }

    pub(crate) fn take_revives(&mut self) -> Vec<(usize, RevivePlacement)> {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(slot, script)| Some((slot, script.as_mut()?.body.take_revive()?)))
            .collect()
    }

    /// Whether the script of the bot in `slot` asks for its revival.
    pub(crate) fn revives_itself(&self, slot: usize) -> bool {
        self.slots[slot]
            .as_ref()
            .is_some_and(|script| script.body.revives_itself())
    }

    /// The bot in `slot` is back at its new pose: its retained script takes
    /// the native revival. A bot whose script stopped starts a new one on
    /// the same body.
    pub(crate) fn revived(&mut self, slot: usize, bot: &Bot, tick: u32) {
        let Some(script) = self.slots[slot].as_mut() else {
            eprintln!(
                "{} ({:08X})'s body script had stopped: a timer revived it, and it starts a new one",
                bot.spawn.name, bot.entity
            );
            bot.vitals.lock().expect("bot vitals poisoned").revive();
            self.prepare(slot, bot, tick);
            if let Some(script) = &self.slots[slot] {
                self.events.push(BotEvent::Revive {
                    entity: bot.entity,
                    frame: Arc::clone(&script.latest_live),
                });
            }
            return;
        };
        script.death = None;
        let revived = script
            .body
            .revive(tick, bot.position, bot.movement(tick).yaw)
            .map_err(|error| error.to_string());
        let frame = revived.and_then(|_| {
            let script = self.slots[slot].as_ref().expect("a retained bot script");
            let snapshot = script.body.snapshot().ok_or("the script halted")?;
            self.frame(&script.body, snapshot, &script.initial)
                .map_err(|error| error.to_string())
        });
        match frame {
            Ok(frame) => {
                let frame = Arc::new(frame);
                let script = self.slots[slot].as_mut().expect("a retained bot script");
                script.produced = frame.full.clone();
                script.latest_live = Arc::clone(&frame);
                self.events.push(BotEvent::Revive {
                    entity: bot.entity,
                    frame,
                });
            }
            Err(reason) => {
                eprintln!("{}'s revival failed ({reason})", bot.spawn.name);
                self.slots[slot] = None;
            }
        }
    }

    /// combat.py `_sync_body_health`: the script's #253 follows the bot's
    /// pools after a hit that didn't kill it.
    pub(crate) fn health_changed(&mut self, entity: u32) {
        let Some(slot) = self.slot(entity) else {
            return;
        };
        let script = self.slots[slot].as_mut().expect("a running bot script");
        if let Err(error) = script.body.health_changed() {
            eprintln!("bot {entity:08X}'s body script failed on its health ({error})");
            self.slots[slot] = None;
        }
    }

    /// A hit the bot survived reaches its script: `0011.025` with the
    /// damage's tags, source, amount and direction
    /// ([`crate::combat::damage_message`]) when its pools took some, then
    /// the contact message `00C8.025` with what the hit brought
    /// ([`crate::combat::contact_message`]); the changed frame (its
    /// flinch) goes to the clients as a live frame.
    pub(crate) fn hurt(&mut self, entity: u32, damage: &BotDamage, bots: &[Bot]) {
        let Some(slot) = self.slot(entity) else {
            return;
        };
        let direction = self.hit_direction(damage.source, slot, bots);
        let (_, parameters) = damage_message(damage.source, damage.dealt, damage.tags, direction);
        let (contact, contact_parameters) =
            contact_message(damage.source, damage.taken, damage.tags, direction);
        let script = self.slots[slot].as_mut().expect("a running bot script");
        let result = (if damage.dealt > 0.0 {
            script.body.take_damage(damage.tick, parameters)
        } else {
            Ok(false)
        })
        .and_then(|hurt| {
            let touched =
                script
                    .body
                    .receive_message(damage.tick, 0, contact, contact_parameters)?;
            Ok(hurt || touched)
        })
        .map_err(|error| error.to_string())
        .and_then(|took| {
            if took {
                self.publish_live(slot)
            } else {
                Ok(())
            }
        });
        if let Err(reason) = result {
            eprintln!("bot {entity:08X}'s body script failed on its damage ({reason})");
            self.slots[slot] = None;
        }
    }

    /// The way a hit from `source` travels to the bot in `slot`: from the
    /// attacker's feet to the bot's, as the match last placed them
    /// (assumption; none when the attacker isn't found).
    fn hit_direction(&self, source: u32, slot: usize, bots: &[Bot]) -> Option<[f64; 3]> {
        self.targets
            .iter()
            .find(|candidate| candidate.entity == source)
            .map(|candidate| candidate.feet)
            .or_else(|| {
                bots.iter()
                    .find(|bot| bot.entity == source)
                    .map(|bot| bot.position)
            })
            .and_then(|from| damage_direction(from, bots[slot].position))
    }

    /// Whether a script runs the graphs of bot `entity` now.
    pub(crate) fn runs(&self, entity: u32) -> bool {
        self.slot(entity).is_some()
    }

    /// The bots whose scripts run now.
    pub(crate) fn entities(&self) -> Vec<u32> {
        self.slots
            .iter()
            .flatten()
            .map(|script| script.entity)
            .collect()
    }

    /// A game message at world tick `tick` ([`crate::messages`]) to the
    /// bot it names, or to every live bot but its sender
    /// ([`EVERY_ENTITY`]): each body's entries run now and a changed frame
    /// goes to the clients as a live frame. A dead bot takes none (as its
    /// damage).
    pub(crate) fn receive_message(&mut self, message: &GameMessage, tick: u32) {
        let everywhere = message.target == EVERY_ENTITY;
        for slot in 0..self.slots.len() {
            let Some(script) = self.slots[slot].as_mut() else {
                continue;
            };
            let named = if everywhere {
                script.entity != message.sender
            } else {
                script.entity == message.target
            };
            if !named {
                continue;
            }
            let entity = script.entity;
            let result = script
                .body
                .receive_message(
                    tick,
                    message.sender,
                    message.message,
                    message.parameters.clone(),
                )
                .map_err(|error| error.to_string())
                .and_then(|took| {
                    if took {
                        self.publish_live(slot)
                    } else {
                        Ok(())
                    }
                });
            if let Err(reason) = result {
                eprintln!("bot {entity:08X}'s body script failed on a game message ({reason})");
                self.slots[slot] = None;
            }
        }
    }

    /// A persistent sender let its message to the live bot `end.target`
    /// go.
    pub(crate) fn end_message(&mut self, end: &MessageEnd) {
        let Some(slot) = self.slot(end.target) else {
            return;
        };
        if self.slots[slot]
            .as_ref()
            .is_some_and(|script| script.death.is_some())
        {
            return;
        }
        let script = self.slots[slot].as_mut().expect("a running bot script");
        let result = script
            .body
            .end_message(end.sender, end.message)
            .map_err(|error| error.to_string())
            .and_then(|()| self.publish_live(slot));
        if let Err(reason) = result {
            eprintln!(
                "bot {:08X}'s body script failed on a message end ({reason})",
                end.target
            );
            self.slots[slot] = None;
        }
    }

    /// An aura comes on the live bot or goes off it (`vm/auras.rs` in
    /// `lucy_script`: Biotic Grenade's `0267`, an ApplyAura's) at world
    /// tick `tick`; its changed frame goes to the clients as a live frame.
    pub(crate) fn change_aura(&mut self, change: &AuraChange, tick: u32) {
        let entity = change.target();
        let Some(slot) = self.slot(entity) else {
            return;
        };
        let script = self.slots[slot].as_mut().expect("a running bot script");
        let result = script
            .body
            .change_aura(tick, change)
            .map_err(|error| error.to_string())
            .and_then(|took| {
                let script = self.slots[slot].as_mut().expect("a running bot script");
                self.health_changes
                    .extend(script.body.take_health_changes());
                if took {
                    self.publish_live(slot)
                } else {
                    Ok(())
                }
            });
        if let Err(reason) = result {
            eprintln!("bot {entity:08X}'s body script failed on an aura ({reason})");
            self.slots[slot] = None;
        }
    }

    /// Another body's ability graph played `request.graph` on the live bot
    /// at world tick `tick` (Rocket Punch's `0D07`): its body script plays
    /// it, and its changed frame goes to the clients as a live frame.
    /// Whether a bot here took it.
    pub(crate) fn play_script(&mut self, request: &PlayRequest, tick: u32) -> bool {
        let entity = request.target;
        let Some(slot) = self.slot(entity) else {
            return false;
        };
        let script = self.slots[slot].as_mut().expect("a running bot script");
        let result = script
            .body
            .play_script(tick, request)
            .map_err(|error| error.to_string())
            .and_then(|took| {
                let script = self.slots[slot].as_mut().expect("a running bot script");
                self.health_changes
                    .extend(script.body.take_health_changes());
                if took {
                    self.publish_live(slot).map(|()| true)
                } else {
                    Ok(false)
                }
            });
        match result {
            Ok(took) => took,
            Err(reason) => {
                eprintln!("bot {entity:08X}'s body script failed on a played graph ({reason})");
                self.slots[slot] = None;
                false
            }
        }
    }

    /// The knockbacks the bots' graphs reported since the last call
    /// (`STU_AFBB59E9`), in order.
    pub fn take_knockbacks(&mut self) -> Vec<Knockback> {
        self.slots
            .iter_mut()
            .flatten()
            .flat_map(|script| script.body.take_knockbacks())
            .collect()
    }

    /// Body placements requested by the bots' graphs since the last call.
    pub fn take_body_moves(&mut self) -> Vec<BodyMove> {
        self.slots
            .iter_mut()
            .flatten()
            .flat_map(|script| script.body.take_body_moves())
            .collect()
    }

    /// The health changes the bots' graphs made since the last call, in
    /// order.
    pub fn take_health_changes(&mut self) -> Vec<HealthChange> {
        std::mem::take(&mut self.health_changes)
    }

    /// The aura changes the bots' ApplyAura states made since the last
    /// call, in order.
    pub fn take_aura_changes(&mut self) -> Vec<AuraChange> {
        self.slots
            .iter_mut()
            .flatten()
            .flat_map(|script| script.body.take_aura_changes())
            .collect()
    }

    /// The statuses and combat modifiers the live bot's states hold.
    pub fn effects(&self, entity: u32) -> Option<&BodyEffects> {
        let script = self.slots.get(self.slot(entity)?)?.as_ref()?;
        Some(&script.body.world().effects)
    }

    pub(crate) fn passes_weapon_filter(
        &mut self,
        shot: &ShotEvent,
        path: lucy_script::weapons::HitFilterPath,
        candidate: u32,
    ) -> bool {
        let Some(script) = self
            .slot(shot.entity)
            .and_then(|slot| self.slots.get_mut(slot))
            .and_then(Option::as_mut)
        else {
            return false;
        };
        match script.body.passes_weapon_filter(shot, path, candidate) {
            Ok(passes) => passes,
            Err(error) => {
                tracing::debug!(target: "lucy::hits", ?shot, candidate, ?path,
                    %error, "weapon target predicate unavailable");
                false
            }
        }
    }

    /// What a health change of `kind` with `tags` on the bot `entity`, with
    /// `other` its attacker or healer, becomes: its states' modifiers
    /// (their party filters tested on `other`, `BotBody::combat_scale`);
    /// none for a bot without a script.
    pub fn combat_scale(
        &mut self,
        entity: u32,
        kind: u64,
        tags: &mut DamageTags,
        other: u32,
    ) -> Scaled {
        match self
            .slot(entity)
            .and_then(|slot| self.slots.get_mut(slot))
            .and_then(Option::as_mut)
        {
            Some(script) => script.body.combat_scale(kind, tags, other),
            None => Scaled::NONE,
        }
    }

    /// The live bots' graph events due by world tick `tick` (a hit's flinch
    /// and pain waits): a bot the weapons didn't run this tick runs the
    /// tick when something is due, and its changed frame goes out. Then the
    /// criteria every bot raised become its voice lines
    /// ([`crate::voice_lines`]).
    pub(crate) fn advance_live(&mut self, bots: &[Bot], tick: u32) {
        for (slot, bot) in bots.iter().enumerate() {
            let Some(script) = self.slots[slot].as_mut() else {
                continue;
            };
            script.body.positioned(bot.position, bot.movement(tick).yaw);
            // A changed movement sample runs the frame too: its sampler
            // follows the body each frame (a knocked bot's landing).
            let resampled = script.body.set_movement_sample(bot.movement_sample());
            if !bot.dead && script.body.frame() < tick && (resampled || script.body.due_by(tick)) {
                let result = script
                    .body
                    .advance_live(tick, Some(bot.position))
                    .map_err(|error| error.to_string())
                    .and_then(|ran| if ran { self.publish_live(slot) } else { Ok(()) });
                if let Err(reason) = result {
                    eprintln!("bot {:08X}'s body script failed ({reason})", bot.entity);
                    self.slots[slot] = None;
                    continue;
                }
            }
            let script = self.slots[slot].as_mut().expect("a running bot script");
            self.health_changes
                .extend(script.body.take_health_changes());
            for criteria in script.body.take_criteria() {
                // A dead bot says only its death cries: `0C17`'s `003E`
                // branch (rid8) raises `05FB` for a killing hit tagged
                // `0644`, `1C92` for `074E`, 0.05 s after the death.
                if bot.dead && !is_death_cry(criteria.identifier) {
                    continue;
                }
                let set = self.voice_sets.for_body(bot.spawn.body);
                if let Some(voice) = script.voice.answer(set, script.entity, criteria, tick) {
                    self.voices.push((voice, bot.position));
                }
            }
            self.take_tags(slot);
        }
    }

    /// Its script's target tags changed since the last look: the new lists
    /// as component 76 at the next revision.
    fn take_tags(&mut self, slot: usize) {
        let Some(script) = self.slots[slot].as_mut() else {
            return;
        };
        if let Some(lists) = script.body.take_target_tag_change() {
            self.tag_revision += 1;
            script.tags = Some((self.tag_revision, target_tags_component(&lists)));
        }
    }

    /// The live bot's target tags as its component 76 and their revision,
    /// once its states touched one (a client sends them when it doesn't
    /// have that revision: `WorldDelivery::update_bots`).
    pub(crate) fn tags(&self, entity: u32) -> Option<(u64, &Component)> {
        let (revision, tags) = self.script(entity)?.tags.as_ref()?;
        Some((*revision, tags))
    }

    /// The dashes and velocity actions the script of the bot in `slot`
    /// (while it is `entity`'s) began since the last call, for its mover
    /// ([`Bot::start_motions`]).
    pub(crate) fn take_motions(&mut self, slot: usize, entity: u32) -> Vec<Motion> {
        self.slots
            .get_mut(slot)
            .and_then(Option::as_mut)
            .filter(|script| script.entity == entity)
            .map(|script| script.body.take_motions())
            .unwrap_or_default()
    }

    /// Current authoritative movement states and their script frame. Unknown
    /// modifiers are not an empty map: keep the last known mover state.
    pub(crate) fn movement_modifiers(
        &mut self,
        slot: usize,
        entity: u32,
    ) -> Option<(u32, MovementModifiers)> {
        let script = self.slots.get_mut(slot)?.as_mut()?;
        if script.entity != entity {
            return None;
        }
        match script.body.movement_modifiers() {
            Ok(Some(modifiers)) => Some((script.body.frame(), modifiers)),
            Ok(None) => None,
            Err(error) => {
                eprintln!("bot {entity:08X}'s body script failed on movement modifiers ({error})");
                self.slots[slot] = None;
                None
            }
        }
    }

    /// Its body's native movement rows for posed frame `frame`, as an
    /// owner body hands them to its mover (retired rows through their end).
    pub(crate) fn take_move_requests(
        &mut self,
        slot: usize,
        entity: u32,
        frame: u32,
    ) -> Vec<lucy_script::vm::MoveRequest> {
        self.slots
            .get_mut(slot)
            .and_then(Option::as_mut)
            .filter(|script| script.entity == entity && script.death.is_none())
            .map(|script| script.body.take_move_requests(frame))
            .unwrap_or_default()
    }

    /// A native arrival/abort of a held row reaches its state at `frame`.
    /// Retired rows may still report; they never finish a new activation.
    pub(crate) fn finish_move(
        &mut self,
        slot: usize,
        entity: u32,
        requests: &[lucy_script::vm::MoveRequest],
        key: lucy_physics::mover::MoveKey,
        arrived: bool,
        frame: u32,
    ) {
        let Some(&request) = requests.iter().find(|request| {
            request.instance == key.instance
                && request.raw_state == key.raw_state
                && request.node_rid == key.node_rid
                && request.activation == key.activation
                && request.end_frame.is_none()
        }) else {
            return;
        };
        let Some(script) = self
            .slots
            .get_mut(slot)
            .and_then(Option::as_mut)
            .filter(|script| script.entity == entity)
        else {
            return;
        };
        if let Err(error) = script.body.finish_move(request, arrived, frame) {
            eprintln!("bot {entity:08X}'s body script failed on its move's end ({error})");
            self.slots[slot] = None;
        }
    }

    /// The point the bot in `slot` (while its script is `entity`'s) is
    /// asked to walk to now: its patrol's movement state's
    /// ([`BotBody::move_goal`]).
    pub(crate) fn move_goal(&self, slot: usize, entity: u32) -> Option<AiMoveRequest> {
        let script = self.slots.get(slot)?.as_ref()?;
        (script.entity == entity)
            .then(|| script.body.move_goal())
            .flatten()
    }

    /// The walker ended the bot's walk to `goal` at world tick `tick`; the
    /// script takes it when it next runs ([`BotBody::move_arrived`]).
    pub(crate) fn move_arrived(
        &mut self,
        slot: usize,
        entity: u32,
        goal: AiMoveRequest,
        tick: u32,
    ) {
        let Some(script) = self.slots[slot]
            .as_mut()
            .filter(|script| script.entity == entity)
        else {
            return;
        };
        if let Err(error) = script.body.move_arrived(goal, tick) {
            eprintln!("bot {entity:08X}'s body script failed on its walk's end ({error})");
            self.slots[slot] = None;
        }
    }

    /// The slot's current frame as its latest live one, sent when it
    /// changed.
    fn publish_live(&mut self, slot: usize) -> Result<(), String> {
        let script = self.slots[slot].as_ref().expect("a running bot script");
        let snapshot = script.body.snapshot().ok_or("the script halted")?;
        let frame = self
            .frame(&script.body, snapshot, &script.initial)
            .map_err(|error| error.to_string())?;
        let script = self.slots[slot].as_mut().expect("a running bot script");
        if frame.full != script.produced {
            script.produced = frame.full.clone();
            script.latest_live = Arc::new(frame);
            self.events.push(BotEvent::Live {
                entity: script.entity,
                frame: Arc::clone(&script.latest_live),
            });
        }
        Ok(())
    }

    /// The lines the bots said since the last call, each with where its
    /// bot stood.
    pub fn take_voices(&mut self) -> Vec<(VoiceLine, [f64; 3])> {
        std::mem::take(&mut self.voices)
    }

    pub fn take_events(&mut self) -> Vec<BotEvent> {
        std::mem::take(&mut self.events)
    }

    fn slot(&self, entity: u32) -> Option<usize> {
        self.slots.iter().position(|script| {
            script
                .as_ref()
                .is_some_and(|script| script.entity == entity)
        })
    }

    fn script(&self, entity: u32) -> Option<&BotScript> {
        self.slot(entity).and_then(|slot| self.slots[slot].as_ref())
    }

    /// The current lifetime's latest live frame (`BotScript.latest_live`).
    fn latest(&self, entity: u32) -> Option<&Arc<BotFrame>> {
        self.script(entity).map(|script| &script.latest_live)
    }

    /// The world tick of the bot's death and its killer.
    fn death(&self, entity: u32) -> Option<(u32, u32)> {
        self.script(entity).and_then(|script| script.death)
    }

    /// Whether the bot's script holds entity variable [`RANGE_BOT`].
    fn range_bot(&self, entity: u32) -> bool {
        self.script(entity)
            .and_then(|script| script.body.snapshot())
            .and_then(|snapshot| snapshot.variables.get(&RANGE_BOT))
            .is_some_and(lucy_script::expr::truthy)
    }

    fn encoder(&self) -> Option<SnapshotEncoder<'_>> {
        Some(
            SnapshotEncoder::new(self.graphs.as_deref()?, &self.codecs)
                .with_unknowns(self.unknowns),
        )
    }
}

/// The observer projection of one frame, and in the Practice Range the same
/// without the practice nameplate. Both keep the lifetime's first exclusions.
fn project_frame(
    graphs: &GraphStore,
    codecs: &CodecTable,
    unknowns: Unknowns,
    practice: bool,
    behaviors: &[u16],
    snapshot: &Snapshot,
    initial: &ProjectedSnapshot,
) -> Result<BotFrame, SnapshotError> {
    let encoder = SnapshotEncoder::new(graphs, codecs)
        .with_unknowns(unknowns)
        .hiding(behaviors);
    let full = encoder.project_next(snapshot, initial)?;
    let plain = match practice_nameplate(snapshot).filter(|_| practice) {
        Some(child) => {
            let instance = &snapshot.instances[&child];
            let mut hidden = behaviors.to_vec();
            hidden.push(child);
            let stripped = SnapshotEncoder::new(graphs, codecs)
                .with_unknowns(unknowns)
                .hiding(&hidden)
                .project_next(snapshot, initial)?;
            Some(Plain {
                child,
                descriptor: (instance.graph, instance.parent),
                stripped,
            })
        }
        None => None,
    };
    Ok(BotFrame { full, plain })
}

/// combat.py `_shoot` for an NPC: from the bot's eye along its yaw, level
/// (the server body pose until an animated muzzle is available). A volley
/// with a projectile speed flies; one without is hitscan. Its direct hit
/// scores no critical: bots never headshot (rule 123, as `ai.rs` aims at
/// the chest). Assumption: whether the game's damage path leaves the
/// critical out for an AI instigator, or the AI only never aims at the
/// head, isn't known. The Training Bot's rocket (`0BA3` node 178) names no
/// critical multiplier, which would read as 2, and flown level from the
/// eye it meets a player's head.
fn shot_kind(body: &mut BotBody, shot: &ShotEvent, bot: &Bot) -> Option<(BotShotKind, bool)> {
    let [x, y, z] = bot.position;
    let origin = [x, y + BOT_EYE, z];
    let yaw = bot.facing();
    let direction = [yaw.sin(), 0.0, yaw.cos()];
    let volleys = body.shot_volleys(shot);
    body.with_shot(shot, |node, mut evaluate| {
        let speed = authored_number(node.field("m_projectileSpeed"), 0.0, &mut evaluate).ok()?;
        if speed != 0.0 {
            let mut ballistics =
                ProjectileBallistics::from_authored(node, &mut evaluate).ok()??;
            if let Some(direct) = &mut ballistics.direct {
                direct.critical = 1.0;
            }
            // projectiles.py `fired`: the clients see a predicted volley's
            // ballistic projectile; the NPC path has no spawned ones.
            let observed = ballistics.definition.is_some()
                && predicted_sync(node, &mut evaluate).unwrap_or(false)
                && spawned_definitions(node).is_empty();
            return Some((
                BotShotKind::Projectile(PosedProjectile {
                    shot: *shot,
                    ballistics,
                    origin,
                    direction,
                    spawn: None,
                    leased: false,
                    server_shown: false,
                    field: false,
                    feet: bot.position,
                    volleys,
                    // combat.py `_shoot`: the NPC path flies one whatever
                    // the count, and leases none.
                    projectiles: projectiles_per_shot(node, &mut evaluate).unwrap_or(1),
                    pellets: vec![direction],
                    // None for the Training Bots' rockets (`0BA3`).
                    lift: launch_lift(node, &mut evaluate).unwrap_or(0.0),
                    // Training Bot rockets have no native child volley.
                    expiry_volley: None,
                }),
                observed,
            ));
        }
        let mut hit =
            HitDefinition::from_authored(node.field("m_6396149F")?, &mut evaluate).ok()??;
        hit.critical = 1.0;
        if hit.amount <= 0.0 {
            return None;
        }
        let reach = authored_number(node.field("m_FEC435C6"), RANGE, &mut evaluate).ok()?;
        Some((
            BotShotKind::Hitscan {
                source: *shot,
                origin,
                direction,
                reach: if reach == 0.0 { RANGE } else { reach },
                hit,
                actor_radii: ActorRadii::from_authored(node.field("m_6396149F")?, &mut evaluate)
                    .ok()?,
                map_radius: contact_map_radius(node.field("m_6396149F")?, &mut evaluate).ok()?,
                ray_profile: ray_profile(node, &mut evaluate),
                shot_frame: shot.frame,
            },
            false,
        ))
    })
    .flatten()
}

/// A frame as one client takes it: the whole frame, or the one without the
/// practice nameplate.
#[derive(Clone)]
struct Chosen {
    frame: Arc<BotFrame>,
    stripped: bool,
}

impl Chosen {
    /// server.py `_project_bot_snapshot`: before the mode UI arrived the
    /// nameplate stays out; after, a frame that follows a known one keeps
    /// it only when the known one already had the same nameplate.
    fn new(frame: Arc<BotFrame>, mode_ready: bool, known: Option<&ProjectedSnapshot>) -> Self {
        let stripped = frame.plain.as_ref().is_some_and(|plain| {
            if mode_ready && known.is_none() {
                return false;
            }
            !(mode_ready
                && known.and_then(|known| known.instance(plain.child)) == Some(plain.descriptor))
        });
        Self { frame, stripped }
    }

    /// Project again with a known frame; a frame already without its
    /// nameplate stays so.
    fn again(&self, mode_ready: bool, known: Option<&ProjectedSnapshot>) -> Self {
        if self.stripped {
            return self.clone();
        }
        Self::new(Arc::clone(&self.frame), mode_ready, known)
    }

    fn projected(&self) -> &ProjectedSnapshot {
        match &self.frame.plain {
            Some(plain) if self.stripped => &plain.stripped,
            _ => &self.frame.full,
        }
    }
}

/// One bot lifetime's statescript on one client (server.py
/// `_BotScriptDelivery`).
struct BotView {
    stream: BodyStream<ProjectedSnapshot>,
    /// The newest live frame waiting behind an unacknowledged one.
    live: Option<Arc<BotFrame>>,
    /// None until this client registered the death.
    death_frames: Option<VecDeque<Chosen>>,
    /// The latest terminal frame, for a deferred kill feed pulse.
    death_snapshot: Option<Chosen>,
    /// A standalone nameplate chunk awaiting its ACK.
    nameplate: Option<u32>,
    /// Chunks replaced before their ACK: neither current nor retried.
    cancelled: BTreeSet<u32>,
    create_acked: bool,
    dirty: bool,
    /// The bot's rocket copies whose launch still needs their volley in
    /// this client's frames, in firing order (`volleys`).
    volleys: VecDeque<u64>,
}

/// What a client's view of the bots needs from its world this update.
pub(crate) struct BotViewContext<'a> {
    pub tick: u32,
    pub mode_ready: bool,
    /// Whether the client can name this entity in a kill feed line
    /// (server.py `combat_identity_ready`).
    pub identity: &'a dyn Fn(u32) -> bool,
    /// The bots whose create this client holds, current lifetimes only.
    pub live: &'a [u32],
}

/// Every bot's statescript on one client.
#[derive(Default)]
pub(crate) struct BotViews {
    views: HashMap<u32, BotView>,
    /// Lifetimes whose first frame couldn't go to this client.
    refused: HashSet<u32>,
    mode_ready: bool,
    /// The firing bots' rockets this client is shown, in firing order.
    seen: Vec<SeenCopy>,
    /// Rocket entities whose destroy has not arrived, by their copy.
    seen_destroys: HashMap<u32, u64>,
    seen_serial: u64,
}

impl BotViews {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn create_arrived(&mut self, entity: u32) {
        if let Some(view) = self.views.get_mut(&entity) {
            view.stream.create_arrived();
            view.create_acked = true;
        }
    }

    pub(crate) fn stream(&self, entity: u32) -> Option<&BodyStream<ProjectedSnapshot>> {
        self.views.get(&entity).map(|view| &view.stream)
    }

    pub(crate) fn current(&self, entity: u32, last: u32) -> bool {
        self.views
            .get(&entity)
            .is_some_and(|view| !view.cancelled.contains(&last))
    }

    /// Chunk `last` of the bot may go now: its create arrived, or `with_create`
    /// (the create goes in the same datagram, ahead of it).
    pub(crate) fn ready(&self, entity: u32, last: u32, with_create: bool) -> bool {
        self.views.get(&entity).is_some_and(|view| {
            view.stream.ready_to_send(last) || (with_create && view.stream.queued(last))
        })
    }

    pub(crate) fn sent(&mut self, entity: u32, last: u32) {
        if let Some(view) = self.views.get_mut(&entity) {
            view.stream.sent(last);
        }
    }

    /// The chunk's datagram arrived or was lost; true: send it again.
    pub(crate) fn delivered(&mut self, entity: u32, last: u32, arrived: bool) -> bool {
        let Some(view) = self.views.get_mut(&entity) else {
            return false;
        };
        view.cancelled.remove(&last);
        if !arrived {
            return view.stream.lost(last).retry;
        }
        view.stream.arrived(last);
        if view.nameplate == Some(last) {
            view.nameplate = None;
        }
        view.dirty = true;
        false
    }

    /// Whether this client's same-entity stream still owes combat frames.
    pub(crate) fn pending(&self, entity: u32, health_pending: bool) -> bool {
        self.views.get(&entity).is_some_and(|view| {
            view.create_acked
                && ((view.stream.pending().next().is_some() && view.nameplate.is_none())
                    || view.live.is_some()
                    || view
                        .death_frames
                        .as_ref()
                        .is_some_and(|frames| !frames.is_empty())
                    || (view.death_frames.is_some() && health_pending))
        })
    }

    /// Register new lifetimes, take the room's events, flush what they and
    /// this client's ACKs made due, then the practice nameplates. Returns
    /// the chunks to queue, in order.
    pub(crate) fn update(
        &mut self,
        scripts: &BotScripts,
        events: &[BotEvent],
        context: &BotViewContext<'_>,
    ) -> Vec<ScriptChunk> {
        let mut out = Vec::new();
        let Some(encoder) = scripts.encoder() else {
            return out;
        };
        let mut flush = Flush {
            scripts,
            seen: &self.seen,
            encoder,
            context,
            out: &mut out,
        };
        for &entity in context.live {
            if !self.views.contains_key(&entity) && !self.refused.contains(&entity) {
                match flush.register(entity) {
                    Some(view) => {
                        self.views.insert(entity, view);
                    }
                    None if scripts.latest(entity).is_some() => {
                        self.refused.insert(entity);
                    }
                    None => {}
                }
            }
        }
        for event in events {
            match event {
                BotEvent::Live { entity, frame } => {
                    if let Some(view) = self.views.get_mut(entity) {
                        if view.death_frames.is_none() {
                            view.live = Some(Arc::clone(frame));
                            flush.frames(*entity, view, false);
                        }
                    }
                }
                BotEvent::Revive { entity, frame } => {
                    if let Some(view) = self.views.get_mut(entity) {
                        view.death_frames = None;
                        view.death_snapshot = None;
                        view.live = Some(Arc::clone(frame));
                        if view.stream.base().is_some() {
                            let mut projected =
                                Chosen::new(Arc::clone(frame), context.mode_ready, None)
                                    .projected()
                                    .clone();
                            flush.hold_volleys(view, &mut projected);
                            flush.queue(*entity, view, projected, false);
                        }
                    }
                }
                BotEvent::Death { entity, frame } => {
                    if let Some(view) = self.views.get_mut(entity) {
                        if view.death_frames.is_none() {
                            view.death_frames = Some(
                                frame
                                    .iter()
                                    .map(|frame| {
                                        Chosen::new(Arc::clone(frame), context.mode_ready, None)
                                    })
                                    .collect(),
                            );
                            flush.death_now(*entity, view);
                        }
                    }
                }
                BotEvent::DeathUpdate { entity, frame } => {
                    if let Some(view) = self.views.get_mut(entity) {
                        if let Some(frames) = &view.death_frames {
                            // A later timer keeps the presenter's projection
                            // from the original death.
                            let known = frames
                                .back()
                                .or(view.death_snapshot.as_ref())
                                .map(Chosen::projected)
                                .or_else(|| view.stream.base().map(|(_, base)| base))
                                .or_else(|| view.stream.pending().next().map(|(_, s, _)| s));
                            let chosen = Chosen::new(Arc::clone(frame), context.mode_ready, known);
                            view.death_frames
                                .as_mut()
                                .expect("a registered death")
                                .push_back(chosen);
                            flush.frames(*entity, view, false);
                        }
                    }
                }
            }
        }
        // server.py `_flush_combat_ui`: the mode UI's arrival lets the
        // registered deaths' kill feed through.
        let mode_arrived = context.mode_ready && !self.mode_ready;
        self.mode_ready = context.mode_ready;
        for (&entity, view) in &mut self.views {
            if view.dirty || (mode_arrived && view.death_frames.is_some()) {
                view.dirty = false;
                flush.frames(entity, view, false);
            }
        }
        if context.mode_ready && scripts.practice {
            for (&entity, view) in &mut self.views {
                flush.nameplate(entity, view);
            }
        }
        out
    }
}

struct Flush<'a, 'o> {
    scripts: &'a BotScripts,
    /// This client's bot rocket copies.
    seen: &'a [SeenCopy],
    encoder: SnapshotEncoder<'a>,
    context: &'a BotViewContext<'a>,
    out: &'o mut Vec<ScriptChunk>,
}

impl Flush<'_, '_> {
    /// server.py `_track_body_create`: the lifetime's full frame from its
    /// latest live frame, sent in its create's datagram (or once the create
    /// arrived). The client starts the bot's states, and their animations
    /// (the assembly `0BA8` st1), when this frame comes; one that waited a
    /// round trip for the create's ACK put the client's assembly that much
    /// behind the pose the server's rewound shots met (refs report
    /// `CombatFeel.md`).
    fn register(&mut self, entity: u32) -> Option<BotView> {
        let latest = self.scripts.latest(entity)?;
        let chosen = Chosen::new(Arc::clone(latest), self.context.mode_ready, None);
        let mut stream = BodyStream::new(entity);
        let chunk = self
            .encoder
            .queue_full(&mut stream, chosen.projected())
            .map_err(|error| error.to_string());
        match chunk {
            Ok(chunk) => {
                self.out.push(chunk);
                Some(BotView {
                    stream,
                    live: None,
                    death_frames: None,
                    death_snapshot: None,
                    nameplate: None,
                    cancelled: BTreeSet::new(),
                    create_acked: false,
                    dirty: false,
                    volleys: VecDeque::new(),
                })
            }
            Err(reason) => {
                eprintln!("bot {entity:08X}'s statescript can't go to a client ({reason})");
                None
            }
        }
    }

    /// server.py `_flush_bot_frames`: one cumulative update at a time, from
    /// the acknowledged baseline; the live frame first, then the death's.
    fn frames(&mut self, entity: u32, view: &mut BotView, replace_nameplate: bool) {
        if view.stream.base().is_none() {
            return;
        }
        if view.stream.pending().next().is_some()
            && (view.nameplate.is_none() || !replace_nameplate)
        {
            return;
        }
        if !view.volleys.is_empty() {
            self.volley(entity, view);
            return;
        }
        if let Some(live) = view.live.take() {
            let chosen = Chosen::new(live, self.context.mode_ready, None);
            if self.queue(entity, view, chosen.projected().clone(), false) {
                return;
            }
        }
        if view
            .death_frames
            .as_ref()
            .is_some_and(|frames| !frames.is_empty())
        {
            while let Some(chosen) = view.death_frames.as_mut().and_then(VecDeque::pop_front) {
                view.death_snapshot = Some(chosen.clone());
                if self.death(entity, view, &chosen, None) {
                    return;
                }
            }
        } else if let Some(chosen) = view.death_snapshot.clone() {
            // Rechecking feed eligibility must not install a new presenter
            // on a corpse.
            let base = view.stream.base().map(|(_, base)| base.clone());
            self.death(entity, view, &chosen, base.as_ref());
        }
    }

    /// A death's first frame goes out at once, even while an earlier frame
    /// waits for its acknowledgement (server.py `_flush_bot_frames` waited,
    /// so a bot that died within a round trip of a hit it survived kept its
    /// health bar until that hit's frame arrived: 0D24 hides the bar on the
    /// dead flag #478, st38 `!#478e`). It is a cumulative update from the
    /// acknowledged frame, as the other clients' body frames are
    /// (`others.rs`), and the death's state holds every live change, so a
    /// live frame still waiting goes with it. A rocket copy whose launch
    /// still needs its volley keeps that volley in the death's frames until
    /// the launch (`hold_volleys`); before, the death waited for the launch,
    /// a round trip and more, with the bar up at 0 health.
    fn death_now(&mut self, entity: u32, view: &mut BotView) {
        if view.stream.base().is_none() {
            return;
        }
        view.live = None;
        while let Some(chosen) = view.death_frames.as_mut().and_then(VecDeque::pop_front) {
            view.death_snapshot = Some(chosen.clone());
            if self.death(entity, view, &chosen, None) {
                return;
            }
        }
    }

    /// server.py `_flush_bot_frames` while copies of the bot's rockets wait
    /// for their launch: the first copy's volley activation stays in the
    /// frames until the acknowledged baseline holds it; each later copy's
    /// volley keeps its acknowledged state, and everything else comes from
    /// the latest frame (without taking the live one).
    fn volley(&mut self, entity: u32, view: &mut BotView) {
        let Some(first) = self.first_volley(view) else {
            return;
        };
        let Some((_, acknowledged)) = view.stream.base() else {
            return;
        };
        // Keep this activation installed until its launch is acknowledged.
        if first.volley_arrived(acknowledged) {
            return;
        }
        let base = match view.nameplate {
            None => acknowledged,
            Some(old) => match view.stream.pending().find(|&(last, _, _)| last == old) {
                Some((_, snapshot, _)) => snapshot,
                None => acknowledged,
            },
        };
        let mut latest = match &view.live {
            Some(live) => Chosen::new(Arc::clone(live), self.context.mode_ready, None)
                .projected()
                .clone(),
            None => base.clone(),
        };
        if self.hold_volleys(view, &mut latest) {
            self.queue(entity, view, latest, false);
        }
    }

    /// The first rocket copy whose launch waits for its volley; none when
    /// projectile cleanup cancelled it, which happens before the stream
    /// advances.
    fn first_volley(&self, view: &BotView) -> Option<&ObservedProjectile> {
        let seen = self.seen;
        let first = &view
            .volleys
            .front()
            .and_then(|&serial| seen.iter().find(|copy| copy.serial == serial))?
            .projectile;
        (self.context.tick < first.deadline()).then_some(first)
    }

    /// Put the volleys of the rocket copies still waiting for their launch
    /// into `frame` (server.py `_flush_bot_frames`): the first copy's
    /// activation, which the launch needs in the acknowledged frame, each
    /// later copy's volley as acknowledged. False, `frame` untouched, when
    /// no copy waits or `frame` lost the first copy's instance (the old
    /// activation expires without recreating a removed instance).
    fn hold_volleys(&self, view: &BotView, frame: &mut ProjectedSnapshot) -> bool {
        let Some(first) = self.first_volley(view) else {
            return false;
        };
        let Some((_, acknowledged)) = view.stream.base() else {
            return false;
        };
        let (instance, state) = first.volley_key();
        if !frame.has_instance(instance) {
            return false;
        }
        let seen = self.seen;
        for copy in view
            .volleys
            .iter()
            .filter_map(|&serial| seen.iter().find(|copy| copy.serial == serial))
        {
            let (instance, state) = copy.projectile.volley_key();
            frame.replace_state(
                instance,
                state,
                acknowledged.state(instance, state).cloned(),
            );
        }
        frame.replace_state(instance, state, first.held().cloned());
        true
    }

    /// server.py `_queue_bot_death_snapshot`: a new kill feed pulse waits
    /// for the client's mode UI, the death's freshness and both names.
    fn death(
        &mut self,
        entity: u32,
        view: &mut BotView,
        chosen: &Chosen,
        known: Option<&ProjectedSnapshot>,
    ) -> bool {
        let allowed = self.kill_feed_allowed(entity);
        let mut projected = chosen
            .again(self.context.mode_ready, known)
            .projected()
            .clone()
            .gate_kill_feed(self.encoder.graphs(), &view.stream, allowed);
        // A death while a rocket copy waits for its launch (`death_now`).
        self.hold_volleys(view, &mut projected);
        self.queue(entity, view, projected, false)
    }

    /// combat.py `kill_feed_allowed`. A kill between two bots that both
    /// hold [`RANGE_BOT`] draws no line, as the bot's death graph `0C18`
    /// sends its kill feed message only when the victim or the killer lacks
    /// it (read from data upstream, kjs-port `a9096f5d`, `kill-feed.md`; the
    /// original client drew no line for such kills).
    fn kill_feed_allowed(&self, entity: u32) -> bool {
        let Some((tick, killer)) = self.scripts.death(entity) else {
            return false;
        };
        self.context.mode_ready
            && kill_feed_fresh(self.context.tick, tick)
            && (self.context.identity)(entity)
            && (self.context.identity)(killer)
            && !(self.scripts.range_bot(entity) && self.scripts.range_bot(killer))
    }

    /// server.py `_flush_bot_nameplates` for one bot: the nameplate alone
    /// on the acknowledged baseline, once its parent is there.
    fn nameplate(&mut self, entity: u32, view: &mut BotView) {
        if view.nameplate.is_some() {
            // The match logic queued this frame's health and combat updates.
            self.frames(entity, view, true);
            return;
        }
        let Some((_, base)) = view.stream.base() else {
            return;
        };
        if view.stream.pending().next().is_some()
            || view.live.is_some()
            || !view.volleys.is_empty()
            || view.death_frames.is_some()
        {
            return;
        }
        let Some(latest) = self.scripts.latest(entity) else {
            return;
        };
        let Some(plain) = &latest.plain else {
            return;
        };
        if base.instance(plain.child).is_some() {
            return;
        }
        let Some((parent, _)) = plain.descriptor.1 else {
            return;
        };
        if base.instance(parent) != latest.full.instance(parent) {
            return;
        }
        // The acknowledged frame owns everything outside the presenter.
        if let Some(snapshot) = base.with_instance_of(&latest.full, plain.child) {
            self.queue(entity, view, snapshot, true);
        }
    }

    /// server.py `_queue_bot_snapshot`: a resent cumulative update from the
    /// acknowledged baseline. A standalone nameplate chunk can be replaced by
    /// one that includes it.
    fn queue(
        &mut self,
        entity: u32,
        view: &mut BotView,
        projected: ProjectedSnapshot,
        mut nameplate_only: bool,
    ) -> bool {
        let old = view.nameplate;
        if let Some(old) = old {
            let queued = view
                .stream
                .pending()
                .find(|&(last, _, _)| last == old)
                .map(|(_, snapshot, _)| snapshot);
            if queued == Some(&projected) {
                return false; // only the queued presenter would be repeated
            }
        }
        let chunk = match self.encoder.queue_delta(
            &mut view.stream,
            &projected,
            DeltaKind::Observer { resend: true },
            FRAME_MS as u32,
        ) {
            Ok(Some(chunk)) => chunk,
            Ok(None) => return false,
            Err(error) => {
                eprintln!("bot {entity:08X}'s frames for a client failed ({error})");
                return false;
            }
        };
        if let Some(old) = old {
            let child = self
                .scripts
                .latest(entity)
                .and_then(|latest| latest.plain.as_ref())
                .map(|plain| plain.child);
            nameplate_only = child.is_some_and(|child| {
                view.stream
                    .pending()
                    .find(|&(last, _, _)| last == chunk.last)
                    .is_some_and(|(_, _, keys)| {
                        keys.iter().all(|&key| key_instance(key) == Some(child))
                    })
            });
            if !view.stream.discard_unsent(old) {
                view.cancelled.insert(old);
            }
        }
        view.nameplate = nameplate_only.then_some(chunk.last);
        self.out.push(chunk);
        true
    }
}

/// The instance a change belongs to; none for a frame action.
fn key_instance(key: ChangeKey) -> Option<u16> {
    match key {
        ChangeKey::Instance(instance)
        | ChangeKey::Variable(instance, _)
        | ChangeKey::State(instance, _)
        | ChangeKey::VolleyIntroduction(instance, _) => Some(instance),
        ChangeKey::Action { .. } => None,
    }
}

/// A firing bot's rocket the clients see (projectiles.py `fired` for an
/// NPC, then `_show_others`).
#[derive(Clone, Debug)]
pub struct SeenRocket {
    /// The room's rocket it follows (combat.py `Rocket.shot`).
    pub rocket: u64,
    pub source: u32,
    pub shot: ShotEvent,
    pub definition: u64,
    pub volleys: u16,
    pub origin: [f64; 3],
    pub direction: [f64; 3],
    /// The ticks it flies at most (`Shot.bound`).
    pub bound: u32,
    /// The bot's frame it was fired from (`snapshot`).
    pub frame: Arc<BotFrame>,
}

impl SeenRocket {
    /// The copy of a fired rocket, if the shot is one the clients see.
    pub fn of(rocket: u64, shot: &BotShot) -> Option<Self> {
        let BotShotKind::Projectile(projectile) = &shot.kind else {
            return None;
        };
        let definition = projectile.ballistics.definition.filter(|_| shot.observed)?;
        Some(Self {
            rocket,
            source: shot.source,
            shot: projectile.shot,
            definition,
            volleys: u16::from(projectile.volleys),
            origin: projectile.origin,
            direction: projectile.direction,
            bound: (projectile.ballistics.lifetime * 1000.0 / FRAME_MS as f64).ceil() as u32,
            frame: Arc::clone(&shot.frame),
        })
    }
}

/// A record of a bot rocket's copy on one client: its create and the bot's
/// shot record, current while the copy lives; its destroy until it arrived.
/// A server projectile's copy (`projectiles::ServerCopies`) takes them too,
/// and its entity's graph frames: chunk `last` of frame `frame`, current
/// while that frame is the latest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SeenDelivery {
    Create { serial: u64 },
    Launch { serial: u64 },
    Destroy { serial: u64 },
    Frame { serial: u64, last: u32, frame: u64 },
}

/// One bot rocket on one client (`_ObservedProjectile` with `npc=True`).
struct SeenCopy {
    serial: u64,
    rocket: u64,
    projectile: ObservedProjectile,
}

impl BotViews {
    /// projectiles.py `_show_others` for a bot's rocket: when this client
    /// has the bot's statescript stream (server.py `bot_stream`, even
    /// before its baseline), an entity of the rocket's definition under the
    /// map, launched in the bot's channel 2 once its create arrived.
    pub(crate) fn show_rocket(
        &mut self,
        rocket: &SeenRocket,
        tick: u32,
        next_id: impl FnOnce() -> u32,
    ) -> Vec<(EntityUpdate, SeenDelivery)> {
        let Some(view) = self.views.get(&rocket.source) else {
            return Vec::new();
        };
        let has_base = view.stream.base().is_some();
        let deadline = tick
            .saturating_add(rocket.bound)
            .saturating_add(DELIVERY_GRACE);
        let Ok(mut projectile) = ObservedProjectile::new(
            rocket.source,
            vec![next_id()],
            rocket.definition,
            &rocket.shot,
            rocket.volleys,
            rocket.origin.map(|value| value as f32),
            rocket.direction,
            tick,
            deadline,
        ) else {
            return Vec::new();
        };
        self.seen_serial += 1;
        let serial = self.seen_serial;
        let create = projectile.open(has_base);
        // server.py `retain_bot_volley`: the firing frame's activation of
        // the shot's volley stays in this client's frames until the launch
        // arrives.
        if projectile.hold(&rocket.frame.full) {
            if let Some(view) = self.views.get_mut(&rocket.source) {
                view.volleys.push_back(serial);
            }
        }
        self.seen.push(SeenCopy {
            serial,
            rocket: rocket.rocket,
            projectile,
        });
        create
            .into_iter()
            .filter_map(|out| match out {
                ObservedOut::Create(update) => Some((update, SeenDelivery::Create { serial })),
                _ => None,
            })
            .collect()
    }

    /// The rocket exploded (projectiles.py `flown` for an NPC shot): its copies
    /// keep DELIVERY_GRACE ticks for their launch and a one-impact release.
    pub(crate) fn finish_rocket(&mut self, rocket: u64, tick: u32) {
        for copy in self.seen.iter_mut().filter(|copy| copy.rocket == rocket) {
            copy.projectile.finish(0, tick, true, true);
        }
    }

    /// `_ObservedProjectile.advance` for this client's bot rockets: the
    /// create once the bot's stream has a baseline, the launch once the
    /// create arrived and the acknowledged baseline holds the volley, the
    /// destroy when the rocket landed, its bot's lifetime ended or the
    /// deadline passed.
    pub(crate) fn advance_rockets(&mut self, tick: u32) -> Vec<(EntityUpdate, SeenDelivery)> {
        let mut records = Vec::new();
        let mut seen = std::mem::take(&mut self.seen);
        seen.retain_mut(|copy| {
            let view = self.views.get(&copy.projectile.body());
            let base = view
                .and_then(|view| view.stream.base())
                .map(|(_, base)| base);
            let volley = base.is_some_and(|base| copy.projectile.volley_arrived(base));
            let serial = copy.serial;
            let mut keep = true;
            for out in copy
                .projectile
                .advance(tick, view.is_some(), base.is_some(), volley)
            {
                match out {
                    ObservedOut::Create(update) => {
                        records.push((update, SeenDelivery::Create { serial }));
                    }
                    ObservedOut::Launch(update) => {
                        records.push((update, SeenDelivery::Launch { serial }));
                    }
                    // Dropping the copy withdraws its queued launch.
                    ObservedOut::CancelLaunch => {}
                    ObservedOut::Destroy(update) => {
                        self.seen_destroys.insert(update.entity, serial);
                        records.push((update, SeenDelivery::Destroy { serial }));
                    }
                    ObservedOut::Done => keep = false,
                }
            }
            // `_release_volley`: the launch arrived or the copy ended; the
            // first held volley's release lets the bot's frames go on.
            if (!keep || copy.projectile.launched()) && copy.projectile.release() {
                if let Some(view) = self.views.get_mut(&copy.projectile.body()) {
                    let first = view.volleys.front() == Some(&serial);
                    view.volleys.retain(|&held| held != serial);
                    if first {
                        view.dirty = true;
                    }
                }
            }
            keep
        });
        self.seen = seen;
        records
    }

    pub(crate) fn seen_current(&self, delivery: SeenDelivery, entity: u32) -> bool {
        match delivery {
            SeenDelivery::Create { serial } => self
                .seen
                .iter()
                .any(|copy| copy.serial == serial && copy.projectile.creation_current(entity)),
            SeenDelivery::Launch { serial } => self
                .seen
                .iter()
                .any(|copy| copy.serial == serial && copy.projectile.launch_current()),
            SeenDelivery::Destroy { serial } => self.seen_destroys.get(&entity) == Some(&serial),
            // A bot's rocket runs no graphs of its own.
            SeenDelivery::Frame { .. } => false,
        }
    }

    /// The record's datagram arrived or was lost; true: send it again.
    pub(crate) fn seen_delivered(
        &mut self,
        delivery: SeenDelivery,
        entity: u32,
        arrived: bool,
    ) -> bool {
        if !arrived {
            return self.seen_current(delivery, entity);
        }
        match delivery {
            SeenDelivery::Create { serial } | SeenDelivery::Launch { serial } => {
                if let Some(copy) = self.seen.iter_mut().find(|copy| copy.serial == serial) {
                    if matches!(delivery, SeenDelivery::Create { .. }) {
                        copy.projectile.creation_arrived(entity);
                    } else {
                        copy.projectile.launch_arrived();
                    }
                }
            }
            SeenDelivery::Destroy { .. } => {
                self.seen_destroys.remove(&entity);
            }
            SeenDelivery::Frame { .. } => {}
        }
        false
    }
}

#[cfg(test)]
mod tests;
