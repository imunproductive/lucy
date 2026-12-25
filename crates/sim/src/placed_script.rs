//! The server-owned map placeables' scripts in a match, and what each
//! client gets of them.
//!
//! The room starts the scripts of the scene's server placeables
//! ([`PreparedScene::server_placeables`]) at its first tick in the
//! client's order (`lucy_script::placed`), lets their target searches
//! find the players, and advances them every tick. A complete script's
//! observer frame goes to each client once that client holds the
//! placeable's create, and again whenever it changes, as a full frame on
//! the placeable's own script stream (the mode entity's pattern). A
//! script with gaps (classes the VM refuses in debug builds, or answers
//! by assumption) or a fault sends no frames; its gaps are logged once.
//! A script that hasn't faulted still sends its messages (the gap log
//! names what it assumed); the spawn rooms' are what the bodies need, and
//! their searches assume nothing (`lucy_script` `vm/targets.rs`).
//!
//! The spawn rooms (`0D62`) wait for the mode graph's `0724`; the server
//! sends it in the mode graph's place to the rooms the mode holds now
//! ([`crate::map_areas::room_holds`]), and lets it go for a room it no
//! longer holds. A room then sends `0723` to its team's living heroes
//! inside (its target search and their area, `STU_73E1C5F0`), which their
//! mode body graph `0C8E` turns into the spawn room's invulnerability and
//! heal, and lets it go when they leave. The messages of running scripts
//! go to the match ([`PlacedScripts::take_messages`]), which routes them
//! with every other entity's ([`crate::messages`]); the scripts take the
//! messages sent to them or to every entity
//! ([`PlacedScripts::receive_message`]).
//!
//! [`PreparedScene::server_placeables`]: crate::scene_assets::PreparedScene::server_placeables

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use lucy_core::bits::BitWriter;
use lucy_script::{
    codecs::CodecTable,
    graph::GraphStore,
    map_tags::MapTags,
    mode::EVERY_ENTITY,
    placed::{
        DummyChange, EntityReferences, EntityVolumes, MADE_FIRST, MADE_SPAN, MapEntityWorld,
        NextDummy,
    },
    snapshot::{ProjectedSnapshot, SnapshotEncoder, SnapshotError, View},
    stream::{BodyStream, DeltaKind, ScriptChunk, Stream, StreamError},
    timeline::FRAME_MS,
    track::Tracks,
    vm::{
        AuraChange, GameMessage, HealthChange, MapRays, MessageEnd, ParentWrite, Pickup,
        ScopeChange, ScopeSource, TargetCandidate, Unknowns,
    },
    wire::Variables,
};
use lucy_wire::entity::GAME_MODE_ENTITY;

use crate::map_areas::{PlacedScript, ROOM_MESSAGE, room_message};

/// A placeable's latest frame: its full frame, and a serial that counts
/// its changes.
#[derive(Clone, Debug)]
pub struct PlacedFrame {
    pub serial: u64,
    /// For a client that came after its running pulsers' pulses.
    pub bits: Arc<BitWriter>,
    /// By each of those pulses' times (ms), oldest first: for a client in
    /// the match since then, the pulses from there on new
    /// ([`SnapshotEncoder::full_from`]).
    pub pulses: Vec<(u64, Arc<BitWriter>)>,
}

impl PlacedFrame {
    pub(crate) fn new(
        encoder: &SnapshotEncoder<'_>,
        projected: &ProjectedSnapshot,
        serial: u64,
    ) -> Result<Self, SnapshotError> {
        let mut pulses = Vec::new();
        for pulsed_ms in projected.pulse_times() {
            let bits = encoder.full_from(projected, pulsed_ms)?;
            pulses.push((pulsed_ms, Arc::new(bits)));
        }
        Ok(Self {
            serial,
            bits: Arc::new(encoder.full(projected)?),
            pulses,
        })
    }

    /// The frame's next chunk on a client's stream of the entity.
    pub(crate) fn queue(&self, stream: &mut Stream) -> Result<ScriptChunk, StreamError> {
        stream.full(self.bits_from(stream.watched_from_ms()))
    }

    /// The frame for a client in the match since `watched_from_ms`.
    fn bits_from(&self, watched_from_ms: u64) -> &BitWriter {
        self.pulses
            .iter()
            .find(|&&(pulsed_ms, _)| pulsed_ms >= watched_from_ms)
            .map_or(&self.bits, |(_, bits)| bits)
    }
}

/// An entity's latest frame and the projection it was made from, which a
/// client's deltas start from and go to ([`PlacedViews`]).
pub type ProjectedFrame = (ProjectedSnapshot, PlacedFrame);

/// An entity a placeable's graph made (a health pack's visual), as the
/// clients get it: its create and its latest frame (none while its graphs
/// can't send one).
#[derive(Clone, Copy, Debug)]
pub struct MadeView<'a> {
    pub entity: u32,
    pub definition: u64,
    pub position: [f64; 3],
    pub frame: Option<&'a ProjectedFrame>,
    pub create: Option<&'a lucy_wire::entity::Create>,
}

/// Whether `entity` is one the placeables' graphs made.
fn is_made(entity: u32) -> bool {
    entity.wrapping_sub(MADE_FIRST) < MADE_SPAN
}

/// The scripts of one match's server placeables.
pub struct PlacedScripts {
    graphs: Arc<GraphStore>,
    codecs: CodecTable,
    mode: u64,
    /// The game's ruleset (`GraphStore::mode_variables`).
    ruleset: u64,
    /// The match's mode entity value ([`crate::scene::mode_create`]).
    mode_random: f32,
    placed: Vec<Arc<PlacedScript>>,
    /// The map's tagged entities in the mode, for the tag queries.
    map_tags: Arc<MapTags>,
    /// Authored map entity IDs for the placed scripts' config bindings.
    references: EntityReferences,
    /// The map's collision, for the scripts' ray casts.
    map_rays: Arc<dyn MapRays>,
    /// The areas of the map's rooms and capture points.
    volumes: Arc<dyn EntityVolumes>,
    /// The map's GUID and the placeables' tracks
    /// ([`crate::map_areas::tracks`]).
    map: (u64, Tracks),
    world: Option<MapEntityWorld>,
    /// The rooms that hold the mode's `0724`, with the team it gave each.
    held: BTreeMap<u32, Option<u8>>,
    /// The complete scripts' messages and ends for the match to route.
    messages: Vec<GameMessage>,
    ends: Vec<MessageEnd>,
    /// The running scripts' held sends' new parameters for the match to
    /// route.
    updates: Vec<GameMessage>,
    /// The last projection and frame of each complete script.
    frames: BTreeMap<u32, ProjectedFrame>,
    /// The same for the entities the graphs made.
    made_frames: BTreeMap<u32, ProjectedFrame>,
    /// The player and body the next dummy bot gets, as the match gave.
    next_dummy: Option<NextDummy>,
    /// The running scripts' dummy bot changes for the match to carry out.
    dummies: Vec<DummyChange>,
    /// The placeables that removed themselves, for the scene to drop.
    removed: Vec<u32>,
    gaps_logged: bool,
}

impl PlacedScripts {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        graphs: Arc<GraphStore>,
        mode: u64,
        ruleset: u64,
        mode_random: f32,
        placed: Vec<Arc<PlacedScript>>,
        map_tags: Arc<MapTags>,
        references: EntityReferences,
        map_rays: Arc<dyn MapRays>,
        volumes: Arc<dyn EntityVolumes>,
        map: (u64, Tracks),
    ) -> Self {
        Self {
            graphs,
            codecs: CodecTable::client(),
            mode,
            ruleset,
            mode_random,
            placed,
            map_tags,
            references,
            map_rays,
            volumes,
            map,
            world: None,
            held: BTreeMap::new(),
            messages: Vec::new(),
            ends: Vec::new(),
            updates: Vec::new(),
            frames: BTreeMap::new(),
            made_frames: BTreeMap::new(),
            next_dummy: None,
            dummies: Vec::new(),
            removed: Vec::new(),
            gaps_logged: false,
        }
    }

    pub fn world(&self) -> Option<&MapEntityWorld> {
        self.world.as_ref()
    }

    /// The bodies the placeables' target searches find from now on.
    pub fn set_target_candidates(&mut self, candidates: &[TargetCandidate]) {
        if let Some(world) = &mut self.world {
            world.set_players(candidates.to_vec());
        }
    }

    /// Start the scripts at the first call, give the rooms the mode holds
    /// (`holds`, [`crate::map_areas::room_holds`]) the mode's `0724` and
    /// let it go for the others, then advance them to `tick`, keep the
    /// running ones' messages and project the complete ones' frames.
    pub fn advance(&mut self, tick: u32, holds: &[(u32, Option<u8>)]) {
        let world = match &mut self.world {
            Some(world) => {
                world.set_next_dummy(self.next_dummy);
                world.advance(tick);
                world
            }
            None => {
                let world = self.world.insert(MapEntityWorld::start(
                    Arc::clone(&self.graphs),
                    self.mode,
                    self.ruleset,
                    self.mode_random,
                    Unknowns::for_build(),
                    [],
                    Some(Arc::clone(&self.map_tags)),
                    Some(Arc::clone(&self.map_rays)),
                    Some(Arc::clone(&self.volumes)),
                    tick,
                ));
                // The clients get what the graphs make (`update_placed`).
                world.make_entities();
                world.set_next_dummy(self.next_dummy);
                let (map, tracks) = &self.map;
                world.set_map(*map);
                world.set_tracks(tracks.clone());
                world.place(
                    self.placed
                        .iter()
                        .map(|placed| placed.placement(&self.references)),
                );
                world
            }
        };
        let gone: Vec<u32> = self
            .held
            .iter()
            .filter(|&(room, team)| !holds.contains(&(*room, *team)))
            .map(|(&room, _)| room)
            .collect();
        for room in gone {
            self.held.remove(&room);
            world.end_message(room, GAME_MODE_ENTITY, ROOM_MESSAGE);
        }
        for &(room, team) in holds {
            if self.held.contains_key(&room) {
                continue;
            }
            world.receive_message(room, GAME_MODE_ENTITY, ROOM_MESSAGE, &room_message(team));
            self.held.insert(room, team);
        }
        // A running script's messages count (the gap log lists what it
        // assumes); only complete scripts send frames.
        let running = |world: &MapEntityWorld, sender| {
            world.entity(sender).is_some_and(|placed| placed.running())
        };
        let messages = world.take_messages();
        self.messages.extend(
            messages
                .into_iter()
                .filter(|message| running(world, message.sender)),
        );
        let ends = world.take_message_ends();
        self.ends
            .extend(ends.into_iter().filter(|end| running(world, end.sender)));
        let updates = world.take_message_updates();
        self.updates.extend(
            updates
                .into_iter()
                .filter(|update| running(world, update.sender)),
        );
        self.take_dummies();
        // The placeables that removed themselves (a health pack the
        // ruleset turns off): their graphs ended, and they send no more.
        // The entities the graphs made that went leave `Self::made`.
        let destroyed = self
            .world
            .as_mut()
            .map(MapEntityWorld::take_destroyed)
            .unwrap_or_default();
        for entity in destroyed {
            if is_made(entity) {
                self.made_frames.remove(&entity);
                continue;
            }
            self.placed.retain(|placed| placed.entity() != entity);
            self.frames.remove(&entity);
            self.removed.push(entity);
        }
        let world = self.world.as_mut().expect("started above");
        if !self.gaps_logged {
            self.gaps_logged = true;
            let gaps = world.gaps();
            if !gaps.is_empty() {
                eprintln!(
                    "{} of {} placed scripts have gaps and send no frames (their messages still go): {gaps:?}",
                    world
                        .entities()
                        .iter()
                        .filter(|placed| !placed.complete())
                        .count(),
                    world.entities().len()
                );
            }
        }
        let world = self.world.as_ref().expect("started above");
        let encoder = frame_encoder(&self.graphs, &self.codecs, world);
        for placed in world.entities() {
            let frames = if is_made(placed.entity) {
                &mut self.made_frames
            } else {
                &mut self.frames
            };
            let snapshot = match placed.snapshot() {
                Some(snapshot) if placed.complete() => snapshot,
                _ => {
                    frames.remove(&placed.entity);
                    continue;
                }
            };
            let projected = match encoder.project(snapshot, View::Observer) {
                Ok(projected) => projected,
                Err(error) => {
                    eprintln!(
                        "placed entity {:08X}'s frame does not project ({error:?})",
                        placed.entity
                    );
                    frames.remove(&placed.entity);
                    continue;
                }
            };
            if frames
                .get(&placed.entity)
                .is_some_and(|(known, _)| *known == projected)
            {
                continue;
            }
            let serial = frames
                .get(&placed.entity)
                .map_or(1, |(_, frame)| frame.serial + 1);
            match PlacedFrame::new(&encoder, &projected, serial) {
                Ok(frame) => {
                    frames.insert(placed.entity, (projected, frame));
                }
                Err(error) => {
                    eprintln!(
                        "placed entity {:08X}'s frame does not encode ({error:?})",
                        placed.entity
                    );
                    frames.remove(&placed.entity);
                }
            }
        }
    }

    /// The entities the placeables' graphs made that are there now, with
    /// their latest frames ([`crate::replication::WorldDelivery::update_placed`]).
    pub fn made(&self) -> impl Iterator<Item = MadeView<'_>> {
        self.world
            .iter()
            .flat_map(MapEntityWorld::made)
            .map(|made| MadeView {
                entity: made.entity,
                definition: made.definition,
                position: made.position,
                frame: self.made_frames.get(&made.entity),
                create: None,
            })
    }

    /// The pickups the running placeables hold now (the health packs'
    /// `0046` st5), for the bodies' searches (`0033` st11).
    pub fn pickups(&self) -> Vec<Pickup> {
        self.world
            .iter()
            .flat_map(MapEntityWorld::pickups)
            .copied()
            .collect()
    }

    /// The health changes the placeables made since the last call (a
    /// health pack heals the body that asked), for the match's health code.
    pub fn take_health_changes(&mut self) -> Vec<HealthChange> {
        self.world
            .as_mut()
            .map(MapEntityWorld::take_health_changes)
            .unwrap_or_default()
    }

    /// The auras the placeables put on bodies or took off since the last
    /// call (a capture point's area aura `02A2`), for the bodies' scripts.
    pub fn take_auras(&mut self) -> Vec<AuraChange> {
        self.world
            .as_mut()
            .map(MapEntityWorld::take_auras)
            .unwrap_or_default()
    }

    /// The running placeables' entity variables now, as other entities'
    /// graphs read them (`ModeRunner::set_map_variables`).
    pub fn entity_variables(&self) -> Vec<(u32, Variables)> {
        self.world
            .iter()
            .flat_map(MapEntityWorld::entities)
            .filter(|placed| placed.running())
            .map(|placed| (placed.entity, placed.entity_variables()))
            .collect()
    }

    pub(crate) fn set_foreign_variables(&mut self, variables: &Arc<[(u32, Variables)]>) {
        if let Some(world) = &mut self.world {
            world.set_foreign_variables(variables);
        }
    }

    /// The running scripts' game messages the match hasn't taken yet.
    pub fn messages(&self) -> &[GameMessage] {
        &self.messages
    }

    /// The running scripts' game messages and message ends since the last
    /// call, for the match to route ([`crate::messages`]).
    pub fn take_messages(&mut self) -> (Vec<GameMessage>, Vec<MessageEnd>) {
        (
            std::mem::take(&mut self.messages),
            std::mem::take(&mut self.ends),
        )
    }

    /// The running scripts' held sends' new parameters since the last call,
    /// for the match to route after its messages
    /// ([`crate::messages::deliver_updates`]).
    pub fn take_message_updates(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.updates)
    }

    /// The player and first body the next dummy bot the scripts make gets
    /// (`STU_FC3921B1`, the Training Partner console `265F`); None: they
    /// can make none now. The match sets it before each run.
    pub fn set_next_dummy(&mut self, next: Option<NextDummy>) {
        self.next_dummy = next;
        if let Some(world) = &mut self.world {
            world.set_next_dummy(next);
        }
    }

    /// The dummy bots the running scripts made or removed since the last
    /// call, in order, for the match to make or remove.
    pub fn take_dummy_changes(&mut self) -> Vec<DummyChange> {
        self.take_dummies();
        std::mem::take(&mut self.dummies)
    }

    /// The world's dummy bot changes go to the match.
    fn take_dummies(&mut self) {
        let Some(world) = &mut self.world else {
            return;
        };
        let changes = world.take_dummy_changes();
        if changes
            .iter()
            .any(|change| matches!(change, DummyChange::Create { .. }))
        {
            // The bot took the player and body it was given.
            self.next_dummy = None;
        }
        self.dummies.extend(changes);
    }

    /// The scope instances the running scripts' scope states opened or
    /// closed on their targets since the last call (the Training Partner
    /// console's scopes on the players' bodies and controllers), for the
    /// match to carry out in the targets' components.
    pub fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        let Some(world) = &mut self.world else {
            return Vec::new();
        };
        let mut changes = world.take_scope_changes();
        changes.retain(|change| {
            let source = match change {
                ScopeChange::Open { source, .. } | ScopeChange::Close { source, .. } => source,
            };
            world
                .entity(source.entity)
                .is_some_and(|placed| placed.running())
        });
        changes
    }

    /// The match opened the scope instance `instance` on `target` for the
    /// scope state `source`.
    pub fn scope_opened(&mut self, source: ScopeSource, target: u32, instance: u16) {
        if let Some(world) = &mut self.world {
            world.scope_opened(source, target, instance);
        }
    }

    /// A scope instance on a player's body set a variable of its placed
    /// scope state's instance (`STU_D49BBD03`).
    pub fn set_parent_variable(&mut self, write: &ParentWrite) {
        if let Some(world) = &mut self.world {
            world.set_parent_variable(write);
        }
    }

    /// Whether a running script runs the placed entity `entity`.
    pub fn runs(&self, entity: u32) -> bool {
        self.world
            .as_ref()
            .and_then(|world| world.entity(entity))
            .is_some_and(|placed| placed.running())
    }

    /// A game message to the placed entity it names, or to every running
    /// script but its sender's ([`EVERY_ENTITY`]): their entries run now;
    /// what they send goes with the next tick's messages.
    pub fn receive_message(&mut self, message: &GameMessage) {
        let Some(world) = &mut self.world else {
            return;
        };
        if message.target == EVERY_ENTITY {
            world.receive_everywhere(message.sender, message.message, &message.parameters);
        } else {
            world.receive_message(
                message.target,
                message.sender,
                message.message,
                &message.parameters,
            );
        }
    }

    /// A persistent sender let its message to the placed entity
    /// `end.target` go.
    pub fn end_message(&mut self, end: &MessageEnd) {
        if let Some(world) = &mut self.world {
            world.end_message(end.target, end.sender, end.message);
        }
    }

    /// A persistent sender that the placed entity `update.target` holds
    /// changed its parameters (`update.parameters`).
    pub fn update_message(&mut self, update: &GameMessage) {
        if let Some(world) = &mut self.world {
            world.update_message(
                update.target,
                update.sender,
                update.message,
                &update.parameters,
            );
        }
    }

    /// The mode entity's variables as the mode's graph keeps them, for the
    /// scripts that read them ([`MapEntityWorld::set_mode_variables`]).
    pub fn set_mode_variables(&mut self, variables: &Variables) {
        if let Some(world) = &mut self.world {
            world.set_mode_variables(variables);
        }
    }

    /// Each complete script's latest frame, by entity.
    pub fn frames(&self) -> impl Iterator<Item = (u32, &ProjectedFrame)> {
        self.frames.iter().map(|(&entity, frame)| (entity, frame))
    }

    /// The encoder of [`Self::frames`] and [`Self::made`]'s; none before
    /// the scripts started, when there are none.
    pub(crate) fn encoder(&self) -> Option<SnapshotEncoder<'_>> {
        Some(frame_encoder(
            &self.graphs,
            &self.codecs,
            self.world.as_ref()?,
        ))
    }

    /// The placed entity `entity` goes (a mode graph removed it,
    /// `STU_A3DC6A25`): its graphs end, or never start, and it sends no
    /// more frames.
    pub fn remove(&mut self, entity: u32) {
        self.placed.retain(|placed| placed.entity() != entity);
        self.frames.remove(&entity);
        if let Some(world) = &mut self.world {
            world.remove(entity);
        }
    }

    /// The placeables that removed themselves since the last call.
    pub fn take_removed(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.removed)
    }
}

fn frame_encoder<'a>(
    graphs: &'a GraphStore,
    codecs: &'a CodecTable,
    world: &MapEntityWorld,
) -> SnapshotEncoder<'a> {
    SnapshotEncoder::new(graphs, codecs).with_unknowns(world.unknowns())
}

/// One entity's script stream on one client.
#[derive(Debug)]
struct PlacedView {
    stream: BodyStream<ProjectedSnapshot>,
    /// The serial of the frame last queued; none when the client may need
    /// more of the same frame: it acknowledged one since.
    queued: Option<u64>,
    /// The newest delta not sent yet: a newer one replaces it.
    unsent: Option<u32>,
}

/// The script streams on one client of every placeable and of every entity
/// a graph made. Each starts with a full frame; once the client has it,
/// deltas from the frame it acknowledged follow. Only a delta can tell the
/// client that an action ran (a health pack's pickup sound, `0046` rid2).
#[derive(Debug, Default)]
pub(crate) struct PlacedViews {
    views: HashMap<u32, PlacedView>,
}

impl PlacedViews {
    pub(crate) fn clear(&mut self) {
        self.views.clear();
    }

    /// The entity went, or another stream sends its frames from here on:
    /// that one goes on after the chunk returned, the last of this one
    /// (`BodyStream::after`). A later entity with its id starts a new
    /// stream.
    pub(crate) fn forget(&mut self, entity: u32) -> u32 {
        self.views
            .remove(&entity)
            .map_or(0, |view| view.stream.latest_data())
    }

    /// The chunks of the frames this client doesn't have yet, for the
    /// entities whose create it holds; the client is in the match since
    /// `watched_from_ms`.
    pub(crate) fn update<'a>(
        &mut self,
        encoder: &SnapshotEncoder<'_>,
        frames: impl Iterator<Item = (u32, &'a ProjectedFrame)>,
        created: impl Fn(u32) -> bool,
        watched_from_ms: u64,
    ) -> Vec<ScriptChunk> {
        let mut out = Vec::new();
        for (entity, frame) in frames {
            if !created(entity) {
                continue;
            }
            let view = self.views.entry(entity).or_insert_with(|| {
                let mut stream = BodyStream::new(entity);
                stream.watch_from(watched_from_ms);
                stream.create_arrived();
                PlacedView {
                    stream,
                    queued: None,
                    unsent: None,
                }
            });
            match view.queue(encoder, frame) {
                Ok(chunk) => out.extend(chunk),
                Err(error) => eprintln!("entity {entity:08X}'s frame failed ({error})"),
            }
        }
        out
    }

    /// Whether chunk `last` still has to reach the client: one that a newer
    /// one replaced before it went out, or that an acknowledged one covers,
    /// doesn't.
    pub(crate) fn current(&self, entity: u32, last: u32) -> bool {
        self.views
            .get(&entity)
            .is_some_and(|view| view.stream.ready_to_send(last))
    }

    pub(crate) fn sent(&mut self, entity: u32, last: u32) {
        if let Some(view) = self.views.get_mut(&entity) {
            view.stream.sent(last);
            if view.unsent == Some(last) {
                view.unsent = None;
            }
        }
    }

    /// Chunk `last` arrived or was lost; true: send it again.
    pub(crate) fn delivered(&mut self, entity: u32, last: u32, arrived: bool) -> bool {
        let Some(view) = self.views.get_mut(&entity) else {
            return false;
        };
        if arrived {
            if view.stream.arrived(last).advanced {
                view.queued = None;
            }
            return false;
        }
        // A newer chunk covers a lost older one.
        view.stream.lost(last).retry && last == view.stream.last()
    }
}

impl PlacedView {
    /// The chunk that brings the client `frame`, if one is due.
    fn queue(
        &mut self,
        encoder: &SnapshotEncoder<'_>,
        (projected, frame): &ProjectedFrame,
    ) -> Result<Option<ScriptChunk>, SnapshotError> {
        if self.queued == Some(frame.serial) {
            return Ok(None);
        }
        if self.stream.base().is_none() {
            if self.stream.pending().next().is_some() {
                return Ok(None); // the full frame is on its way
            }
            self.queued = Some(frame.serial);
            let bits = frame.bits_from(self.stream.watched_from_ms());
            return Ok(Some(self.stream.full(bits, projected.clone())?));
        }
        self.queued = Some(frame.serial);
        let chunk = encoder.queue_delta(
            &mut self.stream,
            projected,
            DeltaKind::Observer { resend: true },
            FRAME_MS as u32,
        )?;
        if let Some(chunk) = &chunk
            && let Some(old) = self.unsent.replace(chunk.last)
        {
            self.stream.discard_unsent(old);
        }
        Ok(chunk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        messages::{HeldReach, deliver_held},
        mode_script::ModeRunner,
        scene_assets::{PreparedScene, SceneAssets},
    };
    use lucy_content::maps::{GameMap, SpawnChoice};
    use lucy_script::{
        stream::ChangeKey,
        wire::{Value, Variables},
    };

    /// The Practice Range as the room runs it (`game_service.rs` `tick`,
    /// `update_flows`, `route_messages`): `13C0` from the room's first
    /// tick, the placed scripts with no stand-in `0724`, then the mode
    /// graph's held broadcasts to every placed script.
    struct Range {
        scene: PreparedScene,
        mode: ModeRunner,
        reach: HeldReach,
    }

    impl Range {
        fn start(assets: &SceneAssets, tick: u32) -> Self {
            let scene = assets.prepare(GameMap::practice_range()).unwrap();
            let mode = ModeRunner::start(&scene, tick, Vec::new());
            assert!(mode.graph_driven(), "{:?}", mode.gaps());
            Self {
                scene,
                mode,
                reach: HeldReach::default(),
            }
        }

        fn advance(&mut self, tick: u32) {
            self.scene.advance_placed(tick, &[]);
            self.mode.advance(tick, &Variables::new(), Vec::new());
            let held = self.mode.held().to_vec();
            let (_, placed) = self.scene.message_recipients(tick);
            deliver_held(&held, &mut self.reach, &mut [placed]);
        }
    }

    fn frame(value: u64) -> PlacedFrame {
        let mut bits = BitWriter::new();
        bits.bits(value, 8).unwrap();
        PlacedFrame {
            serial: 1,
            bits: Arc::new(bits),
            pulses: Vec::new(),
        }
    }

    /// An entity's whole frame whose graphs pulsed at 1600 and 3200 ms
    /// ([`PlacedFrame::pulses`]): a client gets as new the pulses since it
    /// came.
    #[test]
    fn a_whole_frame_carries_the_pulses_since_the_client_came_as_new() {
        const ACTOR: u32 = 0x8000_0166;
        let pulsing = PlacedFrame {
            pulses: vec![(1600, frame(11).bits), (3200, frame(12).bits)],
            ..frame(10)
        };
        for (came, expected) in [(0, 11), (1600, 11), (1601, 12), (3200, 12), (3201, 10)] {
            let mut stream = Stream::new(ACTOR);
            stream.watch_from(came);
            assert_eq!(
                pulsing.queue(&mut stream).unwrap(),
                Stream::new(ACTOR).full(&frame(expected).bits).unwrap(),
                "came at {came} ms"
            );
        }
    }

    /// A client's frames of a Range health pack: none before its create
    /// arrived; then the whole frame, once; the changes meanwhile wait for
    /// its arrival. The pickup reaches him as a delta that names `0046`'s
    /// rid2 (remote 0, the effect `0094` with the pickup's sound, on #40),
    /// and the return as one that names rid4 (remote 1, `01BC`). A lost
    /// delta goes again until a newer one replaced it, and once he has
    /// everything nothing goes.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn a_health_packs_pickup_and_return_reach_a_client_as_actions() {
        const BODY: u32 = 0xa000_0101;
        const PACK: u32 = 0x8000_00bc;
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let mut range = Range::start(&assets, 100);
        range.advance(100);
        range.advance(101);
        let mut views = PlacedViews::default();
        let queue = |range: &Range, views: &mut PlacedViews, created: bool| {
            let scripts = range.scene.placed_scripts();
            let encoder = scripts.encoder().unwrap();
            let pack = scripts.frames().filter(|(entity, _)| *entity == PACK);
            views.update(&encoder, pack, |_| created, 0)
        };
        // The actions a chunk carries.
        let actions = |views: &PlacedViews, last: u32| {
            views.views[&PACK]
                .stream
                .pending()
                .find(|(number, ..)| *number == last)
                .unwrap()
                .2
                .iter()
                .filter(|key| matches!(key, ChangeKey::Action { .. }))
                .count()
        };
        let one = |sent: Vec<ScriptChunk>| {
            let [chunk] = sent.as_slice() else {
                panic!("{sent:?}");
            };
            chunk.last
        };
        assert!(queue(&range, &mut views, false).is_empty());
        let full = one(queue(&range, &mut views, true));
        let ask = GameMessage {
            sender: BODY,
            target: PACK,
            message: 0x0240_0000_0000_0643,
            parameters: Variables::new(),
        };
        range.scene.set_placed_target_candidates(&[candidate(BODY)]);
        range.scene.message_recipients(101).1.receive_message(&ask);
        range.advance(102);
        assert!(queue(&range, &mut views, true).is_empty());
        views.sent(PACK, full);
        assert!(!views.delivered(PACK, full, true));

        let taken = one(queue(&range, &mut views, true));
        assert_eq!(actions(&views, taken), 1);
        assert!(queue(&range, &mut views, true).is_empty());
        views.sent(PACK, taken);
        assert!(views.delivered(PACK, taken, false), "a lost delta");
        range.advance(103);
        let newer = one(queue(&range, &mut views, true));
        assert_eq!(actions(&views, newer), 1);
        assert!(
            !views.delivered(PACK, taken, false),
            "a newer one covers it"
        );
        views.sent(PACK, newer);
        assert!(!views.delivered(PACK, newer, true));
        assert!(!views.current(PACK, taken) && !views.current(PACK, newer));

        // The chase back changes no frame but its last: rid4 runs 10 s on.
        let mut returned = 0;
        for tick in 104..800 {
            range.advance(tick);
            for chunk in queue(&range, &mut views, true) {
                returned += actions(&views, chunk.last);
                views.sent(PACK, chunk.last);
                assert!(!views.delivered(PACK, chunk.last, true));
            }
        }
        assert_eq!(returned, 1);
        assert!(queue(&range, &mut views, true).is_empty());
    }

    /// A living body of the first team, at the origin.
    fn candidate(entity: u32) -> TargetCandidate {
        TargetCandidate {
            published_hero: None,
            entity,
            velocity: None,
            possession: lucy_script::expr::BodyPossession::same(Some(entity)),
            team: Some(0),
            dead: false,
            filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
            controller: Some(entity & !0xff),
            player: Some(entity & !0xff),
            ai: false,
            ai_control: None,
            feet: [0.0; 3],
            eye_position: None,
            height: 1.8,
            radius: 0.4,
            yaw: 0.0,
            tags: Some(Arc::new(std::collections::BTreeSet::new())),
            health: None,
            hardpoints: None,
            transform: None,
            model_frames: None,
            spawned: Vec::new(),
            movement_parent: None,
        }
    }

    /// The Practice Range's 26 server placeables, with `13C0` running: 22
    /// have graphs; the six
    /// barriers `00F6`, the three spawn doors `0D32` (358, 479, 480), the
    /// six spawn markers `01CE` (137, 150, 243, 415, 482, 590: they give
    /// themselves their team, `STU_0F647E55`, and take `13C0`'s `0724`,
    /// st2, whose st1 tags each marker `0035`) and the spawn room `0D62`
    /// (126, whose target searches `13C0`'s `0724` begins: every field
    /// they set is understood, `vm/targets.rs`) run whole and have frames,
    /// as do the four health packs (185, 188, 199, 416), whose `0046`
    /// (played by `0216`/`0217`) keeps them up: each made its visual (st15
    /// StateCreateEntity, `005F`/`0060`, the 23rd to 26th entities) and
    /// holds its pickup; and the pad `26F8` (586: the Training Partner
    /// setting, ruleset 29450, is on, so it keeps itself); the console
    /// `265F` still meets gaps and sends nothing. Each door's frame
    /// changes once in its first 300 frames, as it takes `13C0`'s `0702`
    /// (st12, remote slot 7, writes its remote sync variables #8869 and
    /// #8870 from `03C5` and `03C4`) and begins its open state st0, which
    /// holds (`m_2DEAE6A9`, `vm/timers.rs`): it no longer ends 0.05 s on.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_range_placeables_run_their_graphs_and_have_frames() {
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let mut range = Range::start(&assets, 100);
        assert_eq!(range.scene.server_placeables().len(), 26);
        for tick in 100..400 {
            range.advance(tick);
        }
        let scene = &range.scene;
        let world = scene.placed_scripts().world().unwrap();
        assert_eq!(world.entities().len(), 26);
        let packs = [185, 188, 199, 416];
        let makers: Vec<u32> = world
            .made()
            .iter()
            .map(|made| made.maker & 0x7FFF_FFFF)
            .collect();
        assert_eq!(makers, packs);
        assert_eq!(world.pickups().count(), packs.len());
        let room = world.entity(0x8000_007E).unwrap();
        assert!(room.running() && room.complete(), "{:?}", world.gaps());
        let framed: Vec<u32> = scene
            .placed_scripts()
            .frames()
            .map(|(entity, _)| entity & 0x7FFF_FFFF)
            .collect();
        assert_eq!(
            framed,
            [
                126, 137, 150, 185, 188, 199, 204, 243, 340, 358, 398, 400, 415, 416, 424, 479,
                480, 482, 548, 586, 590
            ]
        );
        for door in [358, 479, 480] {
            let (_, frame) = scene
                .placed_scripts()
                .frames()
                .find(|(entity, _)| *entity == 0x8000_0000 | door)
                .unwrap();
            assert_eq!(frame.1.serial, 2, "door {door}");
        }
        let gaps = world.gaps();
        assert!(
            gaps.keys()
                .all(|(graph, _)| ![0x01ce, 0x0d62].contains(graph)),
            "{gaps:?}"
        );
    }

    /// A Range health pack's `0046`: its pickup (st5) is a 0.7 m sphere
    /// 0.5 m above the pack for any team (kind 0). A living body's `0643`
    /// (its `0033` st11 found the pickup) makes the pack heal him by its
    /// #199 (st0: a heal from the pack itself, its #6396e unset, for the
    /// match's health code), drop its pickup and its visual (#467 0, so
    /// st16 ends st15) and come back #384 s later (st2 chases #467 back to
    /// 1 at 1/#384 a second: 10 s for the small `0217`, 15 s for the big
    /// `0216`, times the ruleset's #9522, 1 on the Range), with a new
    /// visual. An ask while it is down heals nothing.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn a_range_health_pack_heals_the_body_that_asks_and_comes_back() {
        const BODY: u32 = 0xa000_0101;
        const TOUCH: u64 = 0x0240_0000_0000_0643;
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let mut range = Range::start(&assets, 100);
        let mut tick = 100;
        while tick < 110 {
            range.advance(tick);
            tick += 1;
        }
        let world = range.scene.placed_scripts().world().unwrap();
        let pickup = *world.pickups().next().unwrap();
        let pack = pickup.entity;
        let [x, y, z] = world.entity(pack).unwrap().position;
        // The VM's vectors and floats are the client's f32 values.
        let single = |value: f64| value as f32;
        assert_eq!(
            (
                pickup.kind,
                single(pickup.radius),
                pickup.team,
                pickup.centre.map(single)
            ),
            (0, 0.7, -1, [x, y + 0.5, z].map(single))
        );
        let visual = |range: &Range| {
            let world = range.scene.placed_scripts().world().unwrap();
            world
                .made()
                .iter()
                .find(|made| made.maker == pack)
                .map(|made| made.entity)
        };
        let first = visual(&range).unwrap();
        let up = |range: &Range| {
            let world = range.scene.placed_scripts().world().unwrap();
            world.pickups().any(|pickup| pickup.entity == pack)
        };
        range.scene.set_placed_target_candidates(&[TargetCandidate {
            feet: [x, y, z],
            ..candidate(BODY)
        }]);
        // The server routes a tick's messages after the placeables ran
        // that tick (`GameService::tick`: `advance_placed`, then
        // `route_messages`), so the ask lands in the last frame they ran.
        tick -= 1;
        let taken = tick;
        let ask = GameMessage {
            sender: BODY,
            target: pack,
            message: TOUCH,
            parameters: Variables::new(),
        };
        range
            .scene
            .message_recipients(taken)
            .1
            .receive_message(&ask);
        let heals = range.scene.take_placed_health_changes();
        let [heal] = heals.as_slice() else {
            panic!("{heals:?}");
        };
        assert_eq!(
            (heal.target, heal.instigator, heal.heal),
            (BODY, pack, true)
        );
        let seconds: u32 = if heal.amount == 75.0 {
            10
        } else if heal.amount == 250.0 {
            15
        } else {
            panic!("heal {}", heal.amount)
        };
        assert!(!up(&range));
        assert_eq!(visual(&range), None);
        range
            .scene
            .message_recipients(taken)
            .1
            .receive_message(&ask);
        assert!(range.scene.take_placed_health_changes().is_empty());
        while !up(&range) {
            tick += 1;
            assert!(tick < taken + 2000, "the pack never came back");
            range.advance(tick);
        }
        // The chase reaches 1 in the first frame that starts once #384 s
        // have run since the pickup (`FRAME_MS` 16 ms frames).
        let frames = (seconds * 1000).div_ceil(lucy_script::timeline::FRAME_MS as u32);
        assert_eq!(tick - taken, frames);
        let second = visual(&range).unwrap();
        assert_ne!(second, first);
    }

    /// The Practice Range's Training Partner console `265F` (267), with
    /// `13C0` running: at its
    /// start it finds its pad `3992` (586, tag `09B7`) and takes the pad's
    /// position and facing (`STU_71A87E92`/`STU_2200A66D`, rid6), reads
    /// the Training Partner setting (ruleset 29450 of the mode entity,
    /// true in `0060.0C6`), so the pad keeps itself (`26F8`), and asks for
    /// its default partner: it removes the dummy bot in red slot 0
    /// (`STU_C1561031`, rid34) and makes a Tracer (`0003.075`, rid36's
    /// #940) there (`STU_FC3921B1`, rid35), whose player (his controller)
    /// goes to #29454.
    /// The facing is the pad's rotation (x y z w) `[0, 0.9528117, 0,
    /// 0.3035622]` turned +z, (2wy, 0, 1 − 2y²) = (0.578470, 0, −0.815704),
    /// as 1/65536 turns (`World::entity_facing`), within 1e-4.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_range_console_makes_its_training_partner_on_its_pad() {
        const CONSOLE: u32 = 0x8000_010B;
        const PAD: u32 = 0x8000_024A;
        const TRACER: u64 = 0x02E0_0000_0000_0003;
        let next = NextDummy {
            player: 0xA000_0200,
            body: 0xA000_0201,
        };
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let mut range = Range::start(&assets, 100);
        range.scene.set_next_dummy(Some(next));
        range.advance(100);
        let changes = range.scene.take_dummy_changes();
        let world = range.scene.placed_scripts().world().unwrap();
        assert!(world.entity(PAD).is_some(), "{:?}", world.gaps());
        let [
            DummyChange::Remove { team: 1, slot: 0 },
            DummyChange::Create { dummy, next: made },
        ] = changes.as_slice()
        else {
            panic!("{changes:?} {:?}", world.gaps());
        };
        assert_eq!(*made, next);
        assert_eq!((dummy.hero, dummy.team, dummy.slot), (TRACER, 1, 0));
        assert_eq!(dummy.position, [34.24001, 1.9917264, 22.972233]);
        let forward = [0.578_470, 0.0, -0.815_704];
        assert!(
            dummy
                .facing
                .iter()
                .zip(forward)
                .all(|(got, want)| (got - want).abs() < 1e-4),
            "{:?}",
            dummy.facing
        );
        let console = world.entity(CONSOLE).unwrap().snapshot().unwrap();
        let partner = console
            .instances
            .values()
            .find_map(|instance| instance.variables.get(&29454));
        assert_eq!(
            partner,
            Some(&lucy_script::wire::Value::Entity(next.player))
        );
        // One bot a player and body: the next needs new ones.
        range.advance(101);
        assert!(range.scene.take_dummy_changes().is_empty());
        // With its dummy made, the console runs whole and has its frame.
        let world = range.scene.placed_scripts().world().unwrap();
        assert!(
            world.entity(CONSOLE).unwrap().complete(),
            "{:?}",
            world.gaps()
        );
        assert!(
            range
                .scene
                .placed_scripts()
                .frames()
                .any(|(entity, _)| entity == CONSOLE)
        );
    }

    /// The console's scopes (`265F`, `vm/scopes.rs`): a living blue body
    /// a metre from the console gets scope 12 (rid2 st1) and its
    /// controller scope 126 (rid20 st6), both created with the console.
    /// On the body the scope instance begins st1, which follows its scope
    /// plug to the LogicalButton st9 (button 81); the hero select key (H,
    /// action byte 42) there sets the body's `#25456e`, the picker's
    /// condition (StateStack rid40).
    ///
    /// Then the pick: the picker (client-only rid52 in scope 126) sends
    /// `1213` {`08E6` hero, `08E7` true} to its own instance on the
    /// controller (`STU_79A131B4` rid18; each parameter an array of one
    /// value, which the server reads as that value: `replication.rs`
    /// `parameter_value`). Entry rid22's filter passes for a hero he may
    /// play (`STU_94AED9DC`/`STU_AFC074B3`), and it sends `1214` to
    /// `STU_69DBE90D(owner())`, his body. There scope 12's entry rid24
    /// (node 30 → rid41) ends the picker's StateStack rid40 and, `#2114`
    /// true, sets `#940` = the pick (#13161), removes red slot 0's dummy
    /// (`STU_C1561031`) and makes the picked hero's on the pad, with the
    /// pad's position and facing the scope copied from the console
    /// (`STU_FC3921B1` rid4), and writes `#940` into the console's own
    /// instance (`STU_D49BBD03` rid53, `set_parent_variable`).
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_range_console_opens_its_scopes_and_a_pick_replaces_its_partner() {
        use lucy_content::{
            heroes::{ANA, SOLDIER},
            maps::PRACTICE_RANGE_MODE,
        };
        use lucy_script::{
            player::PlayerWorld,
            vm::{Component, Root, ScopeChange},
            wire::Value,
        };
        use lucy_wire::commands::Command;
        const CONSOLE: u32 = 0x8000_010B;
        const BODY: u32 = 0xA000_0101;
        const CONTROLLER: u32 = 0xA000_0100;
        const PICK: u64 = 0x0240_0000_0000_1213;
        const REPICK: u64 = 0x0240_0000_0000_1214;
        let next = NextDummy {
            player: 0xA000_0300,
            body: 0xA000_0301,
        };
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let mut range = Range::start(&assets, 100);
        range.advance(100);
        let console = range
            .scene
            .placed_scripts()
            .world()
            .unwrap()
            .entity(CONSOLE)
            .unwrap();
        let [x, y, z] = console.position;
        range.scene.set_placed_target_candidates(&[TargetCandidate {
            published_hero: None,
            entity: BODY,
            velocity: None,
            possession: lucy_script::expr::BodyPossession::same(Some(BODY)),
            team: Some(0),
            dead: false,
            filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
            controller: Some(CONTROLLER),
            player: Some(CONTROLLER),
            ai: false,
            ai_control: None,
            feet: [x + 1.0, y, z],
            eye_position: None,
            height: 2.0,
            radius: 0.4,
            yaw: 0.0,
            tags: None,
            health: None,
            hardpoints: None,
            transform: None,
            model_frames: None,
            spawned: Vec::new(),
            movement_parent: None,
        }]);
        range.scene.take_scope_changes();
        for tick in 101..=112 {
            range.advance(tick);
        }
        let changes = range.scene.take_scope_changes();
        let opened = |target: u32| {
            changes.iter().find(
                |change| matches!(change, ScopeChange::Open { target: to, .. } if *to == target),
            )
        };
        let gaps = range.scene.placed_scripts().world().unwrap().gaps();
        let (Some(scope_126), Some(change)) = (opened(CONTROLLER), opened(BODY)) else {
            panic!("{changes:?} {gaps:?}");
        };
        let ScopeChange::Open {
            source,
            graph: 0x265f,
            scope: 126,
            creator: CONSOLE,
            ..
        } = scope_126
        else {
            panic!("{scope_126:?}");
        };
        assert_eq!((source.entity, source.state), (CONSOLE, 6));
        let ScopeChange::Open {
            source,
            graph: 0x265f,
            scope: 12,
            creator: CONSOLE,
            ..
        } = change
        else {
            panic!("{change:?}");
        };
        assert_eq!((source.entity, source.state), (CONSOLE, 1));
        // The body's side, its own component: the scope instance.
        let mut world = PlayerWorld::new(
            range.scene.shared_graphs(),
            CONTROLLER,
            BODY,
            0,
            PRACTICE_RANGE_MODE,
            SOLDIER,
        );
        let mut body = Component::start(
            range.scene.shared_graphs(),
            BODY,
            Variables::new(),
            Vec::<Root>::new(),
            112,
            &mut world,
            lucy_script::vm::MAX_INIT_WORK,
        )
        .unwrap();
        let id = body.change_scope(change, &mut world).unwrap().unwrap();
        let snapshot = body.snapshot().unwrap();
        let instance = &snapshot.instances[&id];
        assert_eq!(instance.scope.as_ref().map(|scope| scope.id), Some(12));
        assert!(
            instance.states.get(&9).is_some_and(|state| state.active),
            "{:?} {:?}",
            instance.states.keys().collect::<Vec<_>>(),
            snapshot.diagnostics
        );
        body.advance_command(
            Command {
                frame: 113,
                action: 42,
                ..Command::default()
            },
            &mut world,
        )
        .unwrap();
        let stacked = |body: &Component| {
            let snapshot = body.snapshot().unwrap();
            let raised = snapshot
                .resolved_bindings
                .get(&(0, 25456))
                .or_else(|| snapshot.variables.get(&25456))
                .cloned();
            let active = snapshot.instances[&id]
                .states
                .get(&17)
                .is_some_and(|state| state.active);
            (active, raised)
        };
        // The StateStack rid40 (st17) stacks it.
        assert_eq!(stacked(&body), (true, Some(Value::Bool(true))));
        // The controller's side: `0C90` with scope 126, possessing the body.
        let mut controller = range
            .scene
            .controller()
            .start_script(
                range.scene.shared_graphs(),
                CONTROLLER,
                0,
                false,
                range.scene.heroes(),
                112,
            )
            .unwrap();
        controller
            .possessed(lucy_script::expr::BodyPossession::same(Some(BODY)), SOLDIER)
            .unwrap();
        let picker = controller.change_scope(113, scope_126).unwrap().unwrap();
        controller.take_messages();
        let pick = Variables::from([(0x08e6, Value::Asset(ANA)), (0x08e7, Value::Bool(true))]);
        assert_eq!(
            controller
                .receive_in_instance(114, picker, PICK, pick)
                .unwrap(),
            1
        );
        let messages = controller.take_messages();
        let repick: Vec<_> = messages
            .iter()
            .filter(|message| message.message == REPICK)
            .collect();
        let [repick] = repick.as_slice() else {
            panic!("{messages:?}");
        };
        assert_eq!(repick.target, BODY);
        world.next_dummy = Some(next);
        assert_eq!(
            body.receive_message(CONTROLLER, REPICK, repick.parameters.clone(), &mut world)
                .unwrap(),
            1
        );
        let changes = world.take_dummy_changes();
        let [
            DummyChange::Remove { team: 1, slot: 0 },
            DummyChange::Create { dummy, next: made },
        ] = changes.as_slice()
        else {
            panic!("{changes:?} {:?}", body.snapshot().unwrap().diagnostics);
        };
        assert_eq!(*made, next);
        assert_eq!((dummy.hero, dummy.team, dummy.slot), (ANA, 1, 0));
        assert_eq!(dummy.position, [34.24001, 1.9917264, 22.972233]);
        assert!(!stacked(&body).0, "the picker closes");
        let writes = world.take_parent_writes();
        let [write] = writes.as_slice() else {
            panic!("{writes:?}");
        };
        assert_eq!(
            (write.source.entity, write.variable, &write.value),
            (CONSOLE, 940, &Value::Asset(ANA))
        );
        range.scene.set_parent_variable(write);
        let console = range
            .scene
            .placed_scripts()
            .world()
            .unwrap()
            .entity(CONSOLE)
            .unwrap()
            .snapshot()
            .unwrap();
        assert!(
            console
                .instances
                .values()
                .any(|instance| instance.variables.get(&940) == Some(&Value::Asset(ANA)))
        );
    }

    /// The Practice Range's spawn room `0D62` (126) takes `13C0`'s `0724`
    /// (st9, held to every entity: invulnerable, heal and hero select, no
    /// team), the only `0724` there is,
    /// and sends `0723` with its three flags to a living blue hero whose
    /// feet are in its area (`STU_73E1C5F0`), not to a red one, a dead one
    /// or one outside; it lets it go when he walks out. Its two searches
    /// (st0, rid 0, and st3, rid 4) search every 12 frames (`m_DD792FF0`
    /// 3): on the ticks where `(tick + h) as i32 % 12 == 0`, `h` the FNV-1a
    /// hash of the bytes of `0x8000_007E ^ rid`: for st0 `0xA9DA_B4EB`,
    /// -1445284629 as i32 (-1445284629 + 105 = -12 × 120440377: ticks 105,
    /// 117, 129, …), for st3 `0xEA8B_B12F`, -359943889 (-359943889 + 97 =
    /// -12 × 29995316: ticks 97, 109, 121, …). The room's frame goes out
    /// from the first tick, and again when its searches change it.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_range_spawn_room_holds_the_heroes_of_its_team_inside() {
        const ROOM: u32 = 0x8000_007E;
        const HELD: u64 = 0x0240_0000_0000_0723;
        let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
        let map = GameMap::practice_range();
        let (spawn, _) = map.spawn_point_in(0, 0, SpawnChoice::First).unwrap();
        let mut range = Range::start(&assets, 100);
        let from_mode = GameMessage {
            sender: GAME_MODE_ENTITY,
            target: EVERY_ENTITY,
            message: ROOM_MESSAGE,
            parameters: room_message(None),
        };
        assert!(
            range.mode.held().contains(&from_mode),
            "{:?}",
            range.mode.held()
        );
        let body = |entity: u32, team: u8, dead: bool, feet: [f64; 3]| TargetCandidate {
            published_hero: None,
            entity,
            velocity: None,
            possession: lucy_script::expr::BodyPossession::same(Some(entity)),
            team: Some(team),
            dead,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::Hero,
                0x80_0000 << team,
                dead,
            ),
            controller: None,
            player: None,
            ai: false,
            ai_control: None,
            feet,
            eye_position: None,
            height: 2.0,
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
        let outside = [spawn[0] + 60.0, spawn[1], spawn[2] + 60.0];
        let bodies = |at: [f64; 3]| {
            vec![
                body(0x0000_1001, 0, false, at),
                body(0x0000_1002, 1, false, spawn),
                body(0x0000_1003, 0, true, spawn),
            ]
        };
        let frame_serial = |scene: &PreparedScene| {
            scene
                .placed_scripts()
                .frames()
                .find(|(entity, _)| *entity == ROOM)
                .map(|(_, frame)| frame.1.serial)
        };
        range.advance(100);
        let world = range.scene.placed_scripts().world().unwrap();
        let room = world.entity(ROOM).unwrap();
        assert!(room.running() && room.complete(), "{:?}", world.gaps());
        let first = frame_serial(&range.scene).expect("the room's frame");
        // Each tick of `ticks`: the `0723`s sent (tick, target, parameters)
        // and let go (tick, target).
        let run = |range: &mut Range, ticks: std::ops::RangeInclusive<u32>| {
            let (mut sent, mut ended) = (Vec::new(), Vec::new());
            for tick in ticks {
                range.advance(tick);
                let (messages, ends) = range.scene.take_placed_messages();
                sent.extend(
                    messages
                        .iter()
                        .filter(|message| message.message == HELD)
                        .map(|message| {
                            assert_eq!(message.sender, ROOM);
                            (tick, message.target, message.parameters.len())
                        }),
                );
                ended.extend(ends.iter().map(|end| {
                    assert_eq!((end.sender, end.message), (ROOM, HELD));
                    (tick, end.target)
                }));
            }
            (sent, ended)
        };
        range.scene.set_placed_target_candidates(&bodies(spawn));
        assert_eq!(
            run(&mut range, 101..=120),
            (vec![(105, 0x0000_1001, 3)], vec![])
        );
        assert!(frame_serial(&range.scene).unwrap() > first);
        range.scene.set_placed_target_candidates(&bodies(outside));
        assert_eq!(
            run(&mut range, 121..=140),
            (vec![], vec![(129, 0x0000_1001)])
        );
    }

    /// The install's 2ABA, not a Rust lift rule: requires a real movement
    /// parent, waits for a rider, pauses at half progress and returns.
    #[test]
    #[ignore = "requires the derived 104319 data and the Volskaya collision"]
    fn the_lift_graph_drives_its_derived_track_up_and_back() {
        const LIFT: u32 = 0x8000_078b;
        let runtime = lucy_testkit::runtime_dir();
        let assets = SceneAssets::load(&runtime).unwrap().with_collision_build(
            crate::scene_assets::install_collision_build(lucy_testkit::game_dir()),
        );
        let catalog = lucy_content::maps::MapCatalog::load(runtime.join("data")).unwrap();
        let map = catalog
            .game_map(
                0x0800_0000_0000_01db,
                crate::match_flow::ASSAULT,
                "Assault",
                false,
                &[6, 6],
            )
            .unwrap();
        let scene = assets.prepare(map).unwrap();
        let definition = Arc::clone(
            scene
                .server_placeables()
                .iter()
                .find(|p| p.entity() == LIFT)
                .unwrap(),
        );
        let track = Arc::clone(definition.track.as_ref().unwrap());
        assert_eq!(
            track
                .waypoints()
                .iter()
                .map(|point| point.entity & 0x7fff_ffff)
                .collect::<Vec<_>>(),
            [1576, 1577, 1578]
        );
        let rise = track.position(track.waypoints()[1].distance)[1] - track.position(0.0)[1];
        assert!((rise - 4.5).abs() < 0.01, "{rise}");
        // Run only this placed graph. Advancing every Volskaya placeable
        // tests unrelated scripts and makes a short lift cycle expensive.
        let mut world = MapEntityWorld::start(
            Arc::clone(&scene.placed_scripts().graphs),
            scene.map().mode_guid,
            scene.map().ruleset,
            scene.mode_random(),
            Unknowns::Refuse,
            [],
            Some(scene.map_tags()),
            Some(scene.map_rays()),
            None,
            0,
        );
        world.set_tracks(BTreeMap::from([(LIFT, Arc::clone(&track))]));
        world.place([definition.placement(&scene.placed_scripts().references)]);
        let mut rider = TargetCandidate {
            published_hero: None,
            entity: 0xa000_0101,
            velocity: None,
            possession: lucy_script::expr::BodyPossession::same(Some(0xa000_0101)),
            team: Some(0),
            dead: false,
            filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
            controller: Some(0xa000_0100),
            player: Some(0xa000_0100),
            ai: false,
            ai_control: None,
            feet: definition.position,
            eye_position: None,
            height: 1.8,
            radius: 0.4,
            yaw: 0.0,
            tags: Some(Arc::new(Default::default())),
            health: None,
            hardpoints: None,
            transform: None,
            model_frames: None,
            spawned: Vec::new(),
            movement_parent: None,
        };
        for tick in 1..=140 {
            world.set_players(vec![rider.clone()]);
            world.advance(tick);
        }
        assert!(world.entity(LIFT).unwrap().track_distance().is_none());
        rider.movement_parent = Some(LIFT);
        let mut phases = Vec::new();
        let mut previous_distance = None;
        let mut finished = false;
        for tick in 141..=450 {
            world.set_players(vec![rider.clone()]);
            world.advance(tick);
            let lift = world.entity(LIFT).unwrap();
            assert!(lift.complete(), "{:?}", world.gaps());
            rider.feet = lift.position;
            let snapshot = lift.snapshot().unwrap();
            let instance = &snapshot.instances[&1];
            let phase = instance
                .variables
                .get(&2034)
                .cloned()
                .unwrap_or(Value::Null);
            if phases.last() != Some(&phase) {
                phases.push(phase.clone());
            }
            if let Some(distance) = lift.track_distance() {
                assert_eq!(lift.position, track.position(distance));
                if let Some(before) = previous_distance {
                    assert!(distance - before <= 8.0 * 0.016 + 1e-10);
                }
                previous_distance = Some(distance);
                if distance == track.length() {
                    assert_eq!(lift.position, track.position(track.length()));
                    finished = true;
                    break;
                }
            }
        }
        assert!(finished, "phases: {phases:?}");
        assert_eq!(
            phases,
            [
                Value::Integer(0),
                Value::Integer(1),
                Value::Integer(2),
                Value::Integer(3),
                Value::Integer(0)
            ]
        );
    }
}
