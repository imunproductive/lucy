//! Predicted projectile leases and owner delivery for build 104319.
//!
//! Client research (1.74): the owner's client shoots a projectile volley
//! itself only under a lease on its body: component 90 (MECPredictor,
//! accessor 0x7FF789AE5B90: word 1 bit 26), field m_leaseBlocks (type
//! 0x7FF78BFE9200, +120, owner-only flag 0x10), an array of LeaseBlock `{u64
//! definition, u32 start, u32 stop, u32 startEntityID, u8 perFrame}` (type
//! 0x7FF78BFE9140; on the wire an aligned u32 count and 21 bytes per block).
//! The allocator (0x7FF789AE59D0) takes the first block of the projectile's
//! definition with `start <= f < stop` for command frame f and gives the id
//! `0xA0000000 | startEntityID + (f - start) * perFrame` (one more per further
//! projectile of that frame); no block, no projectile. So a volley of N
//! projectiles a shot takes N consecutive ids of one block, and a block whose
//! perFrame is N keeps them apart from the next frame's. Confirmation
//! (0x7FF78969D4CD): a create record of the same id sets component 91 +28 = 1
//! and changes nothing else; a create for an id the client does not have yet
//! makes an unflown entity and the client's own shot of that id is refused.
//! The client holds a networked rocket's explosion back for the server (072C,
//! 1C86: m_delayCollisionEffectsBasedOnLatency).
//!
//! Ported from ow174/game/projectiles.py. A report comes from the exact
//! datagram that carried an owner frame. Cumulative script acknowledgements
//! alone do not confirm a projectile.

use std::{collections::HashSet, io};

use indexmap::IndexMap;
use serde_json::Value as Json;

use crate::{
    bot_script::SeenDelivery, placed_script::PlacedFrame, projectile_wire, replication::BodyId,
};
use lucy_core::tick::MAX_LEASE_FRAME;
use lucy_physics::static_ray::Vec3;
use lucy_script::{
    expr::EvalError,
    graph::{GraphStore, Node, asset_guid},
    snapshot::{ProjectedSnapshot, ProjectedState},
    stream::Stream,
    vm::{ShotEvent, Snapshot},
    weapons::authored_number,
    wire::Value,
};
use lucy_wire::entity::{EntityUpdate, LeaseBlock, Operation, SkinTheme};

const LEASE_FIRST: u32 = 0x0010_0000;
const LEASE_SPAN: u32 = 1 << 22;
const LEASE_WINDOWS: u32 = 2;
const DEFINITIONS_PER_BODY: usize = 4;
const PREDICTED_ID: u32 = 0xa000_0000;
const ID_LIMIT: u32 = 0x2000_0000;
const REPORT_WINDOW: u32 = 64;
const UNREPORTED_TICKS: u32 = 32;
/// Ticks after its bound that a shot the server doesn't fly is released
/// (projectiles.py `_step`); a flown shot's release goes at its end
/// ([`OwnerProjectiles::flight_ended`]).
const RELEASE_MARGIN: u32 = 6;
const RELEASE_AHEAD: u32 = 4096;
pub(crate) const DELIVERY_GRACE: u32 = 64;
const MAX_PROJECTILES: usize = 256;

#[derive(Clone, Debug, Default)]
pub struct ProjectileLeases {
    blocks: Vec<LeaseBlock>,
}

impl ProjectileLeases {
    /// Two windows from `frame` for each predicted definition, with the
    /// slot's own ids (projectiles.py `lease`), and as many ids a frame as
    /// the most projectiles a shot of its predicted volleys (Python leases
    /// one id a frame: its second and third bolt of Echo's Tri-Shot take
    /// the next frames' ids). A window is as many frames as keep its ids in
    /// the definition's range of LEASE_SPAN ids.
    pub fn new(
        slot: u8,
        frame: u32,
        definitions: impl IntoIterator<Item = (u64, u8)>,
    ) -> io::Result<Self> {
        if frame > MAX_LEASE_FRAME {
            return Err(invalid("projectile leases cannot cross the command epoch"));
        }
        let mut blocks = Vec::new();
        for (definition, per_frame) in definitions {
            if blocks.len() == DEFINITIONS_PER_BODY * LEASE_WINDOWS as usize {
                break;
            }
            if definition == 0
                || blocks
                    .iter()
                    .any(|block: &LeaseBlock| block.definition == definition)
            {
                continue;
            }
            let per_frame = per_frame.max(1);
            let index = blocks.len() / LEASE_WINDOWS as usize;
            let body = u32::from(slot) * DEFINITIONS_PER_BODY as u32 + index as u32;
            let first_id = LEASE_FIRST + body * LEASE_SPAN;
            if first_id > ID_LIMIT - LEASE_SPAN {
                return Err(invalid("projectile leases exceed the body slot range"));
            }
            let span = LEASE_SPAN / u32::from(per_frame);
            let start = frame - frame % span;
            for window in 0..LEASE_WINDOWS {
                let start = start + window * span;
                blocks.push(LeaseBlock {
                    definition,
                    start,
                    stop: start + span,
                    first_id,
                    per_frame,
                });
            }
        }
        Ok(Self { blocks })
    }

    /// Inspect authored volley candidates in instance, state and field order.
    /// A conditional projectile field can name several predicted definitions;
    /// a definition takes the most projectiles a shot of the volleys naming
    /// it (`m_numProjectilesPerShot`, at most 7 in a predicted volley).
    pub fn from_authored(
        graphs: &GraphStore,
        snapshot: &Snapshot,
        slot: u8,
        frame: u32,
        mut evaluate: impl FnMut(u16, u16, &Json) -> Result<Value, EvalError>,
    ) -> io::Result<Self> {
        let mut definitions: Vec<(u64, u8)> = Vec::new();
        for (&instance, state) in &snapshot.instances {
            let graph = graphs
                .graph(state.graph)
                .ok_or_else(|| invalid("missing volley graph"))?;
            for raw in 0..graph.states.len() {
                let Some(node) = graph.state(raw) else {
                    continue;
                };
                if node.class != "STUStatescriptStateWeaponVolley" || !local_prediction(node) {
                    continue;
                }
                let raw = u16::try_from(raw).map_err(io::Error::other)?;
                let mut evaluate = |config: &Json| evaluate(instance, raw, config);
                if predicted_sync(node, &mut evaluate).map_err(io::Error::other)? {
                    let projectiles =
                        projectiles_per_shot(node, &mut evaluate).map_err(io::Error::other)?;
                    let mut named = Vec::new();
                    if let Some(field) = node.field("m_projectileEntity") {
                        projectile_definitions(field, &mut named);
                    }
                    for definition in named {
                        match definitions
                            .iter_mut()
                            .find(|(known, _)| *known == definition)
                        {
                            Some((_, most)) => *most = (*most).max(projectiles),
                            None => definitions.push((definition, projectiles)),
                        }
                    }
                }
            }
        }
        Self::new(slot, frame, definitions)
    }

    pub fn blocks(&self) -> &[LeaseBlock] {
        &self.blocks
    }

    pub fn entity(&self, definition: u64, frame: u32, index: u8) -> Option<u32> {
        let block = self.blocks.iter().find(|block| {
            block.definition == definition
                && (block.start..block.stop).contains(&frame)
                && index < block.per_frame
        })?;
        Some(
            PREDICTED_ID
                | (block.first_id
                    + (frame - block.start) * u32::from(block.per_frame)
                    + u32::from(index)),
        )
    }
}

pub(crate) fn local_prediction(node: &Node) -> bool {
    node.field("m_45271E8C").is_some_and(|value| {
        value
            .as_bool()
            .unwrap_or_else(|| value.as_i64().is_some_and(|value| value != 0))
    })
}

pub fn predicted_sync(
    node: &Node,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<bool, EvalError> {
    let mut field = |name, default| authored_number(node.field(name), default, &mut evaluate);
    let explicit = field("m_5E4A4E85", 0.0)? as i64;
    if explicit != 0 {
        return Ok(explicit == 1);
    }
    if field("m_A17BE89B", 1.0)? >= 2.0 && field("m_numShotsPerSecond", 0.0)? >= 5.5 {
        return Ok(false);
    }
    Ok(field("m_projectileLifetime", 0.0)? >= 1.19e-5
        && field("m_numProjectilesPerShot", 1.0)? <= 7.0)
}

/// The projectiles a shot of the volley fires (`m_numProjectilesPerShot`,
/// 1 when unset), at least 1 and at most `u8::MAX`.
pub fn projectiles_per_shot(
    node: &Node,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<u8, EvalError> {
    let count = authored_number(node.field("m_numProjectilesPerShot"), 1.0, &mut evaluate)?;
    Ok(count.clamp(1.0, f64::from(u8::MAX)) as u8)
}

fn projectile_definitions(value: &Json, out: &mut Vec<u64>) {
    match value {
        Json::Object(fields) => {
            if fields.get("$").and_then(Json::as_str) == Some("STU_8556841E") {
                if let Some(definition) = fields.get("m_entityDef").and_then(asset_guid) {
                    if !out.contains(&definition) {
                        out.push(definition);
                    }
                }
            }
            for value in fields.values() {
                projectile_definitions(value, out);
            }
        }
        Json::Array(values) => {
            for value in values {
                projectile_definitions(value, out);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProjectileToken(u64);

/// The bit of a server projectile's token ([`ProjectileToken::server`]):
/// an owner's leased shots count up from 1 and never reach it.
const SERVER_TOKEN: u64 = 1 << 63;

impl ProjectileToken {
    /// The token of the body's `serial`th server projectile (a volley its
    /// owner's client doesn't shoot itself, [`ServerCopies`]).
    pub(crate) fn server(serial: u64) -> Self {
        Self(SERVER_TOKEN | serial)
    }

    pub(crate) fn is_server(self) -> bool {
        self.0 & SERVER_TOKEN != 0
    }
}

#[derive(Clone, Copy, Debug)]
struct OwnerReport {
    frame: u32,
    introduces: bool,
    arrived: Option<bool>,
}

/// A leased id the owner's client may have shot the projectile under, and
/// its create (the confirmation).
#[derive(Clone, Copy, Debug)]
struct LeasedCreate {
    /// The command frame of its lease: the shot's frame f, or the frame K
    /// of an owner frame that introduced the volley (`_confirm`).
    frame: u32,
    arrived: bool,
    /// Its destroy went.
    retired: bool,
}

struct PendingProjectile {
    token: ProjectileToken,
    shot: ShotEvent,
    definition: u64,
    bound: u32,
    reports: IndexMap<u32, OwnerReport>,
    creates: IndexMap<u32, LeasedCreate>,
    created_at: Option<u32>,
    /// The server tick its flight ended, and where it exploded
    /// ([`OwnerProjectiles::flight_ended`]).
    flown: Option<(u32, Option<[f32; 3]>)>,
    /// [`ProjectileEvent::Ended`] went.
    ended: bool,
    /// The Biotic Field it leaves, and the shooter's feet when he fired
    /// (projectiles.py `Shot.spawn`, `Shot.where`).
    field: Option<(FieldSchedule, [f64; 3])>,
    /// It leaves another entity where it lands (projectiles.py `Shot.spawn`
    /// other than the field: Torbjörn's turret, Zarya's Graviton Surge):
    /// its flight schedules no release, and its end releases no explosion.
    spawning: bool,
    /// The projectiles of its shot the owner's client shot under consecutive
    /// ids of a lease frame (`m_numProjectilesPerShot`): each is confirmed
    /// and released.
    projectiles: u8,
}

impl PendingProjectile {
    /// When `create`'s destroy is due: a flown shot's at the server tick its
    /// flight ended, later by the lease frame's offset from the shot's frame
    /// (a rocket the client shot at K hits K − f later); any other's
    /// `bound` + RELEASE_MARGIN after its first confirmation went
    /// (projectiles.py `_step`).
    fn due(&self, create: &LeasedCreate) -> Option<u32> {
        self.flown
            .map(|(end, _)| end.saturating_add(create.frame.saturating_sub(self.shot.frame)))
            .or_else(|| {
                self.created_at.map(|created| {
                    created
                        .saturating_add(self.bound)
                        .saturating_add(RELEASE_MARGIN)
                })
            })
    }

    /// Where `create`'s release plays an explosion the client's rocket
    /// hasn't had yet: where the server's flight exploded for an id of the
    /// shot's own frame, else out of sight. Python released every id at
    /// [`projectile_wire::HIDDEN_POSITION`], so a release that came before
    /// the client's own impact played its explosion there, unseen
    /// (projectiles.py `RELEASE_POS`: a count above the client's plays one
    /// more explosion at the state's position). The client flew the id of
    /// the shot's frame (it shoots at f before it sends command f); an
    /// alias K it may not have flown, and its unflown entity would play the
    /// count as a second explosion, so it keeps the hidden place, as does a
    /// flight that ran out in the air.
    fn explosion_at(&self, create: &LeasedCreate) -> [f32; 3] {
        match self.flown {
            Some((_, Some(point))) if create.frame == self.shot.frame => point,
            _ => projectile_wire::HIDDEN_POSITION,
        }
    }

    /// No owner frame that reported the shot can still bring an alias: one
    /// arrived (its aliases are confirmed in the same update), or none is
    /// in flight and UNREPORTED_TICKS passed.
    fn reports_settled(&self, tick: u32) -> bool {
        self.reports
            .values()
            .any(|report| report.arrived == Some(true))
            || (self.reports.values().all(|report| report.arrived.is_some())
                && tick >= self.shot.frame.saturating_add(UNREPORTED_TICKS))
    }
}

/// What the match does about an owner's projectile besides its own
/// records (projectiles.py `_end` for the other clients' copies, and
/// `_field`). A field's entities go when its shot is no longer live
/// ([`OwnerProjectiles::fields`]); the shot of a field ends when the
/// field's graph removes the field ([`OwnerProjectiles::end_field`]).
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectileEvent {
    /// The shot ended (`_end`): the other clients' copies finish.
    Ended {
        token: ProjectileToken,
        explode: bool,
        /// Physical completion lets a delayed copy finish its flight;
        /// cancellation and body teardown retire it immediately.
        drain: bool,
    },
    /// A server projectile's flight ended ([`ServerCopies`]): the copies
    /// on every client, its shooter's included, finish, and a copy that
    /// launched plays the explosion where the server's flight exploded
    /// (none: it ran out in the air or failed).
    ServerEnded {
        token: ProjectileToken,
        exploded: Option<[f32; 3]>,
        drain: bool,
    },
    /// The field opens where the shooter stood: the match spawns its entity
    /// and runs its graph (`crate::spawned`).
    FieldOpened {
        token: ProjectileToken,
        feet: [f64; 3],
    },
    /// Every client gets the field once (`_deliver_field`): the owner's
    /// parented to each of his canisters that arrived, the others' placed at
    /// the shooter's feet.
    FieldDeliver {
        token: ProjectileToken,
        feet: [f64; 3],
        parents: Vec<u32>,
    },
}

/// An acknowledged normal completion's count-only state for `frame`.
/// Zero impacts retires quietly; a count above the client's consumed count
/// plays an extra explosion at `position` ([`projectile_wire::release`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectileRelease {
    pub frame: u32,
    pub impacts: u32,
    pub position: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProjectileDelivery {
    Confirm {
        token: ProjectileToken,
        entity: u32,
        definition: u64,
    },
    Destroy {
        token: ProjectileToken,
        entity: u32,
        release: Option<ProjectileRelease>,
    },
}

impl ProjectileDelivery {
    pub fn update(self) -> Result<EntityUpdate, lucy_core::bits::BitError> {
        match self {
            Self::Confirm {
                entity, definition, ..
            } => Ok(projectile_wire::confirmation(entity, definition)),
            Self::Destroy {
                entity, release, ..
            } => Ok(EntityUpdate {
                entity,
                operation: Some(Operation::Destroy),
                ch2: release
                    .map(|release| {
                        projectile_wire::release(release.frame, release.impacts, release.position)
                    })
                    .transpose()?,
                ..EntityUpdate::default()
            }),
        }
    }
}

/// One owner body generation's confirmation state. Keep it with the body
/// stream and retire it when that body is replaced or loses authority.
pub struct OwnerProjectiles {
    body: u32,
    leases: ProjectileLeases,
    pending: Vec<PendingProjectile>,
    occupied: HashSet<u32>,
    next: u64,
    events: Vec<ProjectileEvent>,
}

impl OwnerProjectiles {
    pub fn new(body: u32, leases: ProjectileLeases) -> Self {
        Self {
            body,
            leases,
            pending: Vec::new(),
            occupied: HashSet::new(),
            next: 0,
            events: Vec::new(),
        }
    }

    /// A Biotic Field canister (projectiles.py `fired` with a spawn): it
    /// is confirmed as any projectile, then its field opens FIELD_DELAY
    /// later and the shot lasts until the field's graph ends it.
    pub fn admit_field(
        &mut self,
        shot: ShotEvent,
        definition: u64,
        flight_bound_ticks: u32,
        feet: [f64; 3],
    ) -> Option<ProjectileToken> {
        let token = self.admit(shot, definition, flight_bound_ticks)?;
        if let Some(pending) = self.pending.last_mut() {
            pending.field = Some((FieldSchedule::default(), feet));
        }
        Some(token)
    }

    /// The field's graph removed the field (`0258` st4's `STU_523EE38D`):
    /// its shot ends without an explosion (`_end(explode=False)`).
    pub fn end_field(&mut self, token: ProjectileToken) -> Vec<ProjectileDelivery> {
        let mut out = Vec::new();
        if self
            .pending
            .iter()
            .any(|pending| pending.token == token && pending.field.is_some())
        {
            self.cancel(token, &mut out);
        }
        out
    }

    /// A projectile that leaves another entity where it lands (projectiles.py
    /// `fired` with a spawn other than the field): it is confirmed as any
    /// projectile and ends `bound` ticks after its confirmation went
    /// (`_step`: `created_tick + bound`, as `flown` schedules nothing),
    /// without an explosion (`_end`: a release needs `shot.spawn is None`).
    /// The server makes no entity where it lands, as Python made none.
    pub fn admit_spawning(
        &mut self,
        shot: ShotEvent,
        definition: u64,
        flight_bound_ticks: u32,
    ) -> Option<ProjectileToken> {
        let token = self.admit(shot, definition, flight_bound_ticks)?;
        if let Some(pending) = self.pending.last_mut() {
            pending.spawning = true;
        }
        Some(token)
    }

    /// A volley of several projectiles a shot (Echo's Tri-Shot): the owner's
    /// client shot each under the next id of the frame (the allocator's "one
    /// more per further projectile"), so each is confirmed and released as
    /// the shot's one projectile is (projectiles.py `_confirm`, `_end`, which
    /// confirm only the first). The release goes for all of them when the
    /// server's flight ends (assumption: the server flies one, along the
    /// aim, combat.py `_shoot`; the client's spread is unknown).
    pub fn admit_volley(
        &mut self,
        shot: ShotEvent,
        definition: u64,
        flight_bound_ticks: u32,
        projectiles: u8,
    ) -> Option<ProjectileToken> {
        let token = self.admit(shot, definition, flight_bound_ticks)?;
        if let Some(pending) = self.pending.last_mut() {
            pending.projectiles = projectiles.max(1);
        }
        Some(token)
    }

    /// What the match must do since the last call.
    pub fn take_events(&mut self) -> Vec<ProjectileEvent> {
        std::mem::take(&mut self.events)
    }

    /// The Biotic Fields still running (projectiles.py `shots` with a
    /// spawn): the other shots' field entities go.
    pub fn fields(&self) -> impl Iterator<Item = ProjectileToken> + '_ {
        self.pending
            .iter()
            .filter(|pending| pending.field.is_some())
            .map(|pending| pending.token)
    }

    pub fn admit(
        &mut self,
        shot: ShotEvent,
        definition: u64,
        flight_bound_ticks: u32,
    ) -> Option<ProjectileToken> {
        if shot.entity != self.body || self.pending.len() == MAX_PROJECTILES {
            return None;
        }
        self.leases.entity(definition, shot.frame, 0)?;
        if self
            .pending
            .iter()
            .any(|active| active.definition == definition && active.shot.frame == shot.frame)
        {
            return None; // the advertised lease has one shot's projectile IDs per definition and frame
        }
        self.next = self.next.checked_add(1)?;
        let token = ProjectileToken(self.next);
        self.pending.push(PendingProjectile {
            token,
            shot,
            definition,
            bound: flight_bound_ticks,
            reports: IndexMap::new(),
            creates: IndexMap::new(),
            created_at: None,
            flown: None,
            ended: false,
            field: None,
            spawning: false,
            projectiles: 1,
        });
        Some(token)
    }

    /// Call only for the first successful send of a logical owner report.
    pub fn owner_sent(
        &mut self,
        last: u32,
        frame: u32,
        identity: impl Fn(u16, u16) -> Option<(u16, u64)>,
        introduces: impl Fn(u16, u16) -> bool,
    ) {
        for pending in &mut self.pending {
            let shot = &pending.shot;
            if (shot.frame..=shot.frame.saturating_add(REPORT_WINDOW)).contains(&frame)
                && identity(shot.instance, shot.raw_state)
                    == Some((shot.activation, shot.activation_ms))
            {
                pending.reports.entry(last).or_insert(OwnerReport {
                    frame,
                    introduces: introduces(shot.instance, shot.raw_state),
                    arrived: None,
                });
            }
        }
    }

    pub fn owner_arrival(&mut self, last: u32, arrived: bool) {
        for pending in &mut self.pending {
            if let Some(report) = pending.reports.get_mut(&last) {
                if report.arrived.is_none() {
                    report.arrived = Some(arrived);
                }
            }
        }
    }

    pub fn create_arrived(&mut self, token: ProjectileToken, entity: u32) {
        if let Some(pending) = self
            .pending
            .iter_mut()
            .find(|pending| pending.token == token)
        {
            if let Some(create) = pending.creates.get_mut(&entity) {
                create.arrived = true;
            }
        }
    }

    /// The create of `entity` still waits for its delivery: its destroy
    /// hasn't gone.
    pub fn confirmation_current(&self, token: ProjectileToken, entity: u32) -> bool {
        self.pending.iter().any(|pending| {
            pending.token == token
                && pending
                    .creates
                    .get(&entity)
                    .is_some_and(|create| !create.retired)
        })
    }

    /// The server's flight of the shot ended at server tick `tick`, with
    /// its explosion at `exploded` (none: a quiet collision or air expiry)
    /// (projectiles.py `flown`): each confirmed id's release is due then,
    /// later by its lease frame's offset from the shot's frame: K − f for
    /// an alias of an owner frame that came at command frame K, as the
    /// client may have shot it at K (`_confirm`). The release of an id of
    /// the shot's frame plays an explosion the client's rocket hasn't had
    /// yet there (`PendingProjectile::explosion_at`).
    ///
    /// Python's due is `start + ceil(seconds * 1000 / 16) + RELEASE_MARGIN`
    /// with `start` = K or f, then at least the match tick. K and f are the
    /// client's command frames, but the due is compared with server ticks,
    /// and the client runs its frames ahead of the packet frame by up to 16
    /// (`correction.rs`), so the release waited that lead plus 6 after the
    /// server's impact. Here it is on the server's clock (beyond Python).
    /// Assumption: the client flies the rocket as the server does; then no
    /// margin is needed, as the server runs command f only after the client
    /// sent it, so its flight ends at least the one-way delay after the
    /// client's rocket hit, and the release reaches the client about a
    /// round trip after that. Where the flights differ (a bot that walks, or
    /// stands where the client doesn't show it yet), the release can come
    /// first; its explosion then plays where the server's exploded.
    pub fn flight_ended(&mut self, token: ProjectileToken, tick: u32, exploded: Option<Vec3>) {
        let Some(pending) = self
            .pending
            .iter_mut()
            .find(|pending| pending.token == token)
        else {
            return;
        };
        if pending.flown.is_none() && pending.field.is_none() && !pending.spawning {
            let point = exploded.map(|point| point.map(|value| value as f32));
            pending.flown = Some((tick, point));
        }
    }

    /// One update (projectiles.py `Projectiles.update`) at `tick`.
    pub fn advance(&mut self, tick: u32) -> Vec<ProjectileDelivery> {
        let mut out = Vec::new();
        let events = &mut self.events;
        let leases = &self.leases;
        let occupied = &mut self.occupied;
        self.pending.retain_mut(|pending| {
            pending
                .reports
                .retain(|_, report| report.arrived != Some(false));
            if let Some((schedule, feet)) = &mut pending.field {
                // projectiles.py `_field`; the field's graph ends it.
                let (feet, token) = (*feet, pending.token);
                let step = schedule.step(tick);
                confirm(leases, occupied, pending, tick, &mut out);
                if step.opened {
                    events.push(ProjectileEvent::FieldOpened { token, feet });
                }
                if step.deliver {
                    let parents = pending
                        .creates
                        .iter()
                        .filter(|(_, create)| create.arrived)
                        .map(|(&entity, _)| entity)
                        .collect();
                    events.push(ProjectileEvent::FieldDeliver {
                        token,
                        feet,
                        parents,
                    });
                }
                return true;
            }
            confirm(leases, occupied, pending, tick, &mut out);
            // Each acknowledged, non-spawning id completes with count-only
            // state: zero for a quiet flight, one for an explosion. Native
            // A42960 adds an explosion only above the consumed count, so zero
            // cannot turn quiet completion into a hidden-position explosion.
            // Unflown legacy shots keep their bound-based one-impact release.
            // Each id retires independently of an alias's create arrival.
            let token = pending.token;
            let explode = pending.flown.is_none_or(|(_, point)| point.is_some());
            let mut retired = false;
            for index in 0..pending.creates.len() {
                let (&entity, &create) = pending.creates.get_index(index).expect("in range");
                let Some(due) = pending.due(&create).filter(|_| !create.retired) else {
                    continue;
                };
                let late = tick >= due.saturating_add(DELIVERY_GRACE);
                if !late && !(tick >= due && create.arrived) {
                    continue;
                }
                pending.creates[index].retired = true;
                occupied.remove(&entity);
                out.push(ProjectileDelivery::Destroy {
                    token,
                    entity,
                    release: (create.arrived && !pending.spawning).then(|| ProjectileRelease {
                        frame: tick.saturating_add(RELEASE_AHEAD),
                        impacts: u32::from(explode),
                        position: pending.explosion_at(&create),
                    }),
                });
                retired = true;
            }
            // A shot none of whose ids could be confirmed (another shot holds
            // them) ends DELIVERY_GRACE after its flight, with nothing to
            // destroy.
            let unconfirmable = pending.creates.is_empty()
                && pending
                    .flown
                    .is_some_and(|(end, _)| tick >= end.saturating_add(DELIVERY_GRACE));
            if (retired || unconfirmable) && !pending.ended {
                pending.ended = true;
                events.push(ProjectileEvent::Ended {
                    token,
                    explode,
                    drain: true,
                });
            }
            // The shot stays while an owner frame may still bring an alias.
            !(unconfirmable
                || (pending.reports_settled(tick)
                    && !pending.creates.is_empty()
                    && pending.creates.values().all(|create| create.retired)))
        });
        out
    }

    /// The body's projectiles end with it (projectiles.py `_end` with
    /// `explode=alive` false): no explosion, and its fields go.
    pub fn retire(&mut self) -> Vec<ProjectileDelivery> {
        let mut out = Vec::new();
        for pending in &self.pending {
            retire(pending, &mut self.occupied, &mut out);
            if pending.field.is_none() && !pending.ended {
                self.events.push(ProjectileEvent::Ended {
                    token: pending.token,
                    explode: false,
                    drain: false,
                });
            }
        }
        self.pending.clear();
        out
    }

    pub(crate) fn cancel(&mut self, token: ProjectileToken, out: &mut Vec<ProjectileDelivery>) {
        if let Some(index) = self
            .pending
            .iter()
            .position(|pending| pending.token == token)
        {
            let pending = self.pending.remove(index);
            retire(&pending, &mut self.occupied, out);
            if pending.field.is_none() && !pending.ended {
                self.events.push(ProjectileEvent::Ended {
                    token,
                    explode: false,
                    drain: false,
                });
            }
        }
    }
}

/// projectiles.py `_confirm`: a create of each leased id the client may
/// have shot the projectile under, one per projectile of the shot in each
/// such frame: the shot's own frame f at once, and the frame K of each
/// owner frame that introduced the volley once it arrived.
///
/// Python confirmed f too only once an owner frame that reported the shot
/// arrived (or none did for UNREPORTED_TICKS). That wait is for K: a
/// create for an id the client doesn't have yet makes an unflown entity
/// and refuses its own later shot of that id, and the client shoots at K
/// only when that owner frame arrives. It shoots at f before it sends
/// command f, so the server, which learns of the shot from command f,
/// can't confirm f too early (beyond Python: one round trip sooner). A
/// client that didn't shoot at f gets an unflown f, hidden at y −1000, as
/// it did from Python.
fn confirm(
    leases: &ProjectileLeases,
    occupied: &mut HashSet<u32>,
    pending: &mut PendingProjectile,
    tick: u32,
    out: &mut Vec<ProjectileDelivery>,
) {
    let frames: Vec<_> = std::iter::once(pending.shot.frame)
        .chain(
            pending
                .reports
                .values()
                .filter(|report| report.arrived == Some(true) && report.introduces)
                .map(|report| report.frame),
        )
        .collect();
    let (definition, projectiles) = (pending.definition, pending.projectiles);
    for frame in frames {
        for index in 0..projectiles {
            let Some(entity) = leases.entity(definition, frame, index) else {
                continue;
            };
            if pending.creates.contains_key(&entity) || !occupied.insert(entity) {
                continue;
            }
            pending.creates.insert(
                entity,
                LeasedCreate {
                    frame,
                    arrived: false,
                    retired: false,
                },
            );
            pending.created_at.get_or_insert(tick);
            out.push(ProjectileDelivery::Confirm {
                token: pending.token,
                entity,
                definition: pending.definition,
            });
        }
    }
}

/// The destroys of the shot's ids still in the client's world, without an
/// explosion.
fn retire(
    pending: &PendingProjectile,
    occupied: &mut HashSet<u32>,
    out: &mut Vec<ProjectileDelivery>,
) {
    for (&entity, _) in pending.creates.iter().filter(|(_, create)| !create.retired) {
        occupied.remove(&entity);
        out.push(ProjectileDelivery::Destroy {
            token: pending.token,
            entity,
            release: None,
        });
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// --- the Biotic Field (ow174/game/projectiles.py) ---------------------------

/// 03DC.003, the Biotic Field (0257 st1's m_projectileSpawn).
pub const FIELD_ENTITY: u64 = 0x0400_0000_0000_03dc;
/// The field entities' ids: FIELD_FIRST + n % FIELD_SPAN.
pub const FIELD_FIRST: u32 = 0xa008_0000;
pub const FIELD_SPAN: u32 = 0x0004_0000;
/// The server projectiles the other clients see: SEEN_FIRST + n % SEEN_SPAN.
pub const SEEN_FIRST: u32 = 0xa00c_0000;
pub const SEEN_SPAN: u32 = 0x0004_0000;
/// Approximate deployment delay in world ticks after the cast projectile is
/// admitted (projectiles.py `FIELD_DELAY`: the canister's flight, which no
/// asset states).
pub const FIELD_DELAY: u32 = 12;

/// The entities a volley's projectile leaves where it lands (`_defs` of the
/// volley's `m_49CBA3BC` in `Projectiles.fired`); the first one is the
/// shot's spawn.
pub fn spawned_definitions(node: &Node) -> Vec<u64> {
    let mut found = Vec::new();
    if let Some(field) = node.field("m_49CBA3BC") {
        projectile_definitions(field, &mut found);
    }
    found
}

/// The Biotic Field entities' ids (`Projectiles.next_field`), one counter
/// for the room: the clients' copies and the server's own field.
#[derive(Clone, Copy, Debug, Default)]
pub struct FieldIds {
    next: u32,
}

impl FieldIds {
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u32 {
        // FIELD_SPAN divides 2^32, so the wrapping counter keeps Python's sequence.
        let entity = FIELD_FIRST + self.next % FIELD_SPAN;
        self.next = self.next.wrapping_add(1);
        entity
    }
}

/// When a field opens (`Shot.field_due`): FIELD_DELAY after its shot's
/// first step. What it does then is its graph's (`crate::spawned`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FieldSchedule {
    due: Option<u32>,
    opened: bool,
}

/// What one `Projectiles._field` step asks of the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FieldStep {
    /// The first step at or after the start: the field opens.
    pub opened: bool,
    /// Started: create the field entities (`_deliver_field`).
    pub deliver: bool,
}

impl FieldSchedule {
    pub fn step(&mut self, tick: u32) -> FieldStep {
        let start = *self.due.get_or_insert(tick + FIELD_DELAY);
        if tick < start {
            return FieldStep::default();
        }
        let opened = !self.opened;
        self.opened = true;
        FieldStep {
            opened,
            deliver: true,
        }
    }
}

/// A shot as the room names it: its owner's body and token.
pub(crate) type ShotKey = (BodyId, ProjectileToken);

/// What a [`FieldCopies`] record is, for its acknowledgement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FieldDelivery {
    Create,
    Frame { last: u32 },
    Destroy,
}

/// One client's Biotic Field entities (projectiles.py `Shot.field_ids` and
/// `FieldArrived`): one per shot and parent, created once; its frame (the
/// server's field graph's, `crate::spawned`) goes when its create arrived
/// and again whenever the graph's frame changes; they all go when the shot
/// ends (`_end`).
#[derive(Debug, Default)]
pub(crate) struct FieldCopies {
    copies: Vec<FieldCopy>,
    /// Field entities whose destroy has not arrived.
    destroys: HashSet<u32>,
}

#[derive(Debug)]
struct FieldCopy {
    shot: ShotKey,
    parent: Option<u32>,
    entity: u32,
    /// The field's statescript on this client (`Stream(entity)`).
    stream: Stream,
    frame: PlacedFrame,
    arrived: bool,
}

impl FieldCopy {
    /// `FieldArrived.send`: the field's full frame as it is now.
    fn frame(&mut self) -> io::Result<(EntityUpdate, FieldDelivery)> {
        let chunk = self
            .stream
            .full(&self.frame.bits)
            .map_err(io::Error::other)?;
        Ok((chunk.update, FieldDelivery::Frame { last: chunk.last }))
    }
}

/// One shot's field as `_deliver_field` creates it for a client.
pub(crate) struct FieldDeliver<'a> {
    pub shot: ShotKey,
    /// The owner's canisters that arrived, or `[None]`: at the feet.
    pub parents: &'a [Option<u32>],
    pub feet: [f64; 3],
    /// The caster's skin theme.
    pub skin: SkinTheme,
    /// The caster's team bit (`scene::player_team_bit`), for the field's
    /// filter bits; none when he has no body.
    pub team_bit: Option<u64>,
    /// The field graph's frame now.
    pub frame: &'a PlacedFrame,
}

impl FieldCopies {
    /// `_deliver_field` for this client: a create for each parent it has
    /// no field of the shot for yet.
    pub(crate) fn deliver(
        &mut self,
        field: &FieldDeliver<'_>,
        ids: &mut FieldIds,
    ) -> Vec<(EntityUpdate, FieldDelivery)> {
        let mut out = Vec::new();
        for &parent in field.parents {
            if self
                .copies
                .iter()
                .any(|copy| copy.shot == field.shot && copy.parent == parent)
            {
                continue;
            }
            let entity = ids.next();
            self.destroys.remove(&entity);
            self.copies.push(FieldCopy {
                shot: field.shot,
                parent,
                entity,
                stream: Stream::new(entity),
                frame: field.frame.clone(),
                arrived: false,
            });
            out.push((
                projectile_wire::field_create(
                    entity,
                    parent,
                    field.feet,
                    field.skin,
                    field.team_bit,
                ),
                FieldDelivery::Create,
            ));
        }
        out
    }

    /// The field's create arrived (`FieldArrived.arrived`): its frame goes,
    /// the first time only.
    pub(crate) fn created(
        &mut self,
        entity: u32,
    ) -> io::Result<Option<(EntityUpdate, FieldDelivery)>> {
        let Some(copy) = self
            .copies
            .iter_mut()
            .find(|copy| copy.entity == entity && !copy.arrived)
        else {
            return Ok(None);
        };
        copy.arrived = true;
        copy.frame().map(Some)
    }

    /// The shot's field graph has a new frame (st5's DataFlowMapping ended
    /// as the field fades): its arrived copies get it again, the others
    /// when they arrive.
    pub(crate) fn refresh(
        &mut self,
        shot: ShotKey,
        frame: &PlacedFrame,
    ) -> io::Result<Vec<(EntityUpdate, FieldDelivery)>> {
        let mut out = Vec::new();
        for copy in self
            .copies
            .iter_mut()
            .filter(|copy| copy.shot == shot && copy.frame.serial != frame.serial)
        {
            copy.frame = frame.clone();
            if copy.arrived {
                out.push(copy.frame()?);
            }
        }
        Ok(out)
    }

    pub(crate) fn frame_arrived(&mut self, entity: u32, last: u32) {
        if let Some(copy) = self.copies.iter_mut().find(|copy| copy.entity == entity) {
            copy.stream.arrived(last);
        }
    }

    /// `_end`: the fields of the shots that are no longer live go.
    pub(crate) fn end(
        &mut self,
        live: impl Fn(ShotKey) -> bool,
    ) -> Vec<(EntityUpdate, FieldDelivery)> {
        let mut out = Vec::new();
        self.copies.retain(|copy| {
            if live(copy.shot) {
                return true;
            }
            self.destroys.insert(copy.entity);
            out.push((
                EntityUpdate {
                    entity: copy.entity,
                    operation: Some(Operation::Destroy),
                    ..EntityUpdate::default()
                },
                FieldDelivery::Destroy,
            ));
            false
        });
        out
    }

    pub(crate) fn destroy_arrived(&mut self, entity: u32) {
        self.destroys.remove(&entity);
    }

    /// A create or frame stays current while its field lives; a destroy
    /// until it arrived.
    pub(crate) fn current(&self, delivery: FieldDelivery, entity: u32) -> bool {
        match delivery {
            FieldDelivery::Create | FieldDelivery::Frame { .. } => {
                self.copies.iter().any(|copy| copy.entity == entity)
            }
            FieldDelivery::Destroy => self.destroys.contains(&entity),
        }
    }
}

/// A player's projectile the other clients see (projectiles.py `fired`
/// without a spawn, for `_show_others`); a server projectile
/// ([`ServerCopies`]) his own client sees too.
#[derive(Clone, Debug)]
pub struct FiredProjectile {
    pub(crate) body: BodyId,
    pub(crate) token: ProjectileToken,
    pub(crate) shot: ShotEvent,
    pub(crate) definition: u64,
    /// The volley state's `volleys & 0xFF`.
    pub(crate) volleys: u16,
    pub(crate) origin: [f64; 3],
    pub(crate) direction: Vec3,
    /// The ticks it flies at most (`Shot.bound`).
    pub(crate) bound: u32,
}

// --- observed projectiles (`_show_others`, `_ObservedProjectile`) -----------

/// The ids of the server projectiles the other clients see
/// (`Projectiles.next_seen`).
#[derive(Clone, Copy, Debug, Default)]
pub struct SeenIds {
    next: u32,
}

impl SeenIds {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u32 {
        // SEEN_SPAN divides 2^32, so the wrapping counter keeps Python's sequence.
        let entity = SEEN_FIRST + self.next % SEEN_SPAN;
        self.next = self.next.wrapping_add(1);
        entity
    }
}

/// One output of `ObservedProjectile::advance`, in queue order.
#[derive(Debug, PartialEq)]
pub enum ObservedOut {
    /// The projectile entity's create (`confirm_record`), under the map
    /// until the launch starts it.
    Create(EntityUpdate),
    /// The shooter's ch2 shot record naming the entity.
    Launch(EntityUpdate),
    /// Withdraw the queued, unacknowledged launch (`cancel_entity_record`).
    CancelLaunch,
    /// The projectile entity's destroy, with count-only normal completion.
    Destroy(EntityUpdate),
    /// Drop this delivery.
    Done,
}

/// One viewer's create, shooter event and retirement of a player's remote
/// projectile (`_ObservedProjectile`).
#[derive(Debug)]
pub struct ObservedProjectile {
    body: u32,
    entity: u32,
    definition: u64,
    frame: u32,
    instance: u16,
    state: u16,
    activation: u16,
    volleys: u16,
    origin: [f32; 3],
    direction: Vec3,
    launch: EntityUpdate,
    deadline: u32,
    /// The tick the shot's flight began on the server.
    started: u32,
    /// The tick its flight ended ([`Self::finish`]).
    ended: Option<u32>,
    /// The tick its launch was queued: when this client's copy starts to
    /// fly, as near as the server knows.
    launch_sent: Option<u32>,
    pending_create: bool,
    launch_queued: bool,
    creation_arrived: bool,
    launch_arrived: bool,
    finished: bool,
    /// Normal completion's count: zero quiet, one explosive; no state for
    /// unfinished flight or cancellation.
    release_impacts: Option<u32>,
    /// Where the release plays an explosion the client's copy hasn't had
    /// yet: out of sight, or where a server projectile's flight exploded
    /// ([`Self::finish_at`]).
    release_at: [f32; 3],
    /// A bot shot's volley state as its firing frame held it, kept in the
    /// bot's frames until the launch arrives (`activation`, server.py
    /// `retain_bot_volley`).
    held: Option<ProjectedState>,
    /// The server's frame of the projectile entity's graphs, for a server
    /// projectile whose entity runs them ([`crate::spawned`]: a Biotic
    /// Orb's `1100`).
    script: Option<CopyScript>,
}

/// A server projectile's graph frame on one client's copy: the copy's
/// statescript stream, the latest frame and the serial of the frame that
/// went last.
#[derive(Debug)]
struct CopyScript {
    stream: Stream,
    frame: PlacedFrame,
    sent: Option<u64>,
}

impl ObservedProjectile {
    /// The shot record of `_show_others`: the shot's frame, volley instance,
    /// state and full activation counter, the volley state's `volleys & 0xFF`,
    /// shot counter 0, and this viewer's entity. `started` is the tick the
    /// server's flight began; `deadline` the tick plus the shot's bound
    /// plus DELIVERY_GRACE.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        body: u32,
        entity: u32,
        definition: u64,
        shot: &ShotEvent,
        volleys: u16,
        origin: [f32; 3],
        direction: Vec3,
        started: u32,
        deadline: u32,
    ) -> io::Result<Self> {
        let volleys = volleys & 0xff;
        let entities = [entity];
        let record = projectile_wire::ShotRecord {
            frame: shot.frame,
            instance: shot.instance,
            state: shot.raw_state,
            activation: shot.activation,
            ordinal: 0,
            volleys,
            origin,
            direction,
            entities: &entities,
        };
        let launch = EntityUpdate {
            entity: body,
            ch2: Some(projectile_wire::shot_events(&[record])?),
            ..EntityUpdate::default()
        };
        Ok(Self {
            body,
            entity,
            definition,
            frame: shot.frame,
            instance: shot.instance,
            state: shot.raw_state,
            activation: shot.activation,
            volleys,
            origin,
            direction,
            launch,
            deadline,
            started,
            ended: None,
            launch_sent: None,
            pending_create: true,
            launch_queued: false,
            creation_arrived: false,
            launch_arrived: false,
            finished: false,
            release_impacts: None,
            release_at: projectile_wire::HIDDEN_POSITION,
            held: None,
            script: None,
        })
    }

    /// `_show_others`: the create goes at once when the viewer's stream has
    /// a baseline, else it waits for one in `advance`.
    pub fn open(&mut self, stream_has_base: bool) -> Option<ObservedOut> {
        (self.pending_create && stream_has_base).then(|| {
            self.pending_create = false;
            ObservedOut::Create(projectile_wire::confirmation(self.entity, self.definition))
        })
    }

    pub fn body(&self) -> u32 {
        self.body
    }

    pub fn entity(&self) -> u32 {
        self.entity
    }

    pub fn frame(&self) -> u32 {
        self.frame
    }

    pub fn origin(&self) -> [f32; 3] {
        self.origin
    }

    pub fn direction(&self) -> Vec3 {
        self.direction
    }

    /// The volley key (instance, raw state) the launch needs on the viewer.
    pub fn volley_key(&self) -> (u16, u16) {
        (self.instance, self.state)
    }

    /// Whether the viewer's acknowledged H=0 baseline holds this shot's
    /// volley (`_volley_arrived`).
    pub fn volley_arrived(&self, base: &ProjectedSnapshot) -> bool {
        volley_matches(
            base,
            self.instance,
            self.state,
            self.activation,
            self.volleys,
        )
    }

    /// projectiles.py `_show_others` for an NPC: keep the firing frame's
    /// state of this shot's volley when it matches (`matching_volley`).
    /// True: the shot holds the volley.
    pub fn hold(&mut self, firing: &ProjectedSnapshot) -> bool {
        if self.volley_arrived(firing) {
            self.held = firing.state(self.instance, self.state).cloned();
        }
        self.held.is_some()
    }

    /// The volley state this shot holds in its bot's frames.
    pub fn held(&self) -> Option<&ProjectedState> {
        self.held.as_ref()
    }

    /// `_release_volley`: true when the shot held its volley.
    pub fn release(&mut self) -> bool {
        self.held.take().is_some()
    }

    pub fn deadline(&self) -> u32 {
        self.deadline
    }

    pub fn launched(&self) -> bool {
        self.launch_arrived
    }

    pub fn creation_arrived(&mut self) {
        self.creation_arrived = true;
    }

    pub fn launch_arrived(&mut self) {
        self.launch_arrived = true;
    }

    /// The shot ended (`_ObservedProjectile.finish`): an explosion or a drain
    /// keeps DELIVERY_GRACE ticks for the launch, else it retires now.
    pub fn finish(&mut self, tick: u32, explode: bool, drain: bool) {
        self.finished = true;
        self.ended = Some(tick);
        self.release_impacts = (explode || drain).then_some(u32::from(explode));
        let grace = if explode || drain { DELIVERY_GRACE } else { 0 };
        self.deadline = self.deadline.min(tick.saturating_add(grace));
    }

    /// Whether its copy on this client has flown the server's whole flight:
    /// as long after its launch went as the flight lasted (upstream
    /// `90d49b5a`, `95494b0a`; the copy starts at the launch, whether or not
    /// its acknowledgement came back yet). Python waited only for the
    /// acknowledgement, so a launch that went late had its copy destroyed
    /// short of its impact.
    fn flown(&self, tick: u32) -> bool {
        let (Some(sent), Some(ended)) = (self.launch_sent, self.ended) else {
            return false;
        };
        tick >= sent.saturating_add(ended.saturating_sub(self.started))
    }

    /// A server projectile's flight ended ([`ServerCopies`]): it exploded
    /// at `exploded`, or ran out. Its copy launched along the server's
    /// flight, so a release whose explosion the copy hasn't had yet (it
    /// launched a round trip after the server's flight began) plays it
    /// there, not out of sight. Assumption: the client's own impact, when
    /// it had one, plays at its own point as for the other copies.
    pub fn finish_at(&mut self, tick: u32, exploded: Option<[f32; 3]>, drain: bool) {
        self.finish(tick, exploded.is_some(), drain);
        if let Some(point) = exploded {
            self.release_at = point;
        }
    }

    /// The server's latest frame of the projectile entity's graphs (a
    /// Biotic Orb's, [`crate::spawned`]); [`Self::take_frame`] sends it.
    pub(crate) fn set_frame(&mut self, frame: &PlacedFrame) {
        match &mut self.script {
            Some(script) => {
                if script.frame.serial != frame.serial {
                    script.frame = frame.clone();
                }
            }
            None => {
                self.script = Some(CopyScript {
                    stream: Stream::new(self.entity),
                    frame: frame.clone(),
                    sent: None,
                })
            }
        }
    }

    /// The latest frame as a full chunk on the copy, once its create
    /// arrived and until its shot ends, when that frame hasn't gone yet:
    /// the record, its chunk and the frame's serial. As for a Biotic
    /// Field's copy (`FieldCopies`), the client begins the graph's remote
    /// states only from these frames: the orb's `STU_D3F71FCF` (`1100`
    /// rid8, `10FF` rid10, remote 1) while it has targets.
    pub(crate) fn take_frame(&mut self) -> io::Result<Option<(EntityUpdate, u32, u64)>> {
        if !self.creation_arrived || self.finished {
            return Ok(None);
        }
        let Some(script) = self
            .script
            .as_mut()
            .filter(|script| script.sent != Some(script.frame.serial))
        else {
            return Ok(None);
        };
        let chunk = script
            .stream
            .full(&script.frame.bits)
            .map_err(io::Error::other)?;
        script.sent = Some(script.frame.serial);
        Ok(Some((chunk.update, chunk.last, script.frame.serial)))
    }

    /// Whether the frame of serial `frame` is still the latest.
    pub(crate) fn frame_current(&self, frame: u64) -> bool {
        self.script
            .as_ref()
            .is_some_and(|script| script.frame.serial == frame)
    }

    /// The chunk `last` of the copy's frames arrived.
    pub(crate) fn frame_arrived(&mut self, last: u32) {
        if let Some(script) = &mut self.script {
            script.stream.arrived(last);
        }
    }

    /// `_ObservedProjectile.advance`. Ending (the source stream changed, the
    /// deadline, or its copy flew the whole flight, [`Self::flown`]) yields
    /// [CancelLaunch if launched but unacknowledged], [Destroy unless the
    /// create never went], Done. Otherwise [Create once the stream has a
    /// baseline], [Launch once the create arrived and the baseline holds the
    /// volley].
    pub fn advance(
        &mut self,
        tick: u32,
        source_live: bool,
        stream_has_base: bool,
        volley_arrived: bool,
    ) -> Vec<ObservedOut> {
        let mut out = Vec::new();
        let launched = self.launch_arrived;
        if !source_live || tick >= self.deadline || self.flown(tick) {
            if self.launch_queued && !launched {
                out.push(ObservedOut::CancelLaunch);
            }
            if !self.pending_create {
                let ch2 = self
                    .release_impacts
                    .filter(|_| source_live && launched)
                    .map(|impacts| {
                        projectile_wire::release(
                            tick.wrapping_add(RELEASE_AHEAD),
                            impacts,
                            self.release_at,
                        )
                        .expect("a zero- or one-impact release fits its fields")
                    });
                out.push(ObservedOut::Destroy(EntityUpdate {
                    entity: self.entity,
                    operation: Some(Operation::Destroy),
                    ch2,
                    ..EntityUpdate::default()
                }));
            }
            out.push(ObservedOut::Done);
            return out;
        }
        if let Some(create) = self.open(stream_has_base) {
            out.push(create);
        }
        if !self.launch_queued && self.creation_arrived && volley_arrived {
            self.launch_queued = true;
            self.launch_sent = Some(tick);
            out.push(ObservedOut::Launch(self.launch.clone()));
        }
        out
    }
}

/// `_ObservedProjectile.matching_volley`: the baseline's state at
/// (instance, state) has payload counter == the activation and
/// `volleys & 0xFF` == the record's volleys.
pub fn volley_matches(
    projected: &ProjectedSnapshot,
    instance: u16,
    state: u16,
    activation: u16,
    volleys: u16,
) -> bool {
    let Some(payload) = projected.state_payload(instance, state) else {
        return false;
    };
    let counter = match payload.get("counter") {
        Some(Value::Integer(counter)) => *counter,
        _ => return false,
    };
    let seen = match payload.get("volleys") {
        Some(Value::Integer(volleys)) => *volleys,
        None => 0,
        _ => return false,
    };
    counter == i64::from(activation) && seen & 0xff == i64::from(volleys)
}

// --- server projectiles ------------------------------------------------------

/// A player's server projectiles on his own client. A networked projectile
/// volley his client doesn't shoot itself (`m_45271E8C` 0: Biotic Grenade
/// `0B97` st0, entity `1426.003`) has no lease id, so nothing shows it to
/// him unless the server does; it does so as it shows the other clients'
/// projectiles (`_show_others`): an entity of the projectile's definition
/// under the map, numbered from the room's `next_seen`, then the shot
/// record in his body's channel 2 naming it once the create arrived and his
/// acknowledged owner frame holds the volley, then its destroy with the
/// release where the server's flight exploded. Beyond Python, which flew
/// such a volley for its damage alone. Assumption: the owner's client
/// starts a server-made projectile from a shot record on its own body as
/// the other clients do (the release reader and the shot record reader are
/// the same; IDA-questions.md, HealthFix).
#[derive(Debug, Default)]
pub(crate) struct ServerCopies {
    serial: u64,
    copies: Vec<ServerCopy>,
    /// The destroys not yet acknowledged, by entity, with their copy's
    /// serial.
    destroys: std::collections::HashMap<u32, u64>,
}

#[derive(Debug)]
struct ServerCopy {
    serial: u64,
    body: BodyId,
    token: ProjectileToken,
    projectile: ObservedProjectile,
}

impl ServerCopies {
    /// The shooter's own copy of his server projectile `fired`; its create
    /// goes at once when his body's stream has a baseline.
    pub(crate) fn show(
        &mut self,
        fired: &FiredProjectile,
        has_base: bool,
        tick: u32,
        next_id: impl FnOnce() -> u32,
    ) -> Vec<(EntityUpdate, SeenDelivery)> {
        let deadline = tick
            .saturating_add(fired.bound)
            .saturating_add(DELIVERY_GRACE);
        let Ok(mut projectile) = ObservedProjectile::new(
            fired.body.entity,
            next_id(),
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
        self.serial += 1;
        let serial = self.serial;
        let create = projectile.open(has_base);
        self.copies.push(ServerCopy {
            serial,
            body: fired.body,
            token: fired.token,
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

    /// The server's flight of `body`'s shot `token` ended at `tick`.
    pub(crate) fn finish(
        &mut self,
        body: BodyId,
        token: ProjectileToken,
        tick: u32,
        exploded: Option<[f32; 3]>,
        drain: bool,
    ) {
        for copy in self
            .copies
            .iter_mut()
            .filter(|copy| copy.body == body && copy.token == token)
        {
            copy.projectile.finish_at(tick, exploded, drain);
        }
    }

    /// The server's latest frame of the graphs of `shot`'s projectile
    /// entity ([`crate::spawned`]): its copies send it once their create
    /// arrived, and again as it changes.
    pub(crate) fn set_frame(&mut self, (body, token): ShotKey, frame: &PlacedFrame) {
        for copy in self
            .copies
            .iter_mut()
            .filter(|copy| copy.body == body && copy.token == token)
        {
            copy.projectile.set_frame(frame);
        }
    }

    /// `_ObservedProjectile.advance` for each copy, its source the body
    /// whose script runs now with its acknowledged owner frame: a copy of
    /// another (an earlier life's) body ends.
    pub(crate) fn advance(
        &mut self,
        tick: u32,
        source: Option<(BodyId, Option<&ProjectedSnapshot>)>,
    ) -> Vec<(EntityUpdate, SeenDelivery)> {
        let mut records = Vec::new();
        let destroys = &mut self.destroys;
        self.copies.retain_mut(|copy| {
            let base = source
                .filter(|(body, _)| *body == copy.body)
                .map(|(_, base)| base);
            let volley = base
                .flatten()
                .is_some_and(|base| copy.projectile.volley_arrived(base));
            let serial = copy.serial;
            let mut keep = true;
            for out in
                copy.projectile
                    .advance(tick, base.is_some(), base.flatten().is_some(), volley)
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
                        destroys.insert(update.entity, serial);
                        records.push((update, SeenDelivery::Destroy { serial }));
                    }
                    ObservedOut::Done => keep = false,
                }
            }
            if keep {
                match copy.projectile.take_frame() {
                    Ok(Some((update, last, frame))) => {
                        records.push((
                            update,
                            SeenDelivery::Frame {
                                serial,
                                last,
                                frame,
                            },
                        ));
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!(
                        "server projectile {:08X}'s frame failed ({error})",
                        copy.projectile.entity()
                    ),
                }
            }
            keep
        });
        records
    }

    pub(crate) fn current(&self, delivery: SeenDelivery, entity: u32) -> bool {
        match delivery {
            SeenDelivery::Create { serial } | SeenDelivery::Launch { serial } => {
                self.copies.iter().any(|copy| copy.serial == serial)
            }
            SeenDelivery::Destroy { serial } => self.destroys.get(&entity) == Some(&serial),
            SeenDelivery::Frame { serial, frame, .. } => self
                .copies
                .iter()
                .any(|copy| copy.serial == serial && copy.projectile.frame_current(frame)),
        }
    }

    /// The record's datagram arrived or was lost; true: send it again.
    pub(crate) fn delivered(&mut self, delivery: SeenDelivery, entity: u32, arrived: bool) -> bool {
        if !arrived {
            return self.current(delivery, entity);
        }
        match delivery {
            SeenDelivery::Create { serial } | SeenDelivery::Launch { serial } => {
                if let Some(copy) = self.copies.iter_mut().find(|copy| copy.serial == serial) {
                    if matches!(delivery, SeenDelivery::Create { .. }) {
                        copy.projectile.creation_arrived();
                    } else {
                        copy.projectile.launch_arrived();
                    }
                }
            }
            SeenDelivery::Destroy { .. } => {
                self.destroys.remove(&entity);
            }
            SeenDelivery::Frame { serial, last, .. } => {
                if let Some(copy) = self.copies.iter_mut().find(|copy| copy.serial == serial) {
                    copy.projectile.frame_arrived(last);
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_core::bits::{BitReader, BitWriter};
    use lucy_script::vm::{
        Component, EmptyWorld, MAX_INIT_WORK, player_entity_variables, player_roots,
    };
    use std::sync::Arc;

    const BODY: u32 = 0xa000_0101;
    const CANISTER: u64 = 0x0400_0000_0000_072d;
    const VISOR: u64 = 0x0400_0000_0000_1c86;
    const HELIX: u64 = 0x0400_0000_0000_072c;
    /// Where the server's flight of a test shot ended.
    const LANDED: Vec3 = [4.0, 0.5, -2.25];
    const HIDDEN: Vec3 = [0.0, -1000.0, 0.0];

    /// The normal completion at `tick`, with the native impact count.
    fn release(tick: u32, impacts: u32, position: Vec3) -> Option<ProjectileRelease> {
        Some(ProjectileRelease {
            frame: tick + RELEASE_AHEAD,
            impacts,
            position: position.map(|value| value as f32),
        })
    }

    fn assert_release(update: &EntityUpdate, tick: u32, impacts: u32, position: Vec3) {
        let state = update.ch2.as_ref().expect("normal completion state");
        let mut bits = BitReader::with_range(state.as_bytes(), 0, state.bit_len()).unwrap();
        assert!(!bits.bit().unwrap(), "no shot events");
        assert!(bits.bit().unwrap(), "projectile state");
        assert_eq!(bits.var_b().unwrap(), u32::MAX, "blank baseline");
        assert_eq!(bits.var_b().unwrap(), tick + RELEASE_AHEAD + 1);
        assert_eq!(bits.bits(2).unwrap(), 0, "alive, no optional field");
        let actual_position: [f32; 3] = std::array::from_fn(|_| bits.f32().unwrap());
        assert_eq!(actual_position, position.map(|value| value as f32));
        assert_eq!(bits.bits(5).unwrap(), 0);
        assert!(bits.bit().unwrap(), "impact count present");
        assert!(bits.bit().unwrap(), "short impact count");
        assert_eq!(bits.bits(4).unwrap(), u64::from(impacts));
        assert_eq!(bits.bits(6).unwrap(), 0);
        assert_eq!(bits.left(), 0);
    }

    fn shot(frame: u32) -> ShotEvent {
        ShotEvent {
            entity: BODY,
            instance: 11,
            graph: 0x0254,
            raw_state: 30,
            frame,
            time_ms: u64::from(frame) * 16,
            activation: 2,
            activation_ms: u64::from(frame) * 16,
            ordinal: 0,
            spread: None,
        }
    }

    #[test]
    fn lease_windows_follow_body_slots_and_reserve_one_entity_per_frame() {
        let frame = LEASE_SPAN + 1234;
        let leases = ProjectileLeases::new(
            0,
            frame,
            [(CANISTER, 1), (CANISTER, 3), (VISOR, 1), (HELIX, 1)],
        )
        .unwrap();
        assert_eq!(leases.blocks().len(), 6);
        assert_eq!(
            leases.blocks()[4],
            LeaseBlock {
                definition: HELIX,
                start: LEASE_SPAN,
                stop: 2 * LEASE_SPAN,
                first_id: 0x0090_0000,
                per_frame: 1,
            }
        );
        assert_eq!(leases.entity(HELIX, frame, 0), Some(0xa090_04d2));
        assert_eq!(
            leases.entity(HELIX, frame + LEASE_SPAN, 0),
            Some(0xa090_04d2)
        );
        assert_eq!(leases.entity(HELIX, frame - LEASE_SPAN, 0), None);
        assert_eq!(leases.entity(HELIX, frame, 1), None);
        let next =
            ProjectileLeases::new(1, frame, [(CANISTER, 1), (VISOR, 1), (HELIX, 1)]).unwrap();
        assert_eq!(next.entity(HELIX, frame, 0), Some(0xa190_04d2));
        assert!(ProjectileLeases::new(u8::MAX, frame, [(HELIX, 1)]).is_err());
        assert!(ProjectileLeases::new(0, MAX_LEASE_FRAME + 1, [(HELIX, 1)]).is_err());
        assert!(ProjectileLeases::new(0, MAX_LEASE_FRAME, [(HELIX, 1)]).is_ok());
    }

    /// The allocator gives a frame's further projectiles the next ids
    /// (`startEntityID + (f - start) * perFrame`, one more per further
    /// projectile): a definition shot three a frame takes three ids a frame,
    /// in windows short enough to keep them in its own range.
    #[test]
    fn a_volley_of_several_projectiles_leases_as_many_ids_a_frame() {
        let frame = LEASE_SPAN + 1234;
        let leases = ProjectileLeases::new(0, frame, [(VISOR, 1), (HELIX, 3)]).unwrap();
        let span = LEASE_SPAN / 3;
        let start = frame - frame % span;
        // The slot's second definition.
        let first_id = LEASE_FIRST + LEASE_SPAN;
        assert_eq!(
            &leases.blocks()[2..],
            [
                LeaseBlock {
                    definition: HELIX,
                    start,
                    stop: start + span,
                    first_id,
                    per_frame: 3,
                },
                LeaseBlock {
                    definition: HELIX,
                    start: start + span,
                    stop: start + 2 * span,
                    first_id,
                    per_frame: 3,
                },
            ]
        );
        let first = PREDICTED_ID | (first_id + (frame - start) * 3);
        assert_eq!(
            (0..4)
                .map(|index| leases.entity(HELIX, frame, index))
                .collect::<Vec<_>>(),
            [Some(first), Some(first + 1), Some(first + 2), None]
        );
        assert_eq!(leases.entity(HELIX, frame + 1, 0), Some(first + 3));
        // The window's last ids stay below the next definition's range.
        let last = leases.entity(HELIX, start + 2 * span - 1, 2).unwrap();
        assert!(last < PREDICTED_ID | (first_id + LEASE_SPAN));
        assert_eq!(leases.entity(HELIX, start + 2 * span, 0), None);
        // A definition shot one a frame keeps Python's windows.
        assert_eq!(
            leases.blocks()[0].stop - leases.blocks()[0].start,
            LEASE_SPAN
        );
    }

    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn authored_soldier_leases_match_python_and_exclude_the_rifle() {
        let root = lucy_testkit::runtime_dir();
        let graphs = Arc::new(
            GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap(),
        );
        let body = &graphs.bodies()[&0x0400_0000_0000_03cf];
        let mut component = Component::start(
            Arc::clone(&graphs),
            BODY,
            player_entity_variables(body, 200.0, 200.0),
            player_roots(body, &graphs).unwrap(),
            1000,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.advance_frame(1000, &mut EmptyWorld).unwrap();
        let leases = ProjectileLeases::from_authored(
            &graphs,
            component.snapshot().unwrap(),
            0,
            1000,
            |instance, raw, config| {
                component.evaluate_state_config(instance, raw, config, &mut EmptyWorld)
            },
        )
        .unwrap();
        assert_eq!(
            leases
                .blocks()
                .chunks_exact(2)
                .map(|windows| windows[0].definition)
                .collect::<Vec<_>>(),
            [CANISTER, VISOR, HELIX]
        );
        assert_eq!(leases.entity(0x0400_0000_0000_03d4, 1000, 0), None);
        assert_eq!(leases.entity(HELIX, 1234, 0), Some(0xa090_04d2));
    }

    /// The shot's own id is confirmed at once; an alias only once the owner
    /// frame that introduced the volley arrived; each id is released on its
    /// own once due and its create arrived, the alias K − f later.
    #[test]
    fn own_id_confirms_at_once_an_alias_after_its_introduction_and_each_releases_alone() {
        let frame = 1000;
        let shot = shot(frame);
        let leases =
            ProjectileLeases::new(0, frame, [(CANISTER, 1), (VISOR, 1), (HELIX, 1)]).unwrap();
        let original = leases.entity(HELIX, frame, 0).unwrap();
        let alias = leases.entity(HELIX, frame + 4, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit(shot, HELIX, 80).unwrap();
        assert!(tracker.admit(shot, HELIX, 80).is_none());
        let confirm = |entity| ProjectileDelivery::Confirm {
            token,
            entity,
            definition: HELIX,
        };
        assert_eq!(tracker.advance(frame), [confirm(original)]);
        let identity = |instance, state| {
            (instance == shot.instance && state == shot.raw_state)
                .then_some((shot.activation, shot.activation_ms))
        };
        tracker.owner_sent(2, frame + 2, identity, |_, _| true);
        tracker.owner_sent(3, frame + 4, identity, |_, _| true);
        tracker.owner_sent(4, frame + 5, identity, |_, _| false);
        assert!(tracker.advance(frame + 5).is_empty());
        tracker.owner_arrival(2, false);
        tracker.owner_arrival(3, true);
        tracker.owner_arrival(4, true);
        assert_eq!(tracker.advance(frame + 5), [confirm(alias)]);
        tracker.flight_ended(token, frame + 5, Some(LANDED));
        tracker.create_arrived(token, original);
        // The own id's release plays an explosion the client's rocket
        // hasn't had yet where the server's ended; the alias's out of sight.
        let destroy = |entity, tick: u32| ProjectileDelivery::Destroy {
            token,
            entity,
            release: release(tick, 1, if entity == original { LANDED } else { HIDDEN }),
        };
        assert_eq!(tracker.advance(frame + 6), [destroy(original, frame + 6)]);
        assert_eq!(
            tracker.take_events(),
            [ProjectileEvent::Ended {
                token,
                explode: true,
                drain: true
            }]
        );
        assert!(!tracker.confirmation_current(token, original));
        // The alias is due at frame + 9 but its create hasn't arrived.
        assert!(tracker.advance(frame + 12).is_empty());
        assert!(tracker.confirmation_current(token, alias));
        tracker.create_arrived(token, alias);
        assert_eq!(tracker.advance(frame + 13), [destroy(alias, frame + 13)]);
        assert!(tracker.take_events().is_empty(), "the shot ended once");
        assert!(tracker.advance(frame + 14).is_empty());
        assert!(tracker.retire().is_empty());
        assert!(tracker.take_events().is_empty());
    }

    /// Echo's Tri-Shot: the owner's client shot each projectile of the shot
    /// under the frame's next id, so each is confirmed at once, and each is
    /// released when the flight ended and its own create arrived.
    #[test]
    fn each_projectile_of_a_volley_is_confirmed_and_released() {
        let frame = 1000;
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [(HELIX, 3)]).unwrap();
        let ids: Vec<_> = (0..3)
            .map(|index| leases.entity(HELIX, frame, index).unwrap())
            .collect();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit_volley(shot, HELIX, 20, 3).unwrap();
        assert!(tracker.admit_volley(shot, HELIX, 20, 3).is_none());
        assert_eq!(
            tracker.advance(frame),
            ids.iter()
                .map(|&entity| ProjectileDelivery::Confirm {
                    token,
                    entity,
                    definition: HELIX
                })
                .collect::<Vec<_>>()
        );
        tracker.owner_sent(
            2,
            frame + 1,
            |_, _| Some((shot.activation, shot.activation_ms)),
            |_, _| false,
        );
        tracker.owner_arrival(2, true);
        assert!(tracker.advance(frame + 3).is_empty());
        tracker.flight_ended(token, frame + 4, Some(LANDED));
        tracker.create_arrived(token, ids[0]);
        tracker.create_arrived(token, ids[1]);
        let destroy = |entity, tick: u32| ProjectileDelivery::Destroy {
            token,
            entity,
            release: release(tick, 1, LANDED),
        };
        // Due when the flight ended: they were all leased at the shot's frame.
        let due = frame + 4;
        assert_eq!(
            tracker.advance(due),
            [destroy(ids[0], due), destroy(ids[1], due)]
        );
        assert_eq!(
            tracker.take_events(),
            [ProjectileEvent::Ended {
                token,
                explode: true,
                drain: true
            }]
        );
        tracker.create_arrived(token, ids[2]);
        assert_eq!(tracker.advance(due + 1), [destroy(ids[2], due + 1)]);
        assert!(tracker.take_events().is_empty());
        assert!(tracker.retire().is_empty());
    }

    /// No owner frame reported the shot (its one report was lost): its own
    /// id was confirmed anyway; a create that never arrived is destroyed
    /// without an explosion DELIVERY_GRACE after its due, and the shot ends.
    #[test]
    fn an_unacknowledged_confirmation_destroys_without_explosion() {
        let frame = 1000;
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [(HELIX, 1)]).unwrap();
        let entity = leases.entity(HELIX, frame, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit(shot, HELIX, 20).unwrap();
        assert_eq!(
            tracker.advance(frame),
            [ProjectileDelivery::Confirm {
                token,
                entity,
                definition: HELIX
            }]
        );
        tracker.owner_sent(
            2,
            frame + 1,
            |_, _| Some((shot.activation, shot.activation_ms)),
            |_, _| true,
        );
        tracker.owner_arrival(2, false);
        tracker.flight_ended(token, frame + 2, Some(LANDED));
        let grace = frame + 2 + DELIVERY_GRACE;
        assert!(tracker.advance(grace - 1).is_empty());
        assert_eq!(
            tracker.advance(grace),
            [ProjectileDelivery::Destroy {
                token,
                entity,
                release: None
            }]
        );
        tracker.create_arrived(token, entity);
        assert!(!tracker.confirmation_current(token, entity));
        assert!(tracker.retire().is_empty());

        // A normally completed quiet flight still needs an acknowledged
        // create before it can send even count-zero lifecycle state.
        let leases = ProjectileLeases::new(0, frame, [(HELIX, 1)]).unwrap();
        let mut quiet = OwnerProjectiles::new(BODY, leases);
        let token = quiet.admit(shot, HELIX, 20).unwrap();
        assert_eq!(quiet.advance(frame).len(), 1);
        quiet.flight_ended(token, frame + 2, None);
        assert!(quiet.advance(grace - 1).is_empty());
        let out = quiet.advance(grace);
        assert_eq!(
            out,
            [ProjectileDelivery::Destroy {
                token,
                entity,
                release: None
            }]
        );
        assert_eq!(out[0].update().unwrap().ch2, None);
    }

    /// projectiles.py `fired` with a spawn other than the field (Torbjörn's
    /// turret): confirmed as any projectile; its landing schedules nothing
    /// (`flown`), so it ends `bound` + RELEASE_MARGIN ticks after its
    /// confirmation went, destroyed without the explosion's release
    /// (`_end`: only a shot without a spawn releases one).
    #[test]
    fn a_spawning_projectile_ends_on_its_bound_without_an_explosion() {
        let frame = 1000;
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [(HELIX, 1)]).unwrap();
        let entity = leases.entity(HELIX, frame, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit_spawning(shot, HELIX, 20).unwrap();
        tracker.owner_sent(
            2,
            frame + 1,
            |_, _| Some((shot.activation, shot.activation_ms)),
            |_, _| false,
        );
        tracker.owner_arrival(2, true);
        let created = frame + 3;
        assert_eq!(
            tracker.advance(created),
            [ProjectileDelivery::Confirm {
                token,
                entity,
                definition: HELIX
            }]
        );
        tracker.create_arrived(token, entity);
        tracker.flight_ended(token, frame + 5, Some(LANDED));
        let due = created + 20 + RELEASE_MARGIN;
        assert!(tracker.advance(due - 1).is_empty());
        assert_eq!(
            tracker.advance(due),
            [ProjectileDelivery::Destroy {
                token,
                entity,
                release: None
            }]
        );
        assert_eq!(
            tracker.take_events(),
            [ProjectileEvent::Ended {
                token,
                explode: true,
                drain: true
            }]
        );
    }

    /// The release is due when the server's flight ends, on the server's
    /// clock. The client's command frames run ahead of the server's ticks
    /// (here by 10: the server ran command `frame` at tick 990), and its
    /// lead no longer delays the release, nor does Python's margin. Should
    /// the release come before the client's own rocket hit, its explosion
    /// plays where the server's ended.
    #[test]
    fn a_flown_release_is_due_when_the_servers_flight_ends() {
        let frame = 1000;
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [(HELIX, 1)]).unwrap();
        let entity = leases.entity(HELIX, frame, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit(shot, HELIX, 80).unwrap();
        tracker.owner_sent(
            2,
            frame,
            |_, _| Some((shot.activation, shot.activation_ms)),
            |_, _| true,
        );
        tracker.owner_arrival(2, true);
        assert_eq!(
            tracker.advance(992),
            [ProjectileDelivery::Confirm {
                token,
                entity,
                definition: HELIX
            }]
        );
        tracker.create_arrived(token, entity);
        assert!(tracker.advance(999).is_empty(), "still flying");
        tracker.flight_ended(token, 1000, Some(LANDED));
        assert_eq!(
            tracker.advance(1000),
            [ProjectileDelivery::Destroy {
                token,
                entity,
                release: release(1000, 1, LANDED)
            }]
        );
    }

    /// The client may have shot the rocket at the frame K of an owner frame
    /// that introduced the volley (`_confirm`), K − f after the shot's frame
    /// f: that rocket then hits that much later, so the alias's release
    /// waits as long after the server's flight ends; the shot's own id goes
    /// when the flight ends. The own id's explosion, should the client's
    /// rocket not have hit yet, plays where the server's ended; the alias's
    /// out of sight, as the client may not have flown it.
    #[test]
    fn an_aliased_release_waits_for_its_frames_offset() {
        for point in [Some(LANDED), None] {
            let frame = 1000;
            let shot = shot(frame);
            let leases = ProjectileLeases::new(0, frame, [(HELIX, 1)]).unwrap();
            let original = leases.entity(HELIX, frame, 0).unwrap();
            let alias = leases.entity(HELIX, frame + 3, 0).unwrap();
            let mut tracker = OwnerProjectiles::new(BODY, leases);
            let token = tracker.admit(shot, HELIX, 80).unwrap();
            let identity = |_, _| Some((shot.activation, shot.activation_ms));
            tracker.owner_sent(2, frame + 1, identity, |_, _| true);
            tracker.owner_sent(3, frame + 3, identity, |_, _| true);
            tracker.owner_arrival(2, false);
            tracker.owner_arrival(3, true);
            assert_eq!(tracker.advance(992).len(), 2);
            tracker.create_arrived(token, original);
            tracker.create_arrived(token, alias);
            tracker.flight_ended(token, 1000, point);
            let destroy = |entity, tick: u32, position: Option<Vec3>| ProjectileDelivery::Destroy {
                token,
                entity,
                release: release(tick, u32::from(point.is_some()), position.unwrap_or(HIDDEN)),
            };
            let own = tracker.advance(1000);
            assert_eq!(own, [destroy(original, 1000, point)]);
            assert_release(
                &own[0].update().unwrap(),
                1000,
                u32::from(point.is_some()),
                point.unwrap_or(HIDDEN),
            );
            assert_eq!(
                tracker.take_events(),
                [ProjectileEvent::Ended {
                    token,
                    explode: point.is_some(),
                    drain: true
                }]
            );
            assert!(tracker.advance(1002).is_empty());
            let aliased = tracker.advance(1003);
            assert_eq!(aliased, [destroy(alias, 1003, point.map(|_| HIDDEN))]);
            assert_release(
                &aliased[0].update().unwrap(),
                1003,
                u32::from(point.is_some()),
                HIDDEN,
            );
            assert!(tracker.take_events().is_empty());
        }
    }

    #[test]
    fn an_unflown_projectile_keeps_its_bound_based_explosive_release() {
        let frame = 1000;
        let leases = ProjectileLeases::new(0, frame, [(HELIX, 1)]).unwrap();
        let entity = leases.entity(HELIX, frame, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit(shot(frame), HELIX, 20).unwrap();
        assert_eq!(tracker.advance(frame).len(), 1);
        tracker.create_arrived(token, entity);
        let due = frame + 20 + RELEASE_MARGIN;
        assert!(tracker.advance(due - 1).is_empty());
        let out = tracker.advance(due);
        assert_eq!(
            out,
            [ProjectileDelivery::Destroy {
                token,
                entity,
                release: release(due, 1, HIDDEN)
            }]
        );
        assert_release(&out[0].update().unwrap(), due, 1, HIDDEN);
    }

    #[test]
    fn canceling_or_retiring_a_quiet_projectile_sends_no_release() {
        for cancel in [true, false] {
            let frame = 1000;
            let leases = ProjectileLeases::new(0, frame, [(HELIX, 1)]).unwrap();
            let entity = leases.entity(HELIX, frame, 0).unwrap();
            let mut tracker = OwnerProjectiles::new(BODY, leases);
            let token = tracker.admit(shot(frame), HELIX, 20).unwrap();
            assert_eq!(tracker.advance(frame).len(), 1);
            tracker.create_arrived(token, entity);
            tracker.flight_ended(token, frame + 2, None);
            let mut out = Vec::new();
            if cancel {
                tracker.cancel(token, &mut out);
            } else {
                out = tracker.retire();
            }
            assert_eq!(
                out,
                [ProjectileDelivery::Destroy {
                    token,
                    entity,
                    release: None
                }]
            );
            assert_eq!(out[0].update().unwrap().ch2, None);
            assert_eq!(
                tracker.take_events(),
                [ProjectileEvent::Ended {
                    token,
                    explode: false,
                    drain: false
                }]
            );
        }
    }

    #[test]
    fn seen_ids_wrap_within_their_span() {
        let mut ids = SeenIds::new();
        assert_eq!((ids.next(), ids.next()), (SEEN_FIRST, SEEN_FIRST + 1));
        ids.next = SEEN_SPAN - 1;
        assert_eq!(
            (ids.next(), ids.next()),
            (SEEN_FIRST + SEEN_SPAN - 1, SEEN_FIRST)
        );
    }

    fn observed(deadline: u32) -> ObservedProjectile {
        ObservedProjectile::new(
            BODY,
            SEEN_FIRST,
            HELIX,
            &shot(1000),
            0x101,
            [1.0, 2.0, 3.0],
            [0.0, 0.0, 1.0],
            1000,
            deadline,
        )
        .unwrap()
    }

    fn destroy(out: &ObservedOut) -> &EntityUpdate {
        let ObservedOut::Destroy(update) = out else {
            panic!("destroy, got {out:?}")
        };
        assert_eq!(
            (update.entity, &update.operation),
            (SEEN_FIRST, &Some(Operation::Destroy))
        );
        update
    }

    #[test]
    fn observed_projectile_creates_launches_and_explodes() {
        let mut seen = observed(2000);
        assert_eq!(seen.open(false), None);
        assert!(seen.advance(1001, true, false, true).is_empty());
        let out = seen.advance(1002, true, true, true);
        assert_eq!(
            out,
            [ObservedOut::Create(projectile_wire::confirmation(
                SEEN_FIRST, HELIX
            ))]
        );
        // The launch waits for the create and the volley.
        assert!(seen.advance(1003, true, true, true).is_empty());
        seen.creation_arrived();
        assert!(seen.advance(1004, true, true, false).is_empty());
        let out = seen.advance(1005, true, true, true);
        let [ObservedOut::Launch(launch)] = out.as_slice() else {
            panic!("launch, got {out:?}")
        };
        let entities = [SEEN_FIRST];
        let record = projectile_wire::ShotRecord {
            frame: 1000,
            instance: 11,
            state: 30,
            activation: 2,
            ordinal: 0,
            volleys: 1,
            origin: [1.0, 2.0, 3.0],
            direction: [0.0, 0.0, 1.0],
            entities: &entities,
        };
        assert_eq!(launch.entity, BODY);
        assert_eq!(
            launch.ch2.as_ref().unwrap().as_bytes(),
            projectile_wire::shot_events(&[record]).unwrap().as_bytes()
        );
        assert!(seen.advance(1006, true, true, true).is_empty());
        seen.launch_arrived();
        seen.finish(1010, true, false);
        // The flight lasted 10 ticks from 1000; the copy began at its
        // launch, 1005, so it lands at 1015, not when the server's did.
        assert!(seen.advance(1010, true, true, true).is_empty());
        assert!(seen.advance(1014, true, true, true).is_empty());
        let out = seen.advance(1015, true, true, true);
        assert_eq!(out.len(), 2);
        assert_eq!(
            destroy(&out[0]).ch2.as_ref().unwrap().as_bytes(),
            projectile_wire::release(1015 + RELEASE_AHEAD, 1, projectile_wire::HIDDEN_POSITION)
                .unwrap()
                .as_bytes()
        );
        assert_release(destroy(&out[0]), 1015, 1, HIDDEN);
        assert_eq!(out[1], ObservedOut::Done);
        let mut quiet = observed(2000);
        assert!(quiet.open(true).is_some());
        quiet.creation_arrived();
        assert!(matches!(
            quiet.advance(1005, true, true, true).as_slice(),
            [ObservedOut::Launch(_)]
        ));
        quiet.launch_arrived();
        quiet.finish(1010, false, true);
        assert!(quiet.advance(1010, true, true, true).is_empty());
        assert!(quiet.advance(1014, true, true, true).is_empty());
        let out = quiet.advance(1015, true, true, true);
        assert_eq!(out.len(), 2);
        // Native A42960 cannot add an explosion for received count zero.
        // Keep the canonical count-only hidden position; it is not a
        // fabricated collision point, and the delayed flight still drains.
        assert_release(destroy(&out[0]), 1015, 0, HIDDEN);
        assert_eq!(out[1], ObservedOut::Done);
    }

    /// A server projectile's copy (Biotic Grenade, `ServerCopies`) plays
    /// the explosion its client hasn't had yet where the server's flight
    /// exploded, not out of sight; one that ran out completes with count zero.
    #[test]
    fn a_server_projectile_copy_explodes_where_the_servers_flight_did() {
        let landed = [4.0, 0.5, -2.25];
        let mut seen = observed(2000);
        assert!(seen.open(true).is_some());
        seen.creation_arrived();
        assert!(matches!(
            seen.advance(1001, true, true, true).as_slice(),
            [ObservedOut::Launch(_)]
        ));
        seen.launch_arrived();
        seen.finish_at(1010, Some(landed), true);
        let out = seen.advance(1011, true, true, true);
        assert_eq!(
            destroy(&out[0]).ch2.as_ref().unwrap().as_bytes(),
            projectile_wire::release(1011 + RELEASE_AHEAD, 1, landed)
                .unwrap()
                .as_bytes()
        );
        assert_release(destroy(&out[0]), 1011, 1, LANDED);
        assert_eq!(out[1], ObservedOut::Done);

        let mut seen = observed(2000);
        assert!(seen.open(true).is_some());
        seen.creation_arrived();
        seen.advance(1001, true, true, true);
        seen.launch_arrived();
        seen.finish_at(1010, None, true);
        assert!(seen.advance(1010, true, true, true).is_empty());
        let out = seen.advance(1011, true, true, true);
        assert_eq!(out.len(), 2);
        assert_release(destroy(&out[0]), 1011, 0, HIDDEN);
        assert_eq!(out[1], ObservedOut::Done);
        // An error or explicit script removal does not drain that last
        // tick of a delayed flight.
        let mut canceled = observed(2000);
        assert!(canceled.open(true).is_some());
        canceled.creation_arrived();
        canceled.advance(1001, true, true, true);
        canceled.launch_arrived();
        canceled.finish_at(1010, None, false);
        let out = canceled.advance(1010, true, true, true);
        assert_eq!(out.len(), 2);
        assert_eq!(destroy(&out[0]).ch2, None);
        assert_eq!(out[1], ObservedOut::Done);
    }

    #[test]
    fn observed_projectile_retires_without_a_release() {
        // The deadline passes before the launch arrived.
        let mut seen = observed(1050);
        assert!(seen.open(true).is_some());
        seen.creation_arrived();
        assert!(matches!(
            seen.advance(1001, true, true, true).as_slice(),
            [ObservedOut::Launch(_)]
        ));
        let out = seen.advance(1050, true, true, true);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], ObservedOut::CancelLaunch);
        assert_eq!(destroy(&out[1]).ch2, None);
        assert_eq!(out[2], ObservedOut::Done);

        // The shooter's stream went away after an exploding, launched shot.
        let mut seen = observed(2000);
        assert!(seen.open(true).is_some());
        seen.creation_arrived();
        seen.advance(1001, true, true, true);
        seen.launch_arrived();
        seen.finish(1002, true, false);
        let out = seen.advance(1002, false, true, true);
        assert_eq!(destroy(&out[0]).ch2, None);
        assert_eq!(out[1], ObservedOut::Done);

        // A finish without explosion or drain retires at once.
        let mut seen = observed(2000);
        assert!(seen.open(true).is_some());
        seen.finish(1003, false, false);
        let out = seen.advance(1003, true, true, true);
        assert_eq!(destroy(&out[0]).ch2, None);
        assert_eq!(out[1], ObservedOut::Done);

        // A launch still unacknowledged when its copy would have flown the
        // whole flight (launched at 1001, a 5-tick flight from 1000) stops
        // going: withdrawn, and the copy destroyed without a release.
        let mut seen = observed(2000);
        assert!(seen.open(true).is_some());
        seen.creation_arrived();
        seen.advance(1001, true, true, true);
        seen.finish(1005, true, false);
        assert!(seen.advance(1005, true, true, true).is_empty());
        let out = seen.advance(1006, true, true, true);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], ObservedOut::CancelLaunch);
        assert_eq!(destroy(&out[1]).ch2, None);
        assert_eq!(out[2], ObservedOut::Done);

        // Quiet normal completion must likewise send no state when its
        // launch is unacknowledged or its source has become invalid.
        for launched in [false, true] {
            let mut quiet = observed(2000);
            assert!(quiet.open(true).is_some());
            quiet.creation_arrived();
            quiet.advance(1001, true, true, true);
            if launched {
                quiet.launch_arrived();
            }
            quiet.finish(1005, false, true);
            let out = quiet.advance(1006, !launched, true, true);
            let index = usize::from(!launched);
            if !launched {
                assert_eq!(out[0], ObservedOut::CancelLaunch);
            }
            assert_eq!(out.len(), index + 2);
            assert_eq!(destroy(&out[index]).ch2, None);
            assert_eq!(out[index + 1], ObservedOut::Done);
        }

        // Explicit cancellation of an acknowledged launch is not normal
        // quiet completion and retires immediately without count-zero state.
        let mut canceled = observed(2000);
        assert!(canceled.open(true).is_some());
        canceled.creation_arrived();
        canceled.advance(1001, true, true, true);
        canceled.launch_arrived();
        canceled.finish(1005, false, false);
        let out = canceled.advance(1005, true, true, true);
        assert_eq!(out.len(), 2);
        assert_eq!(destroy(&out[0]).ch2, None);
        assert_eq!(out[1], ObservedOut::Done);

        // Nothing reached the client.
        let mut seen = observed(1050);
        assert_eq!(seen.advance(1050, true, false, false), [ObservedOut::Done]);
    }

    /// projectiles.py `_field`: the field opens FIELD_DELAY after its first
    /// update, where the shooter stood, and delivers with the canisters
    /// that arrived; it runs until its graph removes it
    /// ([`OwnerProjectiles::end_field`]), when the canister goes without
    /// an explosion and the shot is no longer live.
    #[test]
    fn a_field_opens_after_its_delay_and_ends_when_its_graph_ends_it() {
        let frame = 1000;
        let feet = [1.0, 2.0, 3.0];
        let leases = ProjectileLeases::new(0, frame, [(CANISTER, 1)]).unwrap();
        let canister = leases.entity(CANISTER, frame, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker
            .admit_field(shot(frame), CANISTER, 10, feet)
            .unwrap();
        assert_eq!(tracker.fields().collect::<Vec<_>>(), [token]);
        let deliver = |parents: Vec<u32>| ProjectileEvent::FieldDeliver {
            token,
            feet,
            parents,
        };
        // The canister's own id is confirmed at once.
        assert_eq!(
            tracker.advance(frame),
            [ProjectileDelivery::Confirm {
                token,
                entity: canister,
                definition: CANISTER,
            }]
        );
        assert!(tracker.take_events().is_empty());
        let start = frame + FIELD_DELAY;
        tracker.advance(start - 1);
        assert!(tracker.take_events().is_empty());
        tracker.advance(start);
        assert_eq!(
            tracker.take_events(),
            [
                ProjectileEvent::FieldOpened { token, feet },
                deliver(Vec::new())
            ]
        );
        tracker.create_arrived(token, canister);
        // Long after any Rust clock would have ended it, it runs.
        assert!(tracker.advance(start + 1000).is_empty());
        assert_eq!(tracker.take_events(), [deliver(vec![canister])]);
        assert!(tracker.end_field(ProjectileToken(token.0 + 1)).is_empty());
        assert_eq!(
            tracker.end_field(token),
            [ProjectileDelivery::Destroy {
                token,
                entity: canister,
                release: None,
            }]
        );
        assert!(tracker.take_events().is_empty());
        assert_eq!(tracker.fields().count(), 0);
    }

    /// projectiles.py `_deliver_field` and `FieldArrived` for one client:
    /// one create per shot and parent; its frame when the create arrived,
    /// once, and again when the field graph's frame changes; its destroy
    /// when the shot is no longer live, current until it arrived.
    #[test]
    fn field_copies_follow_their_shot() {
        let frame = |serial, bits: u64| {
            let mut writer = BitWriter::new();
            writer.bits(bits, 3).unwrap();
            PlacedFrame {
                serial,
                bits: Arc::new(writer),
            }
        };
        let (plain, faded) = (frame(1, 0b101), frame(2, 0b001));
        let body = BodyId {
            entity: BODY,
            generation: 1,
        };
        let shot = (body, ProjectileToken(1));
        let mut ids = FieldIds::default();
        let mut copies = FieldCopies::default();
        let field = FieldDeliver {
            shot,
            parents: &[None],
            feet: [1.0, 2.0, 3.0],
            skin: SkinTheme::default(),
            team_bit: Some(0x0080_0000),
            frame: &plain,
        };
        let created = copies.deliver(&field, &mut ids);
        assert_eq!(
            created,
            [(
                projectile_wire::field_create(
                    FIELD_FIRST,
                    None,
                    [1.0, 2.0, 3.0],
                    SkinTheme::default(),
                    Some(0x0080_0000)
                ),
                FieldDelivery::Create
            )]
        );
        assert!(copies.deliver(&field, &mut ids).is_empty());
        assert!(copies.current(FieldDelivery::Create, FIELD_FIRST));

        let mut stream = Stream::new(FIELD_FIRST);
        let expected = stream.full(&plain.bits).unwrap();
        assert_eq!(
            copies.created(FIELD_FIRST).unwrap(),
            Some((expected.update, FieldDelivery::Frame { last: 1 }))
        );
        assert_eq!(copies.created(FIELD_FIRST).unwrap(), None);
        copies.frame_arrived(FIELD_FIRST, 1);
        assert!(copies.refresh(shot, &plain).unwrap().is_empty());
        let expected = stream.full(&faded.bits).unwrap();
        assert_eq!(
            copies.refresh(shot, &faded).unwrap(),
            [(expected.update, FieldDelivery::Frame { last: 2 })]
        );

        assert!(copies.end(|live| live == shot).is_empty());
        let gone: [_; 1] = copies.end(|_| false).try_into().unwrap();
        let [(destroy, FieldDelivery::Destroy)] = gone else {
            panic!("one destroy");
        };
        assert_eq!(
            (destroy.entity, destroy.operation),
            (FIELD_FIRST, Some(Operation::Destroy))
        );
        assert!(!copies.current(FieldDelivery::Create, FIELD_FIRST));
        assert!(copies.current(FieldDelivery::Destroy, FIELD_FIRST));
        copies.destroy_arrived(FIELD_FIRST);
        assert!(!copies.current(FieldDelivery::Destroy, FIELD_FIRST));
        let next = FieldDeliver {
            shot: (body, ProjectileToken(2)),
            ..field
        };
        assert_eq!(copies.deliver(&next, &mut ids)[0].0.entity, FIELD_FIRST + 1);
    }

    /// A server projectile whose entity runs graphs (a Biotic Orb,
    /// `crate::spawned`): its shooter's copy takes the graph's latest frame
    /// once the copy's create arrived, again when the frame changes (an
    /// older one lost is not sent again), and none once its flight ended.
    #[test]
    fn a_server_projectile_copy_takes_its_entitys_frames() {
        let frame = |serial, bits: u64| {
            let mut writer = BitWriter::new();
            writer.bits(bits, 3).unwrap();
            PlacedFrame {
                serial,
                bits: Arc::new(writer),
            }
        };
        let body = BodyId {
            entity: BODY,
            generation: 1,
        };
        let token = ProjectileToken::server(1);
        let fired = FiredProjectile {
            body,
            token,
            shot: shot(1000),
            definition: HELIX,
            volleys: 0x101,
            origin: [1.0, 2.0, 3.0],
            direction: [0.0, 0.0, 1.0],
            bound: 100,
        };
        let frames = |records: Vec<(EntityUpdate, SeenDelivery)>| -> Vec<_> {
            records
                .into_iter()
                .filter(|(_, delivery)| matches!(delivery, SeenDelivery::Frame { .. }))
                .collect()
        };
        let mut copies = ServerCopies::default();
        let [(_, create)] = copies.show(&fired, true, 1000, || SEEN_FIRST)[..] else {
            panic!("one create");
        };
        let source = Some((body, None));
        copies.set_frame((body, token), &frame(1, 0b101));
        copies.set_frame((body, token), &frame(2, 0b001));
        assert!(frames(copies.advance(1001, source)).is_empty());

        assert!(!copies.delivered(create, SEEN_FIRST, true));
        let mut stream = Stream::new(SEEN_FIRST);
        let latest = SeenDelivery::Frame {
            serial: 1,
            last: 1,
            frame: 2,
        };
        assert_eq!(
            frames(copies.advance(1002, source)),
            [(stream.full(&frame(2, 0b001).bits).unwrap().update, latest)]
        );
        copies.set_frame((body, token), &frame(2, 0b001));
        assert!(frames(copies.advance(1003, source)).is_empty());
        assert!(copies.current(latest, SEEN_FIRST));

        copies.set_frame((body, token), &frame(3, 0b011));
        assert!(!copies.delivered(latest, SEEN_FIRST, false));
        let newer = SeenDelivery::Frame {
            serial: 1,
            last: 2,
            frame: 3,
        };
        assert_eq!(
            frames(copies.advance(1004, source)),
            [(stream.full(&frame(3, 0b011).bits).unwrap().update, newer)]
        );
        assert!(!copies.delivered(newer, SEEN_FIRST, true));

        copies.finish(body, token, 1005, None, false);
        copies.set_frame((body, token), &frame(4, 0b111));
        assert!(frames(copies.advance(1005, source)).is_empty());
    }
}
