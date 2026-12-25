//! The other players of a match as one client has them.
//!
//! Follows ow174/game/match.py (`_show_players`, `_show_possession`,
//! `remote_body_create`, `ensure_remote_body`, `remote_movements`,
//! `destroy_for_others`), ow174/game/observers.py (other bodies' H=0
//! statescript) and the 20308 lines of ow174/game/notices.py.
//!
//! Every tick the match builds a read-only [`PlayerView`] of each player in
//! the room from the peers, and each client's [`Others`] brings its client up
//! to date from those views:
//! - each other player's card (20308) and controller entity, his team list
//!   entry (288D) after the entity arrived and again when his pick changes,
//!   and his possession (44/75) once the client has his entity and body;
//! - each other player's live bodies: their creates, a movement record in
//!   every send frame from the frame after each create, their statescripts
//!   as H=0 frames once their creates arrived (a full frame, then deltas),
//!   and their destroys when no longer live or when the player leaves;
//! - "left the game" and the controller entity's destroy when he leaves.
//!
//! Client research (1.74): another player's 44 (his body) makes the client
//! set the body's possessor (43, the comp 44 hook 0x7FF789719850), by which it
//! names the body (0x7FF789CB3F80) and finds his On Fire flag
//! (0x7FF789BE2370); 75 gives the Tab board each row's hero (0x7FF789A16620,
//! read when 74 is there). The hook's re-possess (0x7FF789AB2CF0) resets
//! input and mover only for a possessor with component 59, which only the
//! local player has; a ch3 record of the body likewise feeds only a
//! possessor's 59 (0x7FF7896DAA95). A movement key counts as held for the
//! animation while the last command with throttles is less than 0.1 s old
//! (0x7FF789B20A70), so a standing body carries the tick of that command. A
//! remote body's create carries its movement state at frame 0, older than
//! every record after it (at 0xFFFFFFFE, a create's default, the client
//! would refuse every later record that is not newer, and its rewind
//! history would keep the create's sample: `body::body_create`); retail
//! sent a movement record for every other body in every frame, standing
//! or not (OW2 traffic).

use std::{
    borrow::Cow,
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    io, mem,
    sync::Arc,
    time::Duration,
};

use crate::{
    body::{Birth, BodyCreate, BodyView, body_create, remote_movement},
    notices::{Switch, card_message, card_record, joined_message, left_message},
    placed_script::PlacedFrame,
    pools::PoolCatalog,
    projectiles::{
        DELIVERY_GRACE, FiredProjectile, ObservedOut, ObservedProjectile, ProjectileActorKey,
        ProjectileToken,
    },
    replication::{BODY_REUSE_DELAY, BodyId, Lifetime, kill_feed_fresh},
    scene::{PlayerAppearance, PlayerCard, Possession, filter_component, player_create},
};
use lucy_content::{heroes::Hero, maps::GameMap};
use lucy_core::bits::BitWriter;
use lucy_script::{
    codecs::{Codec, CodecTable},
    expr::BodyPossession,
    graph::GraphStore,
    snapshot::{ProjectedSnapshot, ProjectionCache, SnapshotEncoder, View},
    stream::{BodyStream, DeltaKind, Stream},
    vitals::Vitals,
    vm::{Revision, Snapshot},
    wire::WireError,
};
use lucy_wire::{
    entity::{Component, EntityUpdate, Movement, Operation, SkinTheme},
    jam::codec::Fields,
    messages::Message,
};

/// A card is about 90 bytes, and a datagram's payload at most 1230: a few
/// new players per tick.
const NEW_PLAYERS_PER_TICK: usize = 3;
/// Each card goes once more 2 s later, which redraws the team list after the
/// portrait frames loaded.
const CARD_AGAIN_TICKS: u32 = 125;
/// A delta of values only (no state on or off) goes at most this often.
const LAZY_TICKS: u32 = 8;

/// What must reach the other clients at once (observers.py `_activity`): the
/// instances, the remote states that are on, and the StEC states, whose
/// counters start them again.
/// Each list sorted (an instance id and its state slot are unique), so two
/// activities compare as the sets they are.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ObserverActivity {
    instances: Vec<u16>,
    on: Vec<(u16, u16)>,
    stec: Vec<((u16, u16), bool, u16, u64)>,
}

impl ObserverActivity {
    /// The remote-synced states as an observer's projection keeps them: no
    /// HUD presenters, which no other client draws for this body.
    pub(crate) fn of(snapshot: &Snapshot, graphs: &GraphStore, codecs: &CodecTable) -> Self {
        let mut activity = Self::default();
        for (&id, instance) in &snapshot.instances {
            activity.instances.push(id);
            let Some(graph) = graphs.graph(instance.graph) else {
                continue;
            };
            for (&raw, state) in &instance.states {
                let Some(node) = graph.state(usize::from(raw)) else {
                    continue;
                };
                if !node.is_networked() || node.is_presenter() || !node.is_remote_synced() {
                    continue;
                }
                if state.active {
                    activity.on.push((id, raw));
                }
                if codecs.node_codec(node).is_some_and(Codec::stec)
                    && (state.active || state.activation != 0)
                {
                    activity
                        .stec
                        .push(((id, raw), state.active, state.activation, state.start_ms));
                }
            }
        }
        activity.instances.sort_unstable();
        activity.on.sort_unstable();
        activity.stec.sort_unstable();
        activity
    }
}

/// One player of the room as the match sees him this tick.
pub(crate) struct PlayerView<'a> {
    pub(crate) entity: u32,
    pub(crate) slot: i8,
    pub(crate) team: u8,
    pub(crate) card: &'a PlayerCard,
    /// The controller's selected hero, independent of a copied physical body.
    pub(crate) selected_hero: Option<u64>,
    /// The tick he came into the world; None while he loads or after he left.
    pub(crate) entered: Option<u32>,
    /// His controller frame went out (match.py `steps_done >= 4`).
    pub(crate) presented: bool,
    /// His current body, once he picked a hero, while he is in the world.
    pub(crate) body: Option<RemoteBody<'a>>,
    /// Native current and primary relations; the view relation is current.
    pub(crate) bodies: BodyPossession,
    /// Other live bodies he owns, without changing his controller's pick
    /// or possession. Empty for the usual one-body player.
    pub(crate) retained: Vec<RemoteBody<'a>>,
    /// His last hero switch.
    pub(crate) switch: Option<Switch>,
    /// A dummy bot (`STU_FC3921B1`, the Practice Range's Training Partner):
    /// his coming and going posts no chat line.
    pub(crate) dummy: bool,
}

impl<'a> PlayerView<'a> {
    /// A player whose game has not connected, or has left.
    pub(crate) fn absent(player: &PlayerAppearance<'a>) -> Self {
        Self {
            entity: player.entity,
            slot: player.slot,
            team: player.team,
            card: player.card,
            selected_hero: None,
            entered: None,
            presented: false,
            body: None,
            bodies: BodyPossession::default(),
            retained: Vec::new(),
            switch: None,
            dummy: false,
        }
    }

    fn live_bodies(&self) -> impl Iterator<Item = &RemoteBody<'a>> {
        self.body
            .iter()
            .chain(&self.retained)
            .filter(|_| self.entered.is_some())
    }
}

pub(crate) struct RemoteBody<'a> {
    pub id: BodyId,
    pub definition: u64,
    pub birth: Birth,
    pub hero_resource: Option<u64>,
    pub filter: u64,
    pub hero: &'a Hero,
    /// Its mover's gravity scale, which its movement records carry.
    pub gravity: f64,
    pub skin: SkinTheme,
    /// The server's copy of the body's movement state, in the world.
    pub pose: Movement,
    /// That state as its records carry it: on a platform, in the
    /// platform's frame with the platform as parent (`Mover::record`).
    pub record: Movement,
    /// Its current pools; None = the hero's own.
    pub vitals: Option<&'a Vitals>,
    /// Counts the changes of its pools: a client that has another count
    /// gets them (combat.py `_send_health`).
    pub health: u64,
    /// Its target tags (component 76) and their revision, once its states
    /// changed them: a client that has another revision gets them.
    pub tags: Option<(u64, &'a Component)>,
    /// Its death, while it is dead.
    pub death: Option<RemoteDeath>,
    /// Its statescript, each tick, when another client takes its frames.
    pub script: Option<ObservedScript<'a>>,
}

/// A body's death as the kill feed needs it (combat.py `Vitals.death_tick`,
/// `killer`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RemoteDeath {
    pub tick: u32,
    pub killer: u32,
}

/// What one client can show besides the other players (combat.py
/// `kill_feed_allowed`, server.py `combat_identity_ready`): whether its mode
/// UI arrived, its own current body, and the other entities it has.
#[derive(Clone, Copy, Default)]
pub(crate) struct ViewerReadiness<'a> {
    pub mode_ready: bool,
    pub own_body: Option<u32>,
    pub created: Option<&'a HashSet<u32>>,
    /// The viewer is in the match since then (`WorldDelivery`).
    pub watched_from_ms: u64,
}

impl ViewerReadiness<'_> {
    /// The viewer's own body or an entity it has; None for anything else
    /// (another player's body, which [`Others`] answers).
    fn ready(&self, entity: u32) -> bool {
        self.own_body == Some(entity)
            || self
                .created
                .is_some_and(|created| created.contains(&entity))
    }
}

/// A body's statescript as other clients get it (observers.py `snapshot`):
/// projected at most once per tick, for the full frames a client still
/// needs, and from each client's acknowledged baseline for its deltas.
pub(crate) struct ObservedScript<'a> {
    pub encoder: SnapshotEncoder<'a>,
    pub snapshot: &'a Snapshot,
    /// Shared while it stays the same, so each client's check of what
    /// it was sent compares one address ([`ObserverCache::activity`]).
    pub activity: Option<Arc<ObserverActivity>>,
    pub frame_ms: u32,
    projected: OnceCell<Option<ProjectedSnapshot>>,
    kept: &'a ObserverCache,
}

impl<'a> ObservedScript<'a> {
    /// `activity` makes the observer activity when `kept` has none for the
    /// snapshot's revision.
    pub fn new(
        encoder: SnapshotEncoder<'a>,
        snapshot: &'a Snapshot,
        activity: impl FnOnce() -> Option<ObserverActivity>,
        frame_ms: u32,
        kept: &'a ObserverCache,
    ) -> Self {
        Self {
            encoder,
            snapshot,
            activity: kept.activity(snapshot.revision(), activity),
            frame_ms,
            projected: OnceCell::new(),
            kept,
        }
    }

    /// The observer projection, made when a client first asks for it this
    /// tick; none when the script can't be projected (no client gets its
    /// frames then).
    fn projected(&self) -> Option<&ProjectedSnapshot> {
        self.projected
            .get_or_init(|| self.encoder.project(self.snapshot, View::Observer).ok())
            .as_ref()
    }
}

/// What a body's statescript shows the other clients, kept from one client
/// and tick to the next while the script stays as it was: its observer
/// activity and its last delta projection (for the clients that share the
/// baseline's entity exclusions, all of them in practice).
#[derive(Default)]
pub(crate) struct ObserverCache {
    projection: RefCell<Option<ProjectionCache>>,
    activity: RefCell<Option<(Revision, Option<Arc<ObserverActivity>>)>>,
}

impl ObserverCache {
    /// The activity at `revision`; one that came out as it was keeps its
    /// allocation.
    fn activity(
        &self,
        revision: Revision,
        make: impl FnOnce() -> Option<ObserverActivity>,
    ) -> Option<Arc<ObserverActivity>> {
        let mut kept = self.activity.borrow_mut();
        match &mut *kept {
            Some((at, activity)) if *at == revision => activity.clone(),
            Some((at, activity)) => {
                *at = revision;
                let made = make();
                if made.as_ref() != activity.as_deref() {
                    *activity = made.map(Arc::new);
                }
                activity.clone()
            }
            None => kept.insert((revision, make().map(Arc::new))).1.clone(),
        }
    }
}

/// What the match knows for every client's update this tick.
pub(crate) struct ShowContext<'a> {
    pub map: &'a GameMap,
    pub pools: &'a PoolCatalog,
    /// 288D's plain full frame for a pick (heroselect.py `team_entry_frame`).
    pub entry: &'a dyn Fn(Option<u64>) -> Result<BitWriter, WireError>,
    pub tick: u32,
    /// The mode posts hero switches in the chat (notices.py).
    pub switch_notices: bool,
}

#[derive(Default)]
pub(crate) struct ShowOutput {
    /// Entity records in queue order.
    pub records: Vec<(EntityUpdate, OtherDelivery)>,
    /// 20308 messages for the reliable channel.
    pub cards: Vec<Message>,
    /// Teammates' hero switches to show in the chat.
    pub switches: Vec<Switch>,
}

/// The current lifetime, native body relations, hero and skin another
/// player's 44 and 75 name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Held {
    body: BodyId,
    bodies: BodyPossession,
    hero: u64,
    skin: u64,
}

/// The delivery of a record about another player: each one stays current
/// only for the lifetime it was made for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OtherDelivery {
    Controller {
        serial: u64,
    },
    ControllerDestroy {
        serial: u64,
    },
    Entry {
        serial: u64,
        last: u32,
    },
    Possession {
        serial: u64,
        held: Held,
    },
    Body(BodyId),
    BodyDestroy(BodyId),
    Script {
        body: BodyId,
        last: u32,
    },
    /// The body's pools (combat.py `_send_health`) and filter word, current
    /// while no newer change of either went out.
    Health {
        body: BodyId,
        revision: u64,
    },
    /// The body's target tags, current while no newer change went out.
    Tags {
        body: BodyId,
        revision: u64,
    },
    /// Another player's projectile on this client (projectiles.py
    /// `_ObservedProjectile`): its create and the shooter's shot record,
    /// current while the delivery lives; its destroy until it arrived.
    SeenCreate {
        serial: u64,
    },
    SeenLaunch {
        serial: u64,
    },
    SeenDestroy {
        serial: u64,
    },
    /// A server projectile's copy: chunk `last` of its entity's graph frame
    /// `frame` ([`crate::spawned`]), current while that frame is the
    /// latest.
    SeenFrame {
        serial: u64,
        last: u32,
        frame: u64,
    },
}

/// Another player's controller entity on this client (match.py ShownController).
struct Shown {
    serial: u64,
    card: Fields,
    create_acked: bool,
    /// Its statescript on this client: plain (H=0) full frames of 288D.
    entry: Stream,
    /// The pick its last entry frame carried.
    pick: Option<Option<u64>>,
    card_again: Option<u32>,
    possession: Option<Held>,
    /// The body of the possession this client acknowledged (server.py
    /// `_confirmed_possessions`).
    confirmed: Option<BodyId>,
    /// The serial of his last hero switch this client took.
    switch: Option<u64>,
}

/// Another player's body on this client (match.py `viewer.seen`).
struct Seen {
    id: BodyId,
    /// Native actor ids need not belong to the controller's body-id ring.
    owner: u32,
    lifetime: Lifetime,
    /// Its create is queued, or was already delivered as a standalone actor.
    create_queued: bool,
    /// Its create went out: movement records may follow.
    sent: bool,
    /// Its create arrived: possession and statescript may follow.
    arrived: bool,
    watch: Option<Watch>,
    /// The pool changes this client got (the create's, then updates).
    /// None: not known yet.
    health: Option<u64>,
    /// The filter word it got with them.
    filter: u64,
    /// Counts the updates of the two (0: only the create's).
    updates: u64,
    /// The target tag revision this client got (None: not known yet).
    tags: Option<u64>,
}

/// The body's statescript on this client (observers.py Watch).
struct Watch {
    stream: BodyStream<ProjectedSnapshot>,
    sent: Option<Arc<ObserverActivity>>,
    next_lazy: u32,
    /// The newest chunk not sent yet: a newer delta replaces it.
    unsent: Option<u32>,
}

impl Watch {
    fn new(entity: u32, arrived: bool, last: u32) -> Self {
        let mut stream = BodyStream::after(entity, last);
        if arrived {
            stream.create_arrived();
        }
        Self {
            stream,
            sent: None,
            next_lazy: 0,
            unsent: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Others {
    card_sent: bool,
    card_again: Option<u32>,
    shown: BTreeMap<u32, Shown>,
    /// Controller entities whose destroy has not arrived, by its serial.
    destroyed: HashMap<u32, u64>,
    seen: HashMap<u32, Seen>,
    serial: u64,
    /// This tick's movement records of the other bodies.
    movements: Vec<EntityUpdate>,
    /// The other players' projectiles this client is shown, in the order
    /// they were fired.
    observed: Vec<Observed>,
    /// Projectile entities whose destroy has not arrived, by its serial.
    observed_destroys: HashMap<u32, u64>,
}

/// One projectile of another player's body on this client.
struct Observed {
    serial: u64,
    body: BodyId,
    token: ProjectileToken,
    projectile: ObservedProjectile,
}

impl Others {
    pub(crate) fn movements(&self) -> &[EntityUpdate] {
        &self.movements
    }

    /// Adopt a standalone actor after its old delivery has been invalidated.
    /// `arrived` means its create was acknowledged: no duplicate create is
    /// queued, and its observer stream may start immediately, after `last`,
    /// the actor's last chunk on this client. Otherwise
    /// [`Self::ensure_body`] queues a fresh body create on the next view.
    /// Call once per transfer; health and tags are sent from that view,
    /// since the standalone actor's component revisions are not known here.
    pub(crate) fn adopt_body(&mut self, owner: u32, id: BodyId, arrived: bool, last: u32) {
        self.seen.insert(
            id.entity,
            Seen {
                id,
                owner,
                lifetime: Lifetime::Live,
                create_queued: arrived,
                sent: arrived,
                arrived,
                watch: Some(Watch::new(id.entity, arrived, last)),
                health: None,
                filter: 0,
                updates: 0,
                tags: None,
            },
        );
    }

    /// Whether this client may still reference a body under this entity
    /// (server.py `body_id_available`): until 30 s after its destroy arrived.
    pub(crate) fn retains(&self, entity: u32, now: Duration) -> bool {
        self.seen
            .get(&entity)
            .is_some_and(|seen| match seen.lifetime {
                Lifetime::ReusableAt(at) => now < at,
                Lifetime::Live | Lifetime::Retiring => true,
            })
    }

    pub(crate) fn retained(&self, owner: u32, now: Duration) -> impl Iterator<Item = u32> + '_ {
        self.seen
            .values()
            .filter(move |seen| seen.owner == owner && self.retains(seen.id.entity, now))
            .map(|seen| seen.id.entity)
    }

    pub(crate) fn current(&self, delivery: OtherDelivery, entity: u32) -> bool {
        let shown = |serial| {
            self.shown
                .get(&entity)
                .is_some_and(|shown| shown.serial == serial)
        };
        let seen = |id: BodyId, lifetime| {
            self.seen
                .get(&id.entity)
                .is_some_and(|seen| seen.id == id && seen.lifetime == lifetime)
        };
        match delivery {
            OtherDelivery::Controller { serial } | OtherDelivery::Entry { serial, .. } => {
                shown(serial)
            }
            OtherDelivery::ControllerDestroy { serial } => {
                self.destroyed.get(&entity) == Some(&serial)
            }
            OtherDelivery::Possession { serial, held } => self
                .shown
                .get(&entity)
                .is_some_and(|shown| shown.serial == serial && shown.possession == Some(held)),
            OtherDelivery::Body(id) => seen(id, Lifetime::Live),
            OtherDelivery::BodyDestroy(id) => seen(id, Lifetime::Retiring),
            OtherDelivery::Script { body, last } => {
                seen(body, Lifetime::Live)
                    && self.seen[&body.entity]
                        .watch
                        .as_ref()
                        .is_some_and(|watch| watch.stream.queued(last))
            }
            OtherDelivery::Health { body, revision } => {
                seen(body, Lifetime::Live) && self.seen[&body.entity].updates == revision
            }
            OtherDelivery::Tags { body, revision } => {
                seen(body, Lifetime::Live) && self.seen[&body.entity].tags == Some(revision)
            }
            OtherDelivery::SeenCreate { serial } => self
                .observed(serial)
                .is_some_and(|observed| observed.projectile.creation_current(entity)),
            OtherDelivery::SeenLaunch { serial } => self.observed(serial).is_some_and(|observed| {
                seen(observed.body, Lifetime::Live) && observed.projectile.launch_current()
            }),
            OtherDelivery::SeenDestroy { serial } => {
                self.observed_destroys.get(&entity) == Some(&serial)
            }
            OtherDelivery::SeenFrame { serial, frame, .. } => self
                .observed(serial)
                .is_some_and(|observed| observed.projectile.frame_current(entity, frame)),
        }
    }

    fn observed(&self, serial: u64) -> Option<&Observed> {
        self.observed
            .iter()
            .find(|observed| observed.serial == serial)
    }

    fn observed_mut(&mut self, serial: u64) -> Option<&mut Observed> {
        self.observed
            .iter_mut()
            .find(|observed| observed.serial == serial)
    }

    /// A body's statescript chunk goes once its create arrived.
    pub(crate) fn ready(&self, delivery: OtherDelivery) -> bool {
        match delivery {
            OtherDelivery::Script { body, last } => self
                .watch(body)
                .is_some_and(|watch| watch.stream.ready_to_send(last)),
            _ => true,
        }
    }

    /// The record went out in a sent datagram (match.py `sent_updates`).
    pub(crate) fn sent(&mut self, delivery: OtherDelivery) {
        match delivery {
            OtherDelivery::Body(id) => {
                if let Some(seen) = self.seen.get_mut(&id.entity).filter(|seen| seen.id == id) {
                    seen.sent = true;
                }
            }
            OtherDelivery::Script { body, last } => {
                if let Some(watch) = self.watch_mut(body) {
                    watch.stream.sent(last);
                    if watch.unsent == Some(last) {
                        watch.unsent = None;
                    }
                }
            }
            _ => {}
        }
    }

    /// Apply a current record's transport outcome. Returns whether to send it
    /// again.
    pub(crate) fn delivered(
        &mut self,
        delivery: OtherDelivery,
        entity: u32,
        arrived: bool,
        now: Duration,
    ) -> bool {
        if let OtherDelivery::Script { body, last } = delivery {
            let Some(watch) = self.watch_mut(body) else {
                return false;
            };
            return if arrived {
                watch.stream.arrived(last);
                false
            } else {
                watch.stream.lost(last).retry
            };
        }
        if !arrived {
            return true;
        }
        match delivery {
            OtherDelivery::Controller { .. } => {
                if let Some(shown) = self.shown.get_mut(&entity) {
                    shown.create_acked = true;
                }
            }
            OtherDelivery::ControllerDestroy { .. } => {
                self.destroyed.remove(&entity);
            }
            OtherDelivery::Entry { last, .. } => {
                if let Some(shown) = self.shown.get_mut(&entity) {
                    shown.entry.arrived(last);
                }
            }
            OtherDelivery::Possession { serial, held } => {
                if let Some(shown) = self
                    .shown
                    .get_mut(&entity)
                    .filter(|shown| shown.serial == serial)
                {
                    shown.confirmed = Some(held.body);
                }
            }
            OtherDelivery::Script { .. }
            | OtherDelivery::Health { .. }
            | OtherDelivery::Tags { .. } => {}
            OtherDelivery::SeenCreate { serial } => {
                if let Some(observed) = self.observed_mut(serial) {
                    observed.projectile.creation_arrived(entity);
                }
            }
            OtherDelivery::SeenLaunch { serial } => {
                if let Some(observed) = self.observed_mut(serial) {
                    observed.projectile.launch_arrived();
                }
            }
            OtherDelivery::SeenDestroy { .. } => {
                self.observed_destroys.remove(&entity);
            }
            OtherDelivery::SeenFrame { serial, last, .. } => {
                if let Some(observed) = self.observed_mut(serial) {
                    observed.projectile.frame_arrived(entity, last);
                }
            }
            OtherDelivery::Body(id) => {
                if let Some(seen) = self.seen.get_mut(&id.entity) {
                    seen.arrived = true;
                    if let Some(watch) = &mut seen.watch {
                        watch.stream.create_arrived();
                    }
                }
            }
            OtherDelivery::BodyDestroy(id) => {
                if let Some(seen) = self.seen.get_mut(&id.entity) {
                    seen.lifetime = Lifetime::ReusableAt(now.saturating_add(BODY_REUSE_DELAY));
                }
            }
        }
        false
    }

    /// Whether this client takes the body's statescript frames: its create
    /// arrived. Only then does the match project the body for observers.
    pub(crate) fn observes(&self, body: BodyId) -> bool {
        self.seen
            .get(&body.entity)
            .is_some_and(|seen| seen.id == body && seen.arrived && seen.watch.is_some())
    }

    fn watch(&self, body: BodyId) -> Option<&Watch> {
        self.seen
            .get(&body.entity)
            .filter(|seen| seen.id == body && seen.lifetime == Lifetime::Live)?
            .watch
            .as_ref()
    }

    fn watch_mut(&mut self, body: BodyId) -> Option<&mut Watch> {
        self.seen
            .get_mut(&body.entity)
            .filter(|seen| seen.id == body && seen.lifetime == Lifetime::Live)?
            .watch
            .as_mut()
    }

    /// The body's statescript on this client once it acknowledged the
    /// stream's first frame (observers.py `projectile_stream` for a
    /// player's body: `acknowledged_stream`): the source its projectiles'
    /// launches need.
    fn projectile_stream(&self, body: BodyId) -> Option<&BodyStream<ProjectedSnapshot>> {
        let seen = self
            .seen
            .get(&body.entity)
            .filter(|seen| seen.id == body && seen.lifetime == Lifetime::Live && seen.sent)?;
        let stream = &seen.watch.as_ref()?.stream;
        stream.base().is_some().then_some(stream)
    }

    /// projectiles.py `_show_others` for this client: when it has the
    /// shooter's statescript, the supplied canonical entities are created
    /// under the map, then one launch naming the complete ordered list
    /// follows in the shooter's channel 2.
    /// Delivery ends by the shot's bound and DELIVERY_GRACE.
    pub(crate) fn show_projectile(
        &mut self,
        fired: &FiredProjectile,
        tick: u32,
    ) -> Vec<(EntityUpdate, OtherDelivery)> {
        let Some(stream) = self.projectile_stream(fired.body) else {
            return Vec::new(); // the client has no statescript stream for this body
        };
        let has_base = stream.base().is_some();
        let deadline = tick
            .saturating_add(fired.bound)
            .saturating_add(DELIVERY_GRACE);
        let Ok(mut projectile) = ObservedProjectile::new(
            fired.body.entity,
            fired.entities.clone(),
            fired.definition,
            &fired.shot,
            fired.volleys,
            fired.origin.map(|value| value as f32),
            fired.direction,
            tick,
            deadline,
        ) else {
            return Vec::new();
        };
        let serial = self.next_serial();
        let create = projectile.open(has_base);
        self.observed.push(Observed {
            serial,
            body: fired.body,
            token: fired.token,
            projectile,
        });
        create
            .into_iter()
            .filter_map(|out| match out {
                ObservedOut::Create(update) => Some((update, OtherDelivery::SeenCreate { serial })),
                _ => None,
            })
            .collect()
    }

    /// The shooter's shot ended (projectiles.py `_end`:
    /// `_ObservedProjectile.finish`).
    pub(crate) fn finish_projectile(
        &mut self,
        key: ProjectileActorKey,
        tick: u32,
        explode: bool,
        drain: bool,
    ) {
        for observed in self
            .observed
            .iter_mut()
            .filter(|observed| (observed.body, observed.token) == key.shot)
        {
            observed.projectile.finish(key.index, tick, explode, drain);
        }
    }

    /// Another player's server projectile ended (projectiles.rs
    /// `ServerCopies`): its copy plays the explosion where the server's
    /// flight exploded (`ObservedProjectile::finish_at`).
    pub(crate) fn finish_server_projectile(
        &mut self,
        key: ProjectileActorKey,
        tick: u32,
        exploded: Option<[f32; 3]>,
        drain: bool,
    ) {
        for observed in self
            .observed
            .iter_mut()
            .filter(|observed| (observed.body, observed.token) == key.shot)
        {
            observed
                .projectile
                .finish_at(key.index, tick, exploded, drain);
        }
    }

    /// The server's latest frame of the graphs of another player's server
    /// projectile ([`crate::spawned`]): its copy sends it once its create
    /// arrived, and again as it changes.
    pub(crate) fn set_projectile_frame(&mut self, key: ProjectileActorKey, frame: &PlacedFrame) {
        for observed in self
            .observed
            .iter_mut()
            .filter(|observed| (observed.body, observed.token) == key.shot)
        {
            observed.projectile.set_frame(key.index, frame);
        }
    }

    /// `_ObservedProjectile.advance` for this client's projectiles, in the
    /// order they were fired: the create once the shooter's stream has a
    /// baseline, the launch once the create arrived and the acknowledged
    /// baseline holds the volley; the destroy (with the release after an
    /// explosion it launched) when the shot ended, its source went or its
    /// deadline passed.
    pub(crate) fn advance_projectiles(&mut self, tick: u32) -> Vec<(EntityUpdate, OtherDelivery)> {
        let mut records = Vec::new();
        let mut observed = mem::take(&mut self.observed);
        let mut done = HashSet::new();
        for item in &mut observed {
            let stream = self.projectile_stream(item.body);
            let base = stream
                .and_then(|stream| stream.base())
                .map(|(_, base)| base);
            let volley = base.is_some_and(|base| item.projectile.volley_arrived(base));
            let outs = item
                .projectile
                .advance(tick, stream.is_some(), base.is_some(), volley);
            let serial = item.serial;
            for out in outs {
                match out {
                    ObservedOut::Create(update) => {
                        records.push((update, OtherDelivery::SeenCreate { serial }));
                    }
                    ObservedOut::Launch(update) => {
                        records.push((update, OtherDelivery::SeenLaunch { serial }));
                    }
                    // Dropping the delivery below withdraws the queued launch
                    // (`cancel_entity_record`).
                    ObservedOut::CancelLaunch => {}
                    ObservedOut::Destroy(update) => {
                        self.observed_destroys.insert(update.entity, serial);
                        records.push((update, OtherDelivery::SeenDestroy { serial }));
                    }
                    ObservedOut::Done => {
                        done.insert(serial);
                    }
                }
            }
            if !done.contains(&serial) {
                match item.projectile.take_frames() {
                    Ok(frames) => {
                        for (update, last, frame) in frames {
                            records.push((
                                update,
                                OtherDelivery::SeenFrame {
                                    serial,
                                    last,
                                    frame,
                                },
                            ));
                        }
                    }
                    Err(error) => eprintln!("server projectile frames failed ({error})"),
                }
            }
        }
        observed.retain(|item| !done.contains(&item.serial));
        self.observed = observed;
        records
    }

    fn next_serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    /// Whether this client may name another player's body in a combat
    /// notice (server.py `combat_identity_ready`: once the player's
    /// possession of it arrived). None for an entity that is not another
    /// player's body.
    pub(crate) fn possession_confirmed(&self, entity: u32) -> Option<bool> {
        self.seen
            .get(&entity)
            .and_then(|seen| self.shown.get(&seen.owner))
            .map(|shown| shown.confirmed.is_some_and(|body| body.entity == entity))
    }

    fn identity_ready(&self, entity: u32, readiness: &ViewerReadiness<'_>) -> bool {
        self.possession_confirmed(entity)
            .unwrap_or_else(|| readiness.ready(entity))
    }

    /// Bring the client of `room[viewer]` up to date for this tick, in the
    /// order of match.py `update`: what the players did since the last tick
    /// (switches and leaves), the bodies' statescript, the cards and
    /// controller entities, then the bodies and their health.
    pub(crate) fn show(
        &mut self,
        context: &ShowContext<'_>,
        room: &[PlayerView<'_>],
        viewer: usize,
        readiness: &ViewerReadiness<'_>,
    ) -> io::Result<ShowOutput> {
        let mut output = ShowOutput::default();
        self.movements.clear();
        let me = &room[viewer];
        let Some(entered) = me.entered else {
            return Ok(output);
        };
        let others = || {
            room.iter()
                .enumerate()
                .filter(move |&(slot, _)| slot != viewer)
                .map(|(_, other)| other)
        };
        for other in others() {
            self.departed(other, &mut output);
        }
        for body in others().flat_map(PlayerView::live_bodies) {
            self.observe(context, body, readiness, &mut output);
        }
        if !self.card_sent {
            self.card_sent = true;
            self.card_again = Some(context.tick.saturating_add(CARD_AGAIN_TICKS));
            output.cards.push(card_message(card_record(me.card)));
        } else if self.card_again.is_some_and(|again| context.tick >= again) {
            self.card_again = None;
            output.cards.push(card_message(card_record(me.card)));
        }
        let mut cards = 0;
        for other in others() {
            self.show_player(context, me, entered, other, &mut cards, &mut output)?;
        }
        for other in others() {
            for body in other.live_bodies() {
                self.ensure_body(context, other, body, &mut output)?;
            }
        }
        for other in others() {
            for body in other.live_bodies() {
                self.send_health(context, body, &mut output)?;
                self.send_tags(body, &mut output);
            }
        }
        let seen = &self.seen;
        self.movements.extend(
            others()
                .flat_map(PlayerView::live_bodies)
                .filter_map(|body| {
                    let seen = seen.get(&body.id.entity)?;
                    (seen.id == body.id && seen.lifetime == Lifetime::Live && seen.sent).then(
                        || EntityUpdate {
                            entity: body.id.entity,
                            movement: Some(remote_movement(
                                body.record,
                                context.tick,
                                body.gravity,
                            )),
                            ..EntityUpdate::default()
                        },
                    )
                }),
        );
        Ok(output)
    }

    /// A player who left: "left the game" (notices.py `left`; not for a
    /// dummy bot); and bodies he no longer keeps live go
    /// (match.py `destroy_for_others`).
    fn departed(&mut self, other: &PlayerView<'_>, output: &mut ShowOutput) {
        if other.entered.is_none() && !other.dummy {
            if let Some(shown) = self.shown.get(&other.entity) {
                output.cards.push(left_message(shown.card.clone()));
            }
        }
        let mut retired: Vec<_> = self
            .seen
            .values_mut()
            .filter(|seen| {
                seen.owner == other.entity
                    && seen.lifetime == Lifetime::Live
                    && !other.live_bodies().any(|body| body.id == seen.id)
            })
            .map(|seen| {
                seen.lifetime = Lifetime::Retiring;
                if let Some(watch) = &mut seen.watch {
                    watch.stream.retire();
                }
                seen.watch = None;
                seen.id
            })
            .collect();
        retired.sort_unstable_by_key(|id| id.entity);
        for id in retired {
            if let Some(shown) = self.shown.get_mut(&other.entity) {
                if shown
                    .possession
                    .is_some_and(|held| held.body == id || held.bodies.primary() == Some(id.entity))
                {
                    shown.possession = None;
                }
            }
            output.records.push((
                EntityUpdate {
                    entity: id.entity,
                    operation: Some(Operation::Destroy),
                    ..EntityUpdate::default()
                },
                OtherDelivery::BodyDestroy(id),
            ));
        }
    }

    /// The H=0 statescript frames of another player's body (observers.py
    /// `Observers._frames`): a full frame once its create arrived, then a
    /// delta from what this client acknowledged, at once when the activity
    /// changed, else at most every LAZY_TICKS.
    fn observe(
        &mut self,
        context: &ShowContext<'_>,
        remote: &RemoteBody<'_>,
        readiness: &ViewerReadiness<'_>,
        output: &mut ShowOutput,
    ) {
        let Some(script) = remote.script.as_ref() else {
            return;
        };
        let body = remote.id;
        // A dead body's kill feed pulse waits for what this client can show
        // (observers.py `_frames`: `kill_feed_snapshot`, combat.py
        // `kill_feed_allowed`).
        let kill_feed = remote.death.map(|death| {
            readiness.mode_ready
                && kill_feed_fresh(context.tick, death.tick)
                && self.identity_ready(body.entity, readiness)
                && self.identity_ready(death.killer, readiness)
        });
        let Some(seen) = self
            .seen
            .get_mut(&body.entity)
            .filter(|seen| seen.id == body && seen.lifetime == Lifetime::Live && seen.arrived)
        else {
            return;
        };
        let Some(watch) = &mut seen.watch else {
            return;
        };
        let tick = context.tick;
        let chunk = if watch.stream.latest_data() == 0 {
            let Some(projected) = script.projected() else {
                return;
            };
            watch.stream.watch_from(readiness.watched_from_ms);
            // A body that died before its first frame: its pulse waits as
            // in a delta.
            let projected = match kill_feed {
                Some(allowed) => Cow::Owned(projected.clone().gate_kill_feed(
                    script.encoder.graphs(),
                    &watch.stream,
                    allowed,
                )),
                None => Cow::Borrowed(projected),
            };
            script
                .encoder
                .queue_full(&mut watch.stream, &projected)
                .map(Some)
        } else {
            let Some((_, base)) = watch.stream.base() else {
                return; // the full frame is still on its way
            };
            if script
                .activity
                .as_ref()
                .is_some_and(|activity| watch.sent.as_ref() == Some(activity))
                && tick < watch.next_lazy
            {
                return;
            }
            let mut kept = script.kept.projection.borrow_mut();
            let next = match script.encoder.project_cached(
                script.snapshot,
                View::Observer,
                Some(base),
                &mut kept,
            ) {
                // A script that can't be projected sends no frames.
                Err(_) if script.projected().is_none() => return,
                next => next,
            };
            next.map(|next| match kill_feed {
                Some(allowed) => Cow::Owned(next.clone().gate_kill_feed(
                    script.encoder.graphs(),
                    &watch.stream,
                    allowed,
                )),
                None => Cow::Borrowed(next),
            })
            .and_then(|next| {
                script.encoder.queue_delta(
                    &mut watch.stream,
                    &next,
                    DeltaKind::Observer { resend: false },
                    script.frame_ms,
                )
            })
        };
        match chunk {
            Ok(Some(chunk)) => {
                // Each delta goes from what this client acknowledged, so a
                // newer one covers one that hasn't gone yet, which goes no
                // more (as the mode entity's, `mode_view.rs`). A client
                // whose datagrams can't carry every body's delta each tick
                // (a match behind its ticks) kept them all queued, and each
                // tick's delta compared against every one.
                if let Some(old) = watch.unsent.replace(chunk.last) {
                    watch.stream.discard_unsent(old);
                }
                watch.sent = script.activity.clone();
                watch.next_lazy = tick.saturating_add(LAZY_TICKS);
                output.records.push((
                    chunk.update,
                    OtherDelivery::Script {
                        body,
                        last: chunk.last,
                    },
                ));
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!(
                    "body {:08X}'s frames for another client failed ({error})",
                    body.entity
                );
                watch.stream.retire();
                seen.watch = None;
            }
        }
    }

    /// match.py `_show_players` for one other player: his card and entity,
    /// a frame with his team list entry and pick after the entity arrived,
    /// sent again when the pick changes, and his possession. A player who
    /// left goes.
    fn show_player(
        &mut self,
        context: &ShowContext<'_>,
        me: &PlayerView<'_>,
        entered: u32,
        other: &PlayerView<'_>,
        cards: &mut usize,
        output: &mut ShowOutput,
    ) -> io::Result<()> {
        let Some(other_entered) = other.entered else {
            if let Some(shown) = self.shown.remove(&other.entity) {
                self.destroyed.insert(other.entity, shown.serial);
                output.records.push((
                    EntityUpdate {
                        entity: other.entity,
                        operation: Some(Operation::Destroy),
                        ..EntityUpdate::default()
                    },
                    OtherDelivery::ControllerDestroy {
                        serial: shown.serial,
                    },
                ));
            }
            return Ok(());
        };
        if !self.shown.contains_key(&other.entity) {
            if *cards == NEW_PLAYERS_PER_TICK {
                return Ok(());
            }
            *cards += 1;
            let create = player_create(
                context.map,
                &PlayerAppearance {
                    entity: other.entity,
                    slot: other.slot,
                    team: other.team,
                    spawn: 0,
                    room: lucy_content::maps::SpawnChoice::First,
                    card: other.card,
                },
                None,
                None,
            )?;
            let serial = self.next_serial();
            let card = card_record(other.card);
            // "Joined the game" for a player who came into the world after
            // this one (notices.py `card`), not for a dummy bot.
            output
                .cards
                .push(if other_entered > entered && !other.dummy {
                    joined_message(card.clone())
                } else {
                    card_message(card.clone())
                });
            self.destroyed.remove(&other.entity);
            self.shown.insert(
                other.entity,
                Shown {
                    serial,
                    card,
                    create_acked: false,
                    entry: Stream::new(other.entity),
                    pick: None,
                    card_again: Some(context.tick.saturating_add(CARD_AGAIN_TICKS)),
                    possession: None,
                    confirmed: None,
                    switch: other.switch.map(|switch| switch.serial),
                },
            );
            output
                .records
                .push((create, OtherDelivery::Controller { serial }));
            return Ok(());
        }
        let shown = self.shown.get_mut(&other.entity).expect("shown player");
        if shown
            .card_again
            .is_some_and(|again| context.tick >= again && *cards < NEW_PLAYERS_PER_TICK)
        {
            *cards += 1;
            shown.card_again = None;
            output.cards.push(card_message(shown.card.clone()));
        }
        let pick = other
            .selected_hero
            .or_else(|| other.body.as_ref().map(|body| body.hero.guid));
        if shown.create_acked && (shown.entry.latest_data() == 0 || shown.pick != Some(pick)) {
            let payload = (context.entry)(pick).map_err(invalid)?;
            let chunk = shown.entry.full(&payload).map_err(invalid)?;
            shown.pick = Some(pick);
            output.records.push((
                chunk.update,
                OtherDelivery::Entry {
                    serial: shown.serial,
                    last: chunk.last,
                },
            ));
        }
        if let Some(switch) = other.switch {
            if shown.switch != Some(switch.serial) {
                shown.switch = Some(switch.serial);
                // notices.py `hero_switched`: teammates whose clients have his
                // entity, once their own controller went out.
                if context.switch_notices
                    && !context.map.free_for_all
                    && me.team == other.team
                    && me.presented
                {
                    output.switches.push(switch);
                }
            }
        }
        // match.py `_show_possession`: once this client has his entity and
        // body, and again after a switch.
        let Some(body) = other.body.as_ref() else {
            return Ok(());
        };
        if !shown.create_acked
            || !self.seen.get(&body.id.entity).is_some_and(|seen| {
                seen.id == body.id && seen.lifetime == Lifetime::Live && seen.arrived
            })
            || other
                .bodies
                .primary()
                .filter(|&entity| entity != body.id.entity)
                .is_some_and(|entity| {
                    !other.live_bodies().any(|remote| {
                        remote.id.entity == entity
                            && self.seen.get(&entity).is_some_and(|seen| {
                                seen.id == remote.id
                                    && seen.owner == other.entity
                                    && seen.lifetime == Lifetime::Live
                                    && seen.arrived
                            })
                    })
                })
        {
            return Ok(());
        }
        let hero = other.selected_hero.unwrap_or(body.hero.guid);
        let held = Held {
            body: body.id,
            bodies: other.bodies,
            hero,
            skin: body.skin.guid,
        };
        if shown.possession == Some(held) {
            return Ok(());
        }
        let pointers_only = shown
            .possession
            .is_some_and(|previous| previous.hero == held.hero && previous.skin == held.skin);
        shown.possession = Some(held);
        let possession = Possession {
            bodies: other.bodies,
            hero,
            skin: (body.skin.guid != 0).then_some(body.skin.guid),
            wheel: other.card.wheel.get(&hero).copied(),
        };
        let components = if pointers_only {
            vec![possession.body_component()]
        } else {
            possession.components()
        };
        output.records.push((
            EntityUpdate {
                entity: other.entity,
                operation: Some(Operation::Update(components)),
                ..EntityUpdate::default()
            },
            OtherDelivery::Possession {
                serial: shown.serial,
                held,
            },
        ));
        Ok(())
    }

    /// match.py `ensure_remote_body`: each live body's create, once, with
    /// the target tags its states hold now (later ones follow as updates:
    /// [`Self::send_tags`]). It carries the body's movement state at frame
    /// 0; movement records move it from the next frame on.
    fn ensure_body(
        &mut self,
        context: &ShowContext<'_>,
        other: &PlayerView<'_>,
        body: &RemoteBody<'_>,
        output: &mut ShowOutput,
    ) -> io::Result<()> {
        if let Some(seen) = self.seen.get(&body.id.entity) {
            // An entity the client may still hold under an older lifetime
            // waits; the match picks body ids no client retains.
            if (seen.id == body.id && seen.create_queued)
                || (seen.id != body.id
                    && matches!(seen.lifetime, Lifetime::Live | Lifetime::Retiring))
            {
                return Ok(());
            }
        }
        let create = body_create(
            BodyCreate {
                entity: body.id.entity,
                definition: body.definition,
                hero: body.hero,
                birth: body.birth,
                hero_resource: body.hero_resource,
                filter: body.filter,
                position: body.pose.position,
                yaw: body.pose.yaw,
                skin: body.skin,
                health: body.vitals.map(Vitals::component),
                tags: body.tags.map(|(_, tags)| tags.clone()),
            },
            BodyView::Observer {
                pose: body.pose,
                gravity: body.gravity,
            },
            context.pools,
        );
        self.seen.insert(
            body.id.entity,
            Seen {
                id: body.id,
                owner: other.entity,
                lifetime: Lifetime::Live,
                create_queued: true,
                sent: false,
                arrived: false,
                health: Some(body.health),
                filter: body.filter,
                updates: 0,
                tags: Some(body.tags.map_or(0, |(revision, _)| revision)),
                watch: Some(Watch::new(body.id.entity, false, 0)),
            },
        );
        output.records.push((create, OtherDelivery::Body(body.id)));
        Ok(())
    }

    /// combat.py `_send_health`: the body's pools and filter word when
    /// either changed since what this client has, once its create arrived.
    /// The word says that it is dead or that attacks pass it (`scene`
    /// module notes); the client applies it on arrival.
    fn send_health(
        &mut self,
        context: &ShowContext<'_>,
        body: &RemoteBody<'_>,
        output: &mut ShowOutput,
    ) -> io::Result<()> {
        let Some(seen) = self
            .seen
            .get_mut(&body.id.entity)
            .filter(|seen| seen.id == body.id && seen.lifetime == Lifetime::Live && seen.arrived)
        else {
            return Ok(());
        };
        if seen.health == Some(body.health) && seen.filter == body.filter {
            return Ok(());
        }
        let health = body.vitals.map_or_else(
            || {
                context
                    .pools
                    .body_pools(body.hero.guid)
                    .vitals()
                    .component()
            },
            Vitals::component,
        );
        let components = vec![health, filter_component(body.filter)];
        seen.health = Some(body.health);
        seen.filter = body.filter;
        seen.updates += 1;
        output.records.push((
            EntityUpdate {
                entity: body.id.entity,
                operation: Some(Operation::Update(components)),
                ..EntityUpdate::default()
            },
            OtherDelivery::Health {
                body: body.id,
                revision: seen.updates,
            },
        ));
        Ok(())
    }

    /// The body's target tags when they changed since what this client has,
    /// once its create arrived (an ally's `0D24` reads them, and the body's
    /// own client its own: ALLIED HEALTH BARS).
    fn send_tags(&mut self, body: &RemoteBody<'_>, output: &mut ShowOutput) {
        let Some((revision, tags)) = body.tags else {
            return;
        };
        let Some(seen) = self
            .seen
            .get_mut(&body.id.entity)
            .filter(|seen| seen.id == body.id && seen.lifetime == Lifetime::Live && seen.arrived)
        else {
            return;
        };
        if seen.tags == Some(revision) {
            return;
        }
        seen.tags = Some(revision);
        output.records.push((
            EntityUpdate {
                entity: body.id.entity,
                operation: Some(Operation::Update(vec![tags.clone()])),
                ..EntityUpdate::default()
            },
            OtherDelivery::Tags {
                body: body.id,
                revision,
            },
        ));
    }

    /// Everything this client had of the others is gone with its world.
    pub(crate) fn clear(&mut self) {
        let serial = self.serial;
        *self = Self {
            serial,
            ..Self::default()
        };
    }

    /// Take the bookkeeping out while the room's views borrow the peers.
    pub(crate) fn take(&mut self) -> Self {
        mem::take(self)
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_content::heroes::SOLDIER;
    use lucy_wire::{entity::NO_INPUT, jam::codec::Value};

    const VIEWER: u32 = 0xa000_0100;
    const OTHER: u32 = 0xa000_0200;

    #[test]
    fn primary_pointer_changes_wait_for_creation_and_replace_the_cached_possession() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1000,
            switch_notices: true,
        };
        let soldier = hero();
        let (mine, theirs) = (card("viewer#1"), card("other#2"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            view(OTHER, 1, &theirs, Some(1000)),
        ];
        let pilot = body(&soldier, 1, 1);
        let pilot_id = pilot.id;
        let mut mech = body(&soldier, 2, 2);
        mech.id.entity = 0x1000_0123;
        let mech_id = mech.id;
        room[1].body = Some(mech);
        room[1].retained.push(pilot);
        room[1].bodies = BodyPossession::new(Some(mech_id.entity), Some(pilot_id.entity));
        let mut others = Others::default();
        let ready = ViewerReadiness::default();
        let initial = others.show(&context, &room, 0, &ready).unwrap();
        for (update, delivery) in &initial.records {
            if *delivery != OtherDelivery::Body(pilot_id) {
                others.sent(*delivery);
                others.delivered(*delivery, update.entity, true, Duration::ZERO);
            }
        }
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(summary(&output), [(OTHER, "entry")]);
        arrive(&mut others, &output);
        others.sent(OtherDelivery::Body(pilot_id));
        others.delivered(
            OtherDelivery::Body(pilot_id),
            pilot_id.entity,
            true,
            Duration::ZERO,
        );
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(summary(&output), [(OTHER, "possession")]);
        let previous = output.records[0].1;
        assert_eq!(
            output.records[0].0.operation,
            Some(Operation::Update(
                Possession {
                    bodies: room[1].bodies,
                    hero: soldier.guid,
                    skin: None,
                    wheel: None,
                }
                .components()
            ))
        );
        assert!(output.switches.is_empty());
        arrive(&mut others, &output);

        // Only D8 changes. D0, the selected hero, and both live bodies stay.
        room[1].bodies = BodyPossession::same(Some(mech_id.entity));
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(summary(&output), [(OTHER, "possession")]);
        let replacement = output.records[0].1;
        assert!(!others.current(previous, OTHER));
        assert!(others.current(replacement, OTHER));
        let OtherDelivery::Possession { held, .. } = replacement else {
            panic!("new possession");
        };
        assert_eq!(held.body, mech_id);
        assert_eq!(held.bodies, room[1].bodies);
        assert_eq!(
            output.records[0].0.operation,
            Some(Operation::Update(vec![
                Possession {
                    bodies: room[1].bodies,
                    hero: soldier.guid,
                    skin: None,
                    wheel: None,
                }
                .body_component()
            ]))
        );
        assert!(output.switches.is_empty());
        assert_eq!(others.movements().len(), 2);
        assert!(others.observes(pilot_id));
        arrive(&mut others, &output);
        assert!(
            others
                .show(&context, &room, 0, &ready)
                .unwrap()
                .records
                .is_empty()
        );
    }

    #[test]
    fn retained_and_current_bodies_each_keep_their_projection_and_lifetime() {
        use crate::{body_script::fixture_body_factory, replication::OwnerBodyRuntime};

        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let mut context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1000,
            switch_notices: false,
        };
        let soldier = hero();
        let (mine, theirs) = (card("viewer#1"), card("other#2"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            view(OTHER, 1, &theirs, Some(1000)),
        ];
        let (factory, spawn) = fixture_body_factory();
        let pilot_script = factory.start(spawn).unwrap();
        let (factory, spawn) = fixture_body_factory();
        let mech_script = factory.start(spawn).unwrap();
        let pilot_cache = ObserverCache::default();
        let mech_cache = ObserverCache::default();
        let vitals = Vitals::new(100.0, 0.0, 0.0);
        let damaged = Vitals::new(75.0, 0.0, 0.0);
        let tags = crate::scene::target_tags_component(&Default::default());
        let mut pilot = body(&soldier, 1, 1);
        pilot.filter |= 0x1_0000;
        let pilot_filter = pilot.filter;
        pilot.vitals = Some(&vitals);
        pilot.record.position = [1.0, 2.0, 3.0];
        let pilot_id = pilot.id;
        room[1].body = Some(pilot);
        room[1].bodies = BodyPossession::same(Some(pilot_id.entity));
        let ready = ViewerReadiness::default();
        let mut others = Others::default();
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert!(output.records.iter().any(|(update, delivery)| {
            *delivery == OtherDelivery::Body(pilot_id)
                && matches!(&update.operation, Some(Operation::Create(create))
                    if create.components.contains(&filter_component(pilot_filter)))
        }));
        arrive(&mut others, &output);

        // First project this script after the body becomes retained.
        let mut pilot = room[1].body.take().unwrap();
        pilot.script = Some(ObservedScript::new(
            pilot_script.encoder(),
            pilot_script.snapshot().unwrap(),
            || None,
            0,
            &pilot_cache,
        ));
        room[1].retained.push(pilot);
        let mut mech = body(&soldier, 2, 2);
        mech.definition = 0x0400_0000_0000_0407;
        mech.hero_resource = None;
        mech.filter |= 0x2_0000;
        let mech_filter = mech.filter;
        mech.record.position = [4.0, 5.0, 6.0];
        mech.vitals = Some(&vitals);
        mech.script = Some(ObservedScript::new(
            mech_script.encoder(),
            mech_script.snapshot().unwrap(),
            || None,
            0,
            &mech_cache,
        ));
        let mech_id = mech.id;
        let mech_definition = mech.definition;
        room[1].body = Some(mech);
        room[1].bodies = BodyPossession::new(Some(mech_id.entity), Some(pilot_id.entity));
        context.tick += 1;
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert!(output.records.iter().any(|(_, delivery)| matches!(
            delivery, OtherDelivery::Script { body, .. } if *body == pilot_id
        )));
        assert!(!output.records.iter().any(|(_, delivery)| matches!(
            delivery,
            OtherDelivery::BodyDestroy(_) | OtherDelivery::Possession { .. }
        )));
        let create = output
            .records
            .iter()
            .find_map(|(update, delivery)| {
                if *delivery == OtherDelivery::Body(mech_id) {
                    let Some(Operation::Create(create)) = &update.operation else {
                        panic!("body create");
                    };
                    Some(create)
                } else {
                    None
                }
            })
            .unwrap();
        assert_ne!(mech_definition, soldier.body);
        assert_eq!(create.definition, mech_definition);
        assert!(create.components.contains(&filter_component(mech_filter)));
        assert!(
            !create
                .components
                .iter()
                .any(|component| component.index == 123)
        );
        assert_eq!(others.movements().len(), 1);
        assert_eq!(others.movements()[0].entity, pilot_id.entity);
        arrive(&mut others, &output);

        let other = &mut room[1];
        for body in other.body.iter_mut().chain(&mut other.retained) {
            body.vitals = Some(&damaged);
            body.health = 1;
            body.tags = Some((1, &tags));
        }
        context.tick += 1;
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert!(output.records.iter().any(|(_, delivery)| matches!(
            delivery, OtherDelivery::Script { body, .. } if *body == mech_id
        )));
        for (id, filter) in [(pilot_id, pilot_filter), (mech_id, mech_filter)] {
            assert!(others.observes(id));
            assert!(output.records.iter().any(|(update, delivery)| {
                *delivery
                    == OtherDelivery::Health {
                        body: id,
                        revision: 1,
                    }
                    && matches!(&update.operation, Some(Operation::Update(components))
                        if components.contains(&filter_component(filter)))
            }));
            assert!(output.records.iter().any(|(_, delivery)| {
                *delivery
                    == OtherDelivery::Tags {
                        body: id,
                        revision: 1,
                    }
            }));
        }
        let possessions: Vec<_> = output
            .records
            .iter()
            .filter_map(|(_, delivery)| match delivery {
                OtherDelivery::Possession { held, .. } => Some(held.body),
                _ => None,
            })
            .collect();
        assert_eq!(possessions, [mech_id]);
        assert_eq!(
            others
                .movements()
                .iter()
                .map(|update| (update.entity, update.movement.unwrap().position))
                .collect::<Vec<_>>(),
            [
                (mech_id.entity, [4.0, 5.0, 6.0]),
                (pilot_id.entity, [1.0, 2.0, 3.0])
            ]
        );
        arrive(&mut others, &output);

        // Losing the current body still leaves the retained body alive.
        room[1].body = None;
        room[1].bodies = BodyPossession::new(None, Some(pilot_id.entity));
        context.tick += 1;
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(
            summary(&output),
            [(mech_id.entity, "body destroy"), (OTHER, "entry")]
        );
        assert!(others.observes(pilot_id));
        assert_eq!(others.movements().len(), 1);
        arrive(&mut others, &output);
        room[1].entered = None;
        context.tick += 1;
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(
            summary(&output),
            [(pilot_id.entity, "body destroy"), (OTHER, "destroy")]
        );
        assert!(others.movements().is_empty());
    }

    #[test]
    fn adopted_native_body_uses_explicit_owner_through_possession_and_retirement() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1000,
            switch_notices: false,
        };
        let soldier = hero();
        let (mine, theirs) = (card("viewer#1"), card("other#2"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            view(OTHER, 1, &theirs, Some(1000)),
        ];
        let mut others = Others::default();
        let ready = ViewerReadiness::default();
        let output = others.show(&context, &room, 0, &ready).unwrap();
        arrive(&mut others, &output);
        let mut native = body(&soldier, 1, 1);
        native.id.entity = 0x1000_0123;
        let id = native.id;
        room[1].body = Some(native);
        room[1].bodies = BodyPossession::same(Some(id.entity));
        others.adopt_body(OTHER, id, true, 3);
        assert!(others.observes(id));
        assert_eq!(
            others.retained(OTHER, Duration::ZERO).collect::<Vec<_>>(),
            [id.entity]
        );
        assert!(
            others
                .retained(id.entity & !0xff, Duration::ZERO)
                .next()
                .is_none()
        );
        assert_eq!(others.possession_confirmed(id.entity), Some(false));
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert!(
            !output
                .records
                .iter()
                .any(|(_, delivery)| matches!(delivery, OtherDelivery::Body(_)))
        );
        assert!(output.records.iter().any(|(_, delivery)| {
            // Its first update: 0 is what a create carried, and this client
            // had none of the body's.
            *delivery
                == OtherDelivery::Health {
                    body: id,
                    revision: 1,
                }
        }));
        assert_eq!(others.movements()[0].entity, id.entity);
        arrive(&mut others, &output);
        assert_eq!(others.possession_confirmed(id.entity), Some(true));

        room[1].entered = None;
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(
            summary(&output),
            [(id.entity, "body destroy"), (OTHER, "destroy")]
        );
        assert!(!others.current(OtherDelivery::Body(id), id.entity));
        assert!(others.current(OtherDelivery::BodyDestroy(id), id.entity));
        assert!(!others.observes(id));
        assert!(others.retains(id.entity, Duration::ZERO));
        arrive(&mut others, &output);
        assert_eq!(
            others
                .retained(OTHER, BODY_REUSE_DELAY - Duration::from_nanos(1))
                .collect::<Vec<_>>(),
            [id.entity]
        );
        assert!(others.retained(OTHER, BODY_REUSE_DELAY).next().is_none());
    }

    #[test]
    fn adopting_an_unacknowledged_actor_queues_exactly_one_body_create() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1000,
            switch_notices: false,
        };
        let soldier = hero();
        let (mine, theirs) = (card("viewer#1"), card("other#2"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            view(OTHER, 1, &theirs, Some(1000)),
        ];
        let mut native = body(&soldier, 1, 1);
        native.id.entity = 0x1000_0123;
        let id = native.id;
        room[1].body = Some(native);
        room[1].bodies = BodyPossession::same(Some(id.entity));
        let mut others = Others::default();
        others.adopt_body(OTHER, id, false, 0);
        assert!(!others.observes(id));
        let ready = ViewerReadiness::default();
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(summary(&output), [(OTHER, "create"), (id.entity, "body")]);
        assert!(others.movements().is_empty());
        let pending = others.show(&context, &room, 0, &ready).unwrap();
        assert!(pending.records.is_empty());
        arrive(&mut others, &output);
        assert!(others.observes(id));
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(summary(&output), [(OTHER, "entry"), (OTHER, "possession")]);
        assert_eq!(others.movements()[0].entity, id.entity);
    }

    #[test]
    fn selected_hero_stays_on_the_controller_when_its_physical_hero_differs() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let picked = std::cell::Cell::new(None);
        let entry = |hero| {
            picked.set(hero);
            Ok(BitWriter::new())
        };
        let context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1000,
            switch_notices: false,
        };
        let soldier = hero();
        let selected = 0x02e0_0000_0000_0007;
        let (mine, theirs) = (card("viewer#1"), card("other#2"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            view(OTHER, 1, &theirs, Some(1000)),
        ];
        room[1].selected_hero = Some(selected);
        room[1].body = Some(body(&soldier, 1, 1));
        room[1].bodies = BodyPossession::same(Some(OTHER | 1));
        let mut others = Others::default();
        let ready = ViewerReadiness::default();
        let output = others.show(&context, &room, 0, &ready).unwrap();
        let (_, create) = output
            .records
            .iter()
            .find_map(|(update, delivery)| {
                let OtherDelivery::Body(id) = delivery else {
                    return None;
                };
                let Some(Operation::Create(create)) = &update.operation else {
                    panic!("body create");
                };
                Some((id, create))
            })
            .unwrap();
        assert_eq!(
            create.components[2].fields,
            [Some(lucy_wire::entity::ComponentValue::Id(soldier.guid))]
        );
        arrive(&mut others, &output);
        let output = others.show(&context, &room, 0, &ready).unwrap();
        assert_eq!(picked.get(), Some(selected));
        let (update, held) = output
            .records
            .iter()
            .find_map(|(update, delivery)| match delivery {
                OtherDelivery::Possession { held, .. } => Some((update, held)),
                _ => None,
            })
            .unwrap();
        assert_eq!(held.hero, selected);
        assert_eq!(
            update.operation,
            Some(Operation::Update(
                Possession {
                    bodies: BodyPossession::same(Some(OTHER | 1)),
                    hero: selected,
                    skin: None,
                    wheel: None,
                }
                .components()
            ))
        );
    }

    fn hero() -> Hero {
        Hero {
            guid: SOLDIER,
            name: "Soldier: 76".into(),
            role: "Damage".into(),
            body: 0x0400_0000_0000_03cf,
        }
    }

    fn card(tag: &str) -> PlayerCard {
        PlayerCard {
            battle_tag: tag.into(),
            ..PlayerCard::default()
        }
    }

    fn view<'a>(
        entity: u32,
        slot: i8,
        card: &'a PlayerCard,
        entered: Option<u32>,
    ) -> PlayerView<'a> {
        PlayerView {
            entity,
            slot,
            team: 0,
            card,
            selected_hero: None,
            bodies: BodyPossession::default(),
            entered,
            dummy: false,
            presented: true,
            body: None,
            retained: Vec::new(),
            switch: None,
        }
    }

    fn body(hero: &Hero, suffix: u32, generation: u64) -> RemoteBody<'_> {
        RemoteBody {
            id: BodyId {
                entity: OTHER | suffix,
                generation,
            },
            definition: hero.body,
            birth: Birth::Spawn,
            hero_resource: Some(hero.guid),
            hero,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::Hero,
                crate::scene::team_bit(1).unwrap(),
                false,
            ),
            gravity: 1.75,
            skin: SkinTheme::default(),
            pose: Movement::default(),
            record: Movement::default(),
            vitals: None,
            health: 0,
            tags: None,
            death: None,
            script: None,
        }
    }

    fn summary(output: &ShowOutput) -> Vec<(u32, &'static str)> {
        output
            .records
            .iter()
            .map(|(update, delivery)| {
                let kind = match delivery {
                    OtherDelivery::Controller { .. } => "create",
                    OtherDelivery::ControllerDestroy { .. } => "destroy",
                    OtherDelivery::Entry { .. } => "entry",
                    OtherDelivery::Possession { .. } => "possession",
                    OtherDelivery::Body(_) => "body",
                    OtherDelivery::BodyDestroy(_) => "body destroy",
                    OtherDelivery::Script { .. } => "script",
                    OtherDelivery::Health { .. } => "health",
                    OtherDelivery::Tags { .. } => "tags",
                    OtherDelivery::SeenCreate { .. } => "projectile",
                    OtherDelivery::SeenLaunch { .. } => "launch",
                    OtherDelivery::SeenDestroy { .. } => "projectile destroy",
                    OtherDelivery::SeenFrame { .. } => "projectile frame",
                };
                (update.entity, kind)
            })
            .collect()
    }

    fn arrive(others: &mut Others, output: &ShowOutput) {
        for (update, delivery) in &output.records {
            assert!(others.current(*delivery, update.entity));
            others.sent(*delivery);
            others.delivered(*delivery, update.entity, true, Duration::ZERO);
        }
    }

    fn flag(message: &Message) -> bool {
        message.fields[&0x78] == Value::Bool(true)
    }

    #[test]
    fn another_player_comes_switches_and_leaves_in_match_order() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let mut context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1010,
            switch_notices: false,
        };
        let soldier = hero();
        let (mine, theirs) = (card("viewer#1"), card("other#2"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            view(OTHER, 1, &theirs, Some(1005)),
        ];
        room[1].body = Some(body(&soldier, 1, 1));
        room[1].bodies = BodyPossession::same(Some(OTHER | 1));
        let mut others = Others::default();
        let ready = ViewerReadiness::default();

        // The own card, the other's card ("joined": he came later), his
        // entity and his body; no movement before the body's create went out.
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        assert_eq!(output.cards.len(), 2);
        assert!(!flag(&output.cards[0]) && flag(&output.cards[1]));
        assert_eq!(summary(&output), [(OTHER, "create"), (OTHER | 1, "body")]);
        assert!(others.movements().is_empty());
        arrive(&mut others, &output);

        // Both arrived: his team list entry and his possession; a movement
        // record from now on.
        context.tick += 3;
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        assert!(output.cards.is_empty());
        assert_eq!(summary(&output), [(OTHER, "entry"), (OTHER, "possession")]);
        let [movement] = others.movements() else {
            panic!("one movement record");
        };
        assert_eq!(movement.entity, OTHER | 1);
        assert_eq!(movement.movement.unwrap().input_frame, Some(NO_INPUT));
        arrive(&mut others, &output);
        context.tick += 3;
        assert!(summary(&others.show(&context, &room, 0, &ready).unwrap()).is_empty());

        // A switch: the old body goes, the new one comes, and once it arrived
        // its possession and the new pick.
        room[1].body = Some(body(&soldier, 2, 2));
        room[1].bodies = BodyPossession::same(Some(OTHER | 2));
        context.tick += 3;
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        assert_eq!(
            summary(&output),
            [(OTHER | 1, "body destroy"), (OTHER | 2, "body")]
        );
        assert!(others.retains(OTHER | 1, Duration::ZERO));
        arrive(&mut others, &output);
        assert!(others.retains(OTHER | 1, Duration::ZERO));
        assert!(!others.retains(OTHER | 1, BODY_REUSE_DELAY));
        context.tick += 3;
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        assert_eq!(summary(&output), [(OTHER, "possession")]);
        arrive(&mut others, &output);

        // He leaves: "left the game", then his body and his entity go.
        room[1].entered = None;
        context.tick += 3;
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        let [left] = &output.cards[..] else {
            panic!("one left notice");
        };
        assert_eq!(left.fields[&0x79], Value::Bool(false));
        assert_eq!(
            summary(&output),
            [(OTHER | 2, "body destroy"), (OTHER, "destroy")]
        );
        assert!(others.movements().is_empty());
        arrive(&mut others, &output);
        context.tick += 3;
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        assert!(output.cards.is_empty() && output.records.is_empty());
    }

    /// A dummy bot (the Training Partner a console swaps) gets his card
    /// without "joined the game" when he comes after this client, and
    /// posts no "left the game" when the console takes him out; his entity
    /// still goes.
    #[test]
    fn a_dummy_bot_comes_and_goes_without_a_chat_line() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let mut context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1010,
            switch_notices: false,
        };
        let (mine, theirs) = (card("viewer#1"), card("Ana"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            PlayerView {
                dummy: true,
                ..view(OTHER, 1, &theirs, Some(1005))
            },
        ];
        let mut others = Others::default();
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        let [_, card] = &output.cards[..] else {
            panic!("the two cards");
        };
        assert!(!flag(card), "no joined line");
        arrive(&mut others, &output);

        room[1].entered = None;
        context.tick += 3;
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        assert!(output.cards.is_empty(), "no left line");
        assert_eq!(summary(&output), [(OTHER, "destroy")]);
    }

    /// Another player's filter word reaches this client when it changes, not
    /// with his next health change: his Wraith Form lets this client's shots
    /// pass at once and stops them at its end. A lost update never brings
    /// back an older word.
    #[test]
    fn a_body_s_status_reaches_the_others_without_a_health_change() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let mut context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1010,
            switch_notices: false,
        };
        let (mine, theirs) = (card("viewer#1"), card("Reaper"));
        let hero = hero();
        let vitals = Vitals::new(200.0, 0.0, 0.0);
        let room = |health, filter| {
            [
                view(VIEWER, 0, &mine, Some(1000)),
                PlayerView {
                    body: Some(RemoteBody {
                        vitals: Some(&vitals),
                        health,
                        filter,
                        ..body(&hero, 2, 1)
                    }),
                    ..view(OTHER, 1, &theirs, Some(1005))
                },
            ]
        };
        let plain = body(&hero, 2, 1).filter;
        let shielded = plain | crate::scene::SHIELDED;
        let mut others = Others::default();
        let mut step = |others: &mut Others, health, filter| {
            context.tick += 3;
            let mut output = others
                .show(
                    &context,
                    &room(health, filter),
                    0,
                    &ViewerReadiness::default(),
                )
                .unwrap();
            output
                .records
                .retain(|(_, delivery)| !matches!(delivery, OtherDelivery::Script { .. }));
            output
        };
        for _ in 0..4 {
            let output = step(&mut others, 1, plain);
            arrive(&mut others, &output);
        }
        assert!(step(&mut others, 1, plain).records.is_empty());
        let on = step(&mut others, 1, shielded);
        assert_eq!(summary(&on), [(OTHER | 2, "health")]);
        assert_eq!(
            on.records[0].0.operation,
            Some(Operation::Update(vec![
                vitals.component(),
                filter_component(shielded)
            ]))
        );
        assert!(step(&mut others, 1, shielded).records.is_empty());
        let off = step(&mut others, 1, plain);
        assert_eq!(
            off.records[0].0.operation,
            Some(Operation::Update(vec![
                vitals.component(),
                filter_component(plain)
            ]))
        );
        assert!(!others.current(on.records[0].1, OTHER | 2));
        assert!(others.current(off.records[0].1, OTHER | 2));
        // Pools and word together, in one update.
        let hurt = step(&mut others, 2, shielded);
        assert_eq!(summary(&hurt), [(OTHER | 2, "health")]);
        assert!(!others.current(off.records[0].1, OTHER | 2));
    }

    #[test]
    fn teammates_take_each_hero_switch_once() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1000,
            switch_notices: true,
        };
        let switch = |serial| Switch {
            kept: lucy_script::controller::HeroSwitch {
                old: 1,
                new: 2,
                player: OTHER,
            },
            serial,
        };
        let (mine, theirs) = (card("viewer#1"), card("other#2"));
        let mut room = [
            view(VIEWER, 0, &mine, Some(1000)),
            view(OTHER, 1, &theirs, Some(1000)),
        ];
        // A switch before this client had him is not shown.
        room[1].switch = Some(switch(1));
        let mut others = Others::default();
        let ready = ViewerReadiness::default();
        assert!(
            others
                .show(&context, &room, 0, &ready)
                .unwrap()
                .switches
                .is_empty()
        );
        room[1].switch = Some(switch(2));
        assert_eq!(
            others.show(&context, &room, 0, &ready).unwrap().switches,
            [switch(2)]
        );
        assert!(
            others
                .show(&context, &room, 0, &ready)
                .unwrap()
                .switches
                .is_empty()
        );
        // Enemies get no line.
        room[1].team = 1;
        room[1].switch = Some(switch(3));
        assert!(
            others
                .show(&context, &room, 0, &ready)
                .unwrap()
                .switches
                .is_empty()
        );
    }

    #[test]
    fn new_players_wait_for_a_card_slot_and_cards_go_again() {
        let map = GameMap::practice_range();
        let pools = PoolCatalog::default();
        let entry = |_| Ok(BitWriter::new());
        let mut context = ShowContext {
            map: &map,
            pools: &pools,
            entry: &entry,
            tick: 1000,
            switch_notices: false,
        };
        let cards: Vec<_> = (0..6).map(|slot| card(&format!("player#{slot}"))).collect();
        let room: Vec<_> = cards
            .iter()
            .enumerate()
            .map(|(slot, card)| {
                view(
                    0xa000_0000 | ((slot as u32 + 1) << 8),
                    slot as i8,
                    card,
                    Some(1000),
                )
            })
            .collect();
        let mut others = Others::default();
        let ready = ViewerReadiness::default();
        let output = others
            .show(&context, &room, 0, &ViewerReadiness::default())
            .unwrap();
        // The own card and three others; the other two the next tick.
        assert_eq!(output.cards.len(), 4);
        assert!(output.cards.iter().all(|card| !flag(card)));
        context.tick += 1;
        assert_eq!(
            others.show(&context, &room, 0, &ready).unwrap().cards.len(),
            2
        );
        context.tick = 1000 + CARD_AGAIN_TICKS;
        assert_eq!(
            others.show(&context, &room, 0, &ready).unwrap().cards.len(),
            4
        );
        context.tick += 1;
        assert_eq!(
            others.show(&context, &room, 0, &ready).unwrap().cards.len(),
            2
        );
    }
}
