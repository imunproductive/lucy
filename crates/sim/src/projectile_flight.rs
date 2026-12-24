//! Server-side projectile flight and splash for build 104319.
//!
//! Uses the swept target bodies and map ray from the match. Damage and
//! network delivery are separate so a predicted alias never hits twice.
//! The reference is ow174/game/combat.py (`_fly`), which flew every
//! projectile straight and ended it where it hit. Beyond it (no reference;
//! the values are the volley's, see [`ProjectileBallistics`]): a projectile
//! with gravity flies an arc, swept as one straight chord a tick at most,
//! and one that sticks stays on the body or surface it hit, moving with the
//! body, until its authored remaining lifetime ends. A body with hit shapes
//! is met by its shapes, as a shot meets it ([`TargetPose::entry`]): the
//! sweep and an explosion's distance; others by the reference's capsule. A
//! direct hit on the head is critical as a shot's is ([`TargetPose::head`];
//! the reference did so for Mei's icicle alone, `combat.py`
//! `projectile_headshot`): Hanzo's arrows and Genji's shuriken score
//! headshots, a rocket whose hit says 1 doesn't. A projectile meets bodies
//! as a sphere of its volley's radius ([`ProjectileBallistics::actor_radii`],
//! 0.2 m for Helix Rockets) and surfaces by their independent authored map
//! radius; the reference swept points. An explosion also hurts and pushes its own shooter
//! ([`ProjectileFlight::own_blast`]), and reaches no body it can't see
//! past the map (the client's sight test of its own push; the reference's
//! splash went through walls). A flight ends at its volley's lifetime or
//! its range along its path, whichever comes first. A projectile with a
//! bounce block (`lucy_script::weapons::Bounce`) reflects at map contacts.
//! The native step applies gravity before position (`C8042A..C804AD`),
//! rolls velocity back to contact time, then flies the remaining fraction.
//! Map contacts combine the initial point query and the authored sphere
//! radius (`C85500`); bounce depenetration uses the returned obstacle
//! witness (`C87B80`), not a fixed offset. Body contacts still end flight.

use std::sync::Arc;

use crate::hitscan::{ActorTarget, Contact, Impact, TargetPose, contact};
use lucy_core::tick::TICK_PERIOD;
use lucy_physics::{collision::index::IndexError, static_ray::Vec3};
use lucy_script::{
    vitals::PoolKinds,
    vm::CombatMod,
    weapons::{
        DamageTags, ExpiryVolley, HitDefinition, ProjectileBallistics, ProjectileImpactSpawn,
    },
};

/// Where a map query meets its obstacle. `point` is the obstacle's witness,
/// not the moving sphere's centre; `distance` measures centre travel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallHit {
    pub distance: f64,
    pub point: Vec3,
    pub normal: Vec3,
    /// Whose shape it is, and the node it hangs on; 0 and 0 for the map's.
    pub entity: u32,
    pub node: u32,
}

/// Geometry and lower-bound policy of a map query. Native projectile point
/// queries admit origin contacts; legacy sight/hitscan rays keep their own
/// policy. A positive authored radius selects a separate sphere query.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapShape {
    Ray,
    ProjectilePoint,
    Sphere(f64),
}

pub trait MapRay:
    FnMut(Vec3, Vec3, f64, Option<u64>, MapShape) -> Result<Option<WallHit>, IndexError>
{
}

impl<T: FnMut(Vec3, Vec3, f64, Option<u64>, MapShape) -> Result<Option<WallHit>, IndexError>> MapRay
    for T
{
}

/// How far back along its flight an explosion's sight rays start: 0.2 m
/// (`0x7FF789A433F0`: the projectile's position less 0.2 × its direction,
/// `0x7FF78B565B80`), so they leave a surface it met from the side it came.
const SIGHT_BACK: f64 = 0.2;

// C87C27..C87C7E: the least push and the witness-distance allowance.
const BOUNCE_PUSH: f32 = 0.001;
const BOUNCE_ALLOWANCE: f32 = 0.0025;
// C80808 requests expiry at contact 32, before the outer 1000-iteration cap.
const MAX_CONTACTS_A_FRAME: usize = 32;

// The client uses different f32 conversions for motion (`C7FC80`) and
// integer landing timers (`C83CB0` / `C7B1E0`).
const MOTION_TICK: f32 = 1.0e-6 / (1.0 / TICK_PERIOD.as_micros() as f32);
const TIMER_TICK: f32 = 1.0 / (1_000_000.0 / TICK_PERIOD.as_micros() as f32);

pub struct ProjectileFlight {
    ballistics: ProjectileBallistics,
    position: Vec3,
    /// Native component-50 velocity. Keep the vector itself: decomposing
    /// gravity into a launch direction and accumulated fall changes f32
    /// rounding and repeats normalization after every contact.
    velocity: [f32; 3],
    /// The direction it was launched in. The client turns a projectile to
    /// it at its creation (component 50 `+0x100`, `0x7FF789C7E590`) and
    /// from then on only by its own spin (`0x7FF789C8C0C0`), never along
    /// its velocity.
    launch_direction: Vec3,
    /// Physical seconds flown and held.
    travelled: f64,
    /// Metres flown so far, along its path ([`ProjectileBallistics::range`]).
    flown: f64,
    last_tick: Option<u32>,
    /// Command frames since creation, independent of clipped physical
    /// travel. The creation frame is committed without motion.
    frame_age: u32,
    /// The player's shot-command origin, independent of room-clock dispatch.
    owner_frame: Option<u32>,
    stuck: Option<Stuck>,
    attachment_count: u32,
    sticky_age_offset: i32,
    /// C89F00 persistent accepted-body history (component50+180).
    contact_history: Vec<u32>,
    ended: bool,
    /// It ended with its explosion.
    exploded: bool,
    /// It hurt an enemy (`Some`, whether critically), for its shooter's
    /// shot stats ([`ProjectileFlight::strike`]).
    struck: Option<bool>,
    /// Its shooter's dealt modifiers at its launch, which its hits deal
    /// with ([`ProjectileFlight::launch`]); none before its first step.
    launched: Option<LaunchModifiers>,
    /// Its sweep passes the bodies ([`ProjectileFlight::pass_bodies`]).
    passes_bodies: bool,
    /// The surfaces it bounced off so far.
    bounces: u32,
    landing_anchor: Option<u32>,
    /// The scale of its speed its entity's graphs set
    /// ([`ProjectileFlight::set_speed_scale`]); 1 otherwise.
    speed_scale: f64,
    expiry_volley: Option<ExpiryBurst>,
    source: Option<lucy_script::vm::ShotEvent>,
    release_expiry: bool,
    direct_volley: Option<Arc<crate::combat::DirectHitVolley>>,
    /// The entity it leaves where it lands, until a contact takes it
    /// ([`Self::take_impact_spawn`]).
    impact_spawn: Option<ProjectileImpactCreation>,
}

/// The entity a flight leaves where it lands, with its shooter's hero, team
/// and controller as they were when he fired it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectileImpactCreation {
    pub recipe: Arc<ProjectileImpactSpawn>,
    pub hero: u64,
    pub team: i64,
    pub owner: u32,
}

struct ExpiryBurst {
    volley: Box<ExpiryVolley>,
    entity: u32,
    /// The source command frame at birth, distinct from room ticks.
    frame: u32,
}

/// Ordinary projectiles own their captured modifiers. A native burst's
/// children share that capture instead of copying a boosted parent's list
/// once per pellet. Empty captures allocate nothing.
enum LaunchModifiers {
    Own(Vec<CombatMod>),
    Shared(Arc<Vec<CombatMod>>),
}

impl LaunchModifiers {
    fn as_slice(&self) -> &[CombatMod] {
        match self {
            Self::Own(values) => values,
            Self::Shared(values) => values,
        }
    }

    fn into_shared(self) -> Option<Arc<Vec<CombatMod>>> {
        match self {
            Self::Own(values) if values.is_empty() => None,
            Self::Own(values) => Some(Arc::new(values)),
            Self::Shared(values) => Some(values),
        }
    }
}

/// A held projectile: the current rigid-body offset and integer release frame.
#[derive(Clone, Copy, Debug)]
struct Stuck {
    entity: Option<u32>,
    offset: Vec3,
    release_frame: u32,
}

/// One advance: the damage it did (the direct hit of a projectile that
/// stuck, or the direct hit and explosion of one that ended), and whether
/// it ended.
#[derive(Debug, Default, PartialEq)]
pub struct FlightStep {
    pub impacts: Vec<Impact>,
    /// Accepted physical contacts only: an end by range or lifetime has none.
    pub contacts: Vec<FlightContact>,
    /// Direct-hit auras, independent of the contact's health amount.
    pub direct_auras: Vec<(u32, u64)>,
    /// Its physical end, however it came (the client's common end, slot +176
    /// of its projectile manager): a contact, its range or lifetime, or the
    /// end of an attachment.
    pub end: Option<FlightEnd>,
}

/// Immutable geometry accepted by the native contact selector. No wire
/// identity, graph execution or retirement policy belongs to this fact.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightContact {
    pub frame: u32,
    pub centre: Vec3,
    pub kind: ContactKind,
    pub disposition: ContactDisposition,
}

/// What happened to a flight, bound to its existing canonical actor.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectileActorEvent {
    pub key: crate::projectiles::ProjectileActorKey,
    pub entity: u32,
    pub event: FlightEvent,
    /// The entity this contact leaves ([`ProjectileFlight::take_impact_spawn`]).
    pub impact_spawn: Option<ProjectileImpactCreation>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FlightEvent {
    Contact(FlightContact),
    /// Its physical end ([`FlightStep::end`]), at its exact end point.
    End(Vec3),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ContactKind {
    Body {
        entity: u32,
        critical: bool,
    },
    /// [`WallHit`]'s point, normal, entity and node.
    Map {
        witness: Vec3,
        normal: Vec3,
        entity: u32,
        node: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContactDisposition {
    Bounce,
    Stick,
    End,
    Continue,
}

#[derive(Debug, PartialEq)]
pub struct FlightEnd {
    pub point: Vec3,
    /// It ended with its explosion: an impact, held lifetime, or a
    /// range/lifetime expiry whose authored explosion enables it.
    pub exploded: bool,
    /// Physical seconds flown and held. The
    /// creation frame advances deadline age but adds no physical time.
    pub travelled: f64,
    /// The velocity its explosion adds to its shooter's own body
    /// ([`ProjectileFlight::own_blast`]); the match fills it in.
    pub knockback: Option<Vec3>,
}

/// What an explosion does to its shooter's own body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnBlast {
    /// From the explosion to the body's surface.
    pub distance: f64,
    pub damage: f64,
    pub loadout: Option<u64>,
    /// The explosion's damage tags, which the body's damage message
    /// carries.
    pub tags: DamageTags,
    /// The way its damage travels: the line from the explosion to the
    /// body's centre ([`ProjectileFlight::blast_push`]'s).
    pub direction: Vec3,
    pub knockback: Option<Vec3>,
}

impl ProjectileFlight {
    pub fn new(
        ballistics: ProjectileBallistics,
        position: Vec3,
        direction: Vec3,
        fired_at: Option<u32>,
    ) -> Option<Self> {
        if !ballistics.speed.is_finite()
            || ballistics.speed <= 0.0
            || !ballistics.lifetime.is_finite()
            || ballistics.lifetime <= 0.0
            || !(ballistics.speed * ballistics.lifetime).is_finite()
            || !ballistics.gravity.is_finite()
            || ballistics.stick.is_some_and(|stick| {
                !stick.lifetime_cap.is_finite()
                    || !stick.hold.is_finite()
                    || !stick.map_normal_offset.is_finite()
                    || !stick.direction_offset.is_finite()
            })
            || !position.into_iter().chain(direction).all(f64::is_finite)
            || (direction.iter().map(|value| value * value).sum::<f64>() - 1.0).abs() > 1e-6
        {
            return None;
        }
        Some(Self {
            velocity: direction.map(|part| (part as f32) * ballistics.speed as f32),
            launch_direction: direction,
            ballistics,
            position,
            travelled: 0.0,
            flown: 0.0,
            last_tick: fired_at,
            frame_age: 0,
            owner_frame: None,
            stuck: None,
            attachment_count: 0,
            sticky_age_offset: 0,
            contact_history: Vec::new(),
            ended: false,
            exploded: false,
            struck: None,
            launched: None,
            passes_bodies: false,
            bounces: 0,
            landing_anchor: None,
            speed_scale: 1.0,
            expiry_volley: None,
            release_expiry: false,
            source: None,
            direct_volley: None,
            impact_spawn: None,
        })
    }

    pub(crate) fn set_impact_spawn(&mut self, impact: ProjectileImpactCreation) {
        self.impact_spawn = Some(impact);
    }

    /// The entity it leaves, once: at its first contact that ends or
    /// sticks it, never at a bounce, a pass, or the end of its range or
    /// lifetime (a server inference, `refs/reports/Deployables.md`
    /// "Impact-spawn migration": `STU_78BF9026` has no client code).
    pub(crate) fn take_impact_spawn(
        &mut self,
        contact: &FlightContact,
    ) -> Option<ProjectileImpactCreation> {
        matches!(
            contact.disposition,
            ContactDisposition::End | ContactDisposition::Stick
        )
        .then(|| self.impact_spawn.take())
        .flatten()
    }

    pub fn set_source(&mut self, source: lucy_script::vm::ShotEvent) {
        self.source = Some(source);
    }

    pub fn source(&self) -> Option<lucy_script::vm::ShotEvent> {
        self.source
    }

    /// Its shooter's dealt modifiers (`0317`, `0319`) as he held them at
    /// its launch: the client copies them into a projectile at its
    /// creation (`sub_7FF789A32900`, `refs/reports/HealthAuras.md` "Aura
    /// modifiers"), so a boost that ends in flight still counts for its
    /// hits, and one that begins doesn't. Kept once; later calls don't
    /// change them.
    pub fn launch(&mut self, modifiers: impl FnOnce() -> Vec<CombatMod>) {
        if self.launched.is_none() {
            self.launched = Some(LaunchModifiers::Own(modifiers()));
        }
    }

    /// The modifiers [`Self::launch`] kept.
    pub fn launch_modifiers(&self) -> Option<&[CombatMod]> {
        self.launched.as_ref().map(LaunchModifiers::as_slice)
    }

    /// Capture the evaluated native child volley and the predicted
    /// parent's identity at launch. The parent lease and child flights
    /// have independent lifetimes.
    pub fn set_expiry_volley(&mut self, volley: Box<ExpiryVolley>, entity: u32, frame: u32) {
        self.expiry_volley = Some(ExpiryBurst {
            volley,
            entity,
            frame,
        });
    }

    /// Drain an expiry dispatch once. `C89250` creates every child at the
    /// parent's current frame with fractional-frame progress +0xDC = 1:
    /// its first full step is the following command frame, not another
    /// full step in the parent's expiry update.
    pub fn take_expiry_children(&mut self) -> impl Iterator<Item = Self> + use<> {
        let release = self
            .release_expiry
            .then(|| self.expiry_volley.take())
            .flatten();
        let source = self.source;
        let release = release.map(|burst| {
            let position = self.position;
            let velocity = self.velocity.map(f64::from);
            let frame = burst.frame.wrapping_add(self.frame_age);
            let (directions, inherited) = crate::weapon_spread::expiry_directions(
                velocity,
                &burst.volley,
                frame,
                burst.entity,
            );
            tracing::debug!(
                target: "lucy::hits",
                "native expiry volley of {:08X} at frame {}: from {:.3?}, pellets {:.6?}",
                burst.entity, frame, position, directions,
            );
            let modifiers = self.launched.take().and_then(LaunchModifiers::into_shared);
            let created_at = self
                .last_tick
                .expect("expiry has a simulated command frame");
            let owner_frame = self.owner_impact_frame();
            (
                burst,
                position,
                directions,
                inherited,
                modifiers,
                created_at,
                owner_frame,
            )
        });
        release.into_iter().flat_map(
            move |(burst, position, directions, inherited, modifiers, created_at, owner_frame)| {
                directions.into_iter().filter_map(move |direction| {
                    let mut child = Self::new(
                        burst.volley.ballistics.clone(),
                        position,
                        direction,
                        Some(created_at),
                    )?;
                    child.source = source;
                    child.owner_frame = owner_frame;
                    if inherited != [0.0; 3] {
                        for (velocity, inherited) in child.velocity.iter_mut().zip(inherited) {
                            *velocity += inherited as f32;
                        }
                    }
                    child.launched = Some(match &modifiers {
                        Some(modifiers) => LaunchModifiers::Shared(Arc::clone(modifiers)),
                        None => LaunchModifiers::Own(Vec::new()),
                    });
                    Some(child)
                })
            },
        )
    }
    /// Whether it does damage where it hits or explodes.
    pub fn damaging(&self) -> bool {
        self.ballistics.damaging()
    }
    pub fn credits_damage(&self) -> bool {
        self.ballistics
            .direct
            .as_ref()
            .is_some_and(|hit| hit.damage && hit.amount > 0.0)
            || self
                .ballistics
                .blast
                .as_ref()
                .is_some_and(|blast| blast.hit.damage && blast.hit.amount > 0.0)
    }

    /// One of its impacts struck an enemy, critically or not; it hit with
    /// any, critically with any critical one.
    pub fn strike(&mut self, critical: bool) {
        self.struck = Some(self.struck.unwrap_or(false) || critical);
    }

    /// Whether it struck an enemy so far, and whether critically.
    pub fn struck(&self) -> Option<bool> {
        self.struck
    }

    /// Where it is now.
    pub fn position(&self) -> Vec3 {
        self.position
    }

    /// The direction it was launched in, which its entity faces. Its own
    /// spin is left out: only Hanzo's arrow `034F` reads its facing.
    pub fn launch_direction(&self) -> Vec3 {
        self.launch_direction
    }

    /// Its entity definition (`m_projectileEntity`), if the volley names
    /// one.
    pub fn definition(&self) -> Option<u64> {
        self.ballistics.definition
    }

    /// The direct hit of the projectile, if it has one.
    pub fn direct(&self) -> Option<&HitDefinition> {
        self.ballistics.direct.as_ref()
    }

    pub fn set_direct_volley(&mut self, volley: Arc<crate::combat::DirectHitVolley>) {
        self.direct_volley = Some(volley);
    }

    pub fn direct_volley(&self) -> Option<&crate::combat::DirectHitVolley> {
        self.direct_volley.as_deref()
    }

    /// The volley's ray profile, whose map mask the sweep meets the map with.
    pub fn ray_profile(&self) -> Option<u64> {
        self.ballistics.ray_profile
    }

    /// Its sweep passes the bodies: its ray profile meets none
    /// (`hitscan::RayProfiles::meets_bodies`). Its explosion still reaches
    /// them.
    pub fn pass_bodies(&mut self) {
        self.passes_bodies = true;
    }

    /// Its entity's graphs scale its speed (`STU_D3F71FCF`: a Biotic Orb
    /// flies at 0.275 while it has targets, assumption): its next steps
    /// fly that much slower; its bounces keep their own speed. Its
    /// lifetime runs as before.
    pub fn set_speed_scale(&mut self, scale: f64) {
        if scale.is_finite() && scale > 0.0 {
            self.speed_scale = scale;
        }
    }

    /// A newly emitted child needs work in this update only when its
    /// parent expired at an intermediate catch-up frame.
    pub(crate) fn needs_advance(&self, tick: u32) -> bool {
        !self.ended && self.last_tick.is_none_or(|last| tick > last)
    }

    pub(crate) fn set_owner_frame(&mut self, frame: u32) {
        self.owner_frame = Some(frame);
    }

    /// The owner command that produced the current impact/expiry, not the
    /// room tick at which catch-up happened to process it.
    pub(crate) fn owner_impact_frame(&self) -> Option<u32> {
        self.owner_frame
            .map(|frame| frame.wrapping_add(self.frame_age))
    }

    /// Advance the elapsed portion of a tick, even when it ends inside the
    /// tick due to range or lifetime. Static geometry wins only a
    /// closer hit.
    pub fn advance(
        &mut self,
        tick: u32,
        targets: &[ActorTarget],
        accepts: impl FnMut(Option<&HitDefinition>, u32) -> bool,
        wall: impl MapRay,
    ) -> Result<FlightStep, IndexError> {
        self.advance_with_actors(tick, targets, accepts, wall, |_, _, _| None)
    }

    /// [`Self::advance`], with the spawned actors' native model queries
    /// (`actors`: origin, unit direction, reach → the nearest actor's
    /// distance and entity) in each sweep's initial point pass, as
    /// hitscan's ([`contact`]'s point actor, C7F190): Zarya's barrier
    /// meets the shot before the body inside it.
    pub fn advance_with_actors(
        &mut self,
        tick: u32,
        targets: &[ActorTarget],
        mut accepts: impl FnMut(Option<&HitDefinition>, u32) -> bool,
        mut wall: impl MapRay,
        mut actors: impl FnMut(Vec3, Vec3, f64) -> Option<(f64, u32)>,
    ) -> Result<FlightStep, IndexError> {
        let mut step = FlightStep::default();
        if self.ended {
            return Ok(step);
        }
        let elapsed = self.last_tick.map_or(1, |last| tick.saturating_sub(last));
        if elapsed == 0 {
            return Ok(step);
        }
        let mut frame_tick = self.last_tick.unwrap_or_else(|| tick.wrapping_sub(1));
        // A34ED0 advances each intervening frame (A3512A / A35370).
        // The first physical step is birth+1: A351AF committed the
        // creation frame with zero motion, then A351E1 set +0xDC to 1.
        // Deadline age therefore starts one frame ahead of travel.
        for _ in 0..elapsed {
            frame_tick = frame_tick.wrapping_add(1);
            self.last_tick = Some(frame_tick);
            self.frame_age = self.frame_age.wrapping_add(1);
            let mut time = f64::from(MOTION_TICK);
            if self.stuck.is_some() {
                self.hold(time, targets, &mut accepts, &mut wall, &mut step)?;
            } else {
                time = self.fly(
                    time,
                    targets,
                    &mut accepts,
                    &mut wall,
                    &mut actors,
                    &mut step,
                )?;
                if self.stuck.is_some() && step.end.is_none() {
                    self.travelled += time;
                }
            }
            if self.ended {
                break;
            }
        }
        Ok(step)
    }

    /// C7B1E0 supplies the frame-based age before C82C80 clips motion.
    /// A landing timer replaces the birth clock only AFTER its anchor;
    /// the collision frame keeps the age computed before the bounce.
    fn age_frames(&self) -> i32 {
        let mut frames = self.frame_age as i32;
        if let (Some(anchor), Some(landing)) = (self.landing_anchor, self.ballistics.landing)
            && self.frame_age > anchor
        {
            let offset =
                ((self.ballistics.lifetime as f32 - landing.lifetime as f32) / TIMER_TICK) as i32;
            frames = ((self.frame_age - anchor) as i32).wrapping_add(offset);
        }
        frames.wrapping_add(self.sticky_age_offset)
    }

    fn deadline_age(&self) -> f32 {
        self.age_frames() as f32 * MOTION_TICK
    }

    /// C7FC80: motion, position, deadline/range clip, contact-time velocity,
    /// bounce, then the remaining frame fraction. Every state update uses
    /// native f32 arithmetic; command-frame catch-up stays in `advance`.
    fn fly(
        &mut self,
        time: f64,
        targets: &[ActorTarget],
        accepts: &mut impl FnMut(Option<&HitDefinition>, u32) -> bool,
        wall: &mut impl MapRay,
        actors: &mut impl FnMut(Vec3, Vec3, f64) -> Option<(f64, u32)>,
        step: &mut FlightStep,
    ) -> Result<f64, IndexError> {
        let mut left = 1.0f32;
        let mut age = self.deadline_age();
        let mut spent = 0.0;
        for contact_index in 0..MAX_CONTACTS_A_FRAME {
            let start = self.position.map(|part| part as f32);
            let before = self.velocity;
            let seconds = left * MOTION_TICK;
            let mut velocity = before;
            velocity[1] -= seconds * self.ballistics.gravity as f32;
            let mut end: [f32; 3] = std::array::from_fn(|axis| {
                start[axis] + (velocity[axis] * seconds) * self.speed_scale as f32
            });
            let line: [f32; 3] = std::array::from_fn(|axis| end[axis] - start[axis]);
            let length = dot32(line, line).sqrt();
            let life = self.ballistics.lifetime as f32;
            let mut limit = if age > life {
                0.0
            } else if age + seconds > life {
                (life - age) / seconds
            } else {
                1.0
            };
            if let Some(range) = self.ballistics.range {
                let range = range as f32;
                let flown = self.flown as f32;
                if flown > range {
                    limit = 0.0;
                } else if flown + length > range {
                    limit = limit.min((range - flown) / length);
                }
            }
            let clipped = limit < 1.0;
            if clipped {
                for axis in 0..3 {
                    end[axis] = start[axis] + (end[axis] - start[axis]) * limit;
                    velocity[axis] = before[axis] + (velocity[axis] - before[axis]) * limit;
                }
            }
            let available = left * limit;
            let seconds = if left > f32::EPSILON {
                seconds * (available / left)
            } else {
                0.0
            };
            let start64 = start.map(f64::from);
            let line: Vec3 = std::array::from_fn(|axis| f64::from(end[axis]) - start64[axis]);
            let reach = dot(line, line).sqrt();
            let along = if reach > 0.0 {
                line.map(|part| part / reach)
            } else {
                self.heading()
            };
            let hit = if available > 0.0 && reach > 0.0 {
                contact(
                    start64,
                    along,
                    reach,
                    self.ballistics.actor_radii,
                    self.ballistics.map_radius,
                    if self.passes_bodies { &[] } else { targets },
                    actors(start64, along, reach)
                        .filter(|(_, entity)| !self.contact_history.contains(entity)),
                    &self.contact_history,
                    |entity| accepts(self.ballistics.direct.as_ref(), entity),
                    |radius| {
                        wall(
                            start64,
                            along,
                            reach,
                            self.ballistics.ray_profile,
                            if radius > 0.0 {
                                MapShape::Sphere(radius)
                            } else {
                                MapShape::ProjectilePoint
                            },
                        )
                    },
                )?
            } else {
                None
            };
            let fraction = hit
                .as_ref()
                .map_or(1.0, |(distance, _)| (*distance / reach) as f32)
                .clamp(0.0, 1.0);
            let mut centre: [f32; 3] =
                std::array::from_fn(|axis| start[axis] + (end[axis] - start[axis]) * fraction);
            if matches!(hit, Some((_, Contact::Map { radius: 0.0, .. }))) {
                // C85FD1..C86033 backs ONLY the centre off by 5 mm.
                // Contact time retains the original plane-hit fraction.
                let moved: [f32; 3] = std::array::from_fn(|axis| centre[axis] - start[axis]);
                let squared = dot32(moved, moved);
                if squared >= 0.000025 {
                    let length = squared.sqrt();
                    for axis in 0..3 {
                        centre[axis] -= (moved[axis] / length) * 0.005;
                    }
                } else {
                    centre = start;
                }
            }
            self.position = centre.map(f64::from);
            self.velocity = std::array::from_fn(|axis| {
                before[axis] + (velocity[axis] - before[axis]) * fraction
            });
            let seconds = seconds * fraction;
            self.travelled += f64::from(seconds);
            self.flown = f64::from(self.flown as f32 + (length * limit) * fraction);
            spent += f64::from(seconds);
            age += seconds;
            left -= available * fraction;
            match hit {
                Some((distance, met)) => {
                    let centre = self.position;
                    let kind = match met {
                        Contact::Body { entity, critical } => {
                            ContactKind::Body { entity, critical }
                        }
                        Contact::Map { hit, .. } => ContactKind::Map {
                            witness: hit.point,
                            normal: hit.normal,
                            entity: hit.entity,
                            node: hit.node,
                        },
                    };
                    let sticking = self.ballistics.stick.is_some_and(|stick| {
                        self.attachment_count < stick.max_attachments
                            && match met {
                                Contact::Body { .. } => stick.body,
                                Contact::Map { hit, .. } => stick.meets_surface(hit.normal),
                            }
                    });
                    let bounced = !sticking
                        && match met {
                            Contact::Map { hit, radius } => self.bounce(hit, radius, fraction),
                            Contact::Body { .. } => false,
                        };
                    let continuing = if !sticking && self.ballistics.body_continuations > 0 {
                        if let Contact::Body { entity, .. } = met {
                            let budget = self.ballistics.body_continuations as usize;
                            if self.contact_history.is_empty() {
                                self.contact_history
                                    .reserve(targets.len().min(budget.saturating_add(1)));
                            }
                            self.contact_history.push(entity);
                            // C89F00 ends when accumulated count > B4454CD7:
                            // the authored value is a continuation budget.
                            self.contact_history.len() <= budget
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    let disposition = if bounced {
                        ContactDisposition::Bounce
                    } else if sticking {
                        ContactDisposition::Stick
                    } else if continuing {
                        ContactDisposition::Continue
                    } else {
                        ContactDisposition::End
                    };
                    step.contacts.push(FlightContact {
                        frame: self
                            .last_tick
                            .expect("a physical contact has a command frame"),
                        centre,
                        kind,
                        disposition,
                    });
                    if !bounced {
                        self.hit(
                            distance, met, sticking, continuing, targets, accepts, wall, step,
                        )?;
                        if !continuing || sticking {
                            return Ok((time - spent).max(0.0));
                        }
                    }
                }
                None if clipped => {
                    self.expire(targets, accepts, wall, step)?;
                    return Ok(0.0);
                }
                None => return Ok(0.0),
            }
            if contact_index + 1 == MAX_CONTACTS_A_FRAME {
                self.expire(targets, accepts, wall, step)?;
                return Ok(0.0);
            }
            if left <= 0.0 {
                return Ok(0.0);
            }
        }
        unreachable!("the final contact requests expiry")
    }

    /// Native C87B80 pushes from the actual centre/witness separation,
    /// then reflects and damps the velocity before C83CB0 tests landing.
    fn bounce(&mut self, hit: WallHit, radius: f64, fraction: f32) -> bool {
        let Some(bounce) = self.ballistics.bounce else {
            return false;
        };
        // Overlap normals remain authoritative even while moving outward.
        // C87C03..C87C10 pushes an inward OR zero-fraction contact, but
        // reflects only inward velocity.
        let normal = hit.normal.map(|part| part as f32);
        self.bounces += 1;
        if !bounce.flies_on(bounce.surface(normal.map(f64::from)), self.bounces) {
            return false;
        }
        let into = dot32(self.velocity, normal);
        if into < 0.0 || fraction == 0.0 {
            let separation: [f32; 3] =
                std::array::from_fn(|axis| self.position[axis] as f32 - hit.point[axis] as f32);
            let push = (radius as f32 - dot32(separation, separation).sqrt() - BOUNCE_ALLOWANCE)
                .max(0.0)
                .max(BOUNCE_PUSH);
            for (position, normal) in self.position.iter_mut().zip(normal) {
                *position = f64::from(*position as f32 + push * normal);
            }
        }
        if into < 0.0 {
            let restitution = bounce.restitution as f32;
            let tangent_scale = bounce.tangent_scale as f32;
            if bounce.tangent_deceleration > 0.0 || (tangent_scale - 1.0).abs() > 0.004 {
                let tangent = std::array::from_fn(|axis| self.velocity[axis] - into * normal[axis]);
                let speed = dot32(tangent, tangent).sqrt();
                let retained = if speed > 0.0 {
                    let slowed = (speed
                        - bounce.tangent_deceleration.max(0.0) as f32 * MOTION_TICK)
                        .max(0.0)
                        / speed;
                    if (tangent_scale - 1.0).abs() > 0.004 {
                        slowed * tangent_scale
                    } else {
                        slowed
                    }
                } else {
                    0.0
                };
                for axis in 0..3 {
                    self.velocity[axis] =
                        tangent[axis] * retained - (restitution * into) * normal[axis];
                }
            } else {
                let scale = (1.0 + restitution) * into;
                for (velocity, normal) in self.velocity.iter_mut().zip(normal) {
                    *velocity -= scale * normal;
                }
            }
        }
        self.arm_landing(normal.map(f64::from));
        true
    }

    /// `0x7FF789C83CB0` arms only once, after the bounce, below the
    /// configured speed. Its anchor is the later of this command frame
    /// and launch + minimum age. `0x7FF789C7B1E0` offsets elapsed ticks by
    /// trunc((original lifetime - landing lifetime) / tick period).
    fn arm_landing(&mut self, normal: Vec3) {
        let (Some(landing), Some(bounce)) = (self.ballistics.landing, self.ballistics.bounce)
        else {
            return;
        };
        if self.landing_anchor.is_some()
            || !landing.surfaces[bounce.surface(normal) as usize]
            || f64::from(dot32(self.velocity, self.velocity).sqrt()) > landing.speed
        {
            return;
        }
        let minimum_age = (landing.minimum_age as f32 / TIMER_TICK) as u32;
        self.landing_anchor = Some(self.frame_age.max(minimum_age));
    }

    fn expire(
        &mut self,
        targets: &[ActorTarget],
        accepts: &mut impl FnMut(Option<&HitDefinition>, u32) -> bool,
        wall: &mut impl MapRay,
        step: &mut FlightStep,
    ) -> Result<(), IndexError> {
        self.release_expiry = true;
        if self
            .ballistics
            .blast
            .as_ref()
            .is_some_and(|blast| blast.on_expiry)
        {
            self.explode(targets, accepts, wall, step)
        } else {
            step.end = Some(self.finish());
            Ok(())
        }
    }

    /// What it hit `distance` into this sweep (the body and how it entered
    /// it, [`TargetPose::entry`]), now at its position: the direct hit's
    /// damage to a struck body, then it sticks, or it ends with its
    /// explosion. The direct hit falls off with the distance flown along
    /// its path (leafall903/ORPHEUS (MIT) `combat.py` `_fly`, commit
    /// b3c5138: Doomfist's 6 damage is 3.9 at 23 m and 1.8 at 35 m; there
    /// the seconds flown times the speed, which an arc or a slowed flight
    /// overstates), and scores its critical multiplier on the head.
    #[allow(clippy::too_many_arguments)]
    fn hit(
        &mut self,
        distance: f64,
        met: Contact,
        sticking: bool,
        continuing: bool,
        targets: &[ActorTarget],
        accepts: &mut impl FnMut(Option<&HitDefinition>, u32) -> bool,
        wall: &mut impl MapRay,
        step: &mut FlightStep,
    ) -> Result<(), IndexError> {
        let entity = match met {
            Contact::Body {
                entity,
                critical: head,
            } => {
                if let Some(aura) = self.ballistics.direct.as_ref().and_then(|hit| hit.aura) {
                    step.direct_auras.push((entity, aura));
                }
                if let Some(direct) = self
                    .ballistics
                    .direct
                    .as_ref()
                    .filter(|hit| hit.amount > 0.0)
                {
                    step.impacts.push(Impact {
                        entity,
                        distance,
                        damage: direct.damage_at(self.flown, head),
                        critical: head && direct.critical > 1.0,
                        loadout: direct.loadout,
                        tags: direct.tags,
                        heal: direct.ally_heal(),
                        pools: PoolKinds::ALL,
                        knockback: direct.knockback.clone(),
                    });
                }
                Some(entity)
            }
            Contact::Map { .. } => None,
        };
        if !sticking {
            return if continuing {
                Ok(())
            } else {
                self.explode(targets, accepts, wall, step)
            };
        }
        let stick = self
            .ballistics
            .stick
            .expect("the authored policy accepted this attachment");
        if stick.modifier_2829d9bf.is_none() {
            tracing::warn!(
                target: "lucy::script",
                source = ?self.source,
                field = "m_55E8761C.m_2829D9BF",
                "unsupported attachment-only configuration remains unknown"
            );
        }
        self.attachment_count += 1;
        // C88EB3 starts map attachment at raw hit+00 (the obstacle
        // witness), deliberately replacing the backed-off centre at +70.
        // Preserve the native two ordered f32 adds: normal, then velocity.
        if let Contact::Map { hit, .. } = met {
            self.position = hit.point;
            for (position, normal) in self.position.iter_mut().zip(hit.normal) {
                *position =
                    f64::from(*position as f32 + normal as f32 * stick.map_normal_offset as f32);
            }
        }
        let speed = dot32(self.velocity, self.velocity).sqrt();
        let heading = if speed > 0.0 {
            self.velocity.map(|part| part / speed)
        } else {
            [0.0; 3]
        };
        for (position, direction) in self.position.iter_mut().zip(heading) {
            *position = f64::from(*position as f32 + direction * stick.direction_offset as f32);
        }
        let offset = entity
            .and_then(|entity| pose_of(targets, entity))
            .map_or([0.0; 3], |pose| {
                std::array::from_fn(|axis| self.position[axis] - pose.feet[axis])
            });
        self.stuck = Some(Stuck {
            entity,
            offset,
            release_frame: self
                .frame_age
                .wrapping_add((stick.hold as f32 / MOTION_TICK).max(0.0) as u32),
        });
        // C890BB..C89109 advances the integer age, rounding ties away
        // from zero. This is NOT one additional physical second.
        let remaining = self.ballistics.lifetime as f32 - self.deadline_age();
        let cap = stick.lifetime_cap as f32;
        if cap == 0.0 {
            // C88B50 calls C82FD0: mark ended without dispatching an explosion.
            step.end = Some(self.finish());
            return Ok(());
        }
        if cap > 0.0 && cap < remaining {
            self.sticky_age_offset = self
                .sticky_age_offset
                .wrapping_add(((remaining - cap) / MOTION_TICK).round() as i32);
        }
        Ok(())
    }

    /// C8EEB0 updates held positions and the integer lifetime clock.
    fn hold(
        &mut self,
        time: f64,
        targets: &[ActorTarget],
        accepts: &mut impl FnMut(Option<&HitDefinition>, u32) -> bool,
        wall: &mut impl MapRay,
        step: &mut FlightStep,
    ) -> Result<(), IndexError> {
        let Some(stuck) = self.stuck else {
            return Ok(());
        };
        let stick = self
            .ballistics
            .stick
            .expect("held projectiles have an authored policy");
        if let Some(entity) = stuck.entity {
            let Some(pose) = pose_of(targets, entity) else {
                return self.release_attachment(step);
            };
            // Existing rigid upright attachment approximation. Native uses
            // the hit bone/model transform; kernels do not expose it yet.
            self.position = std::array::from_fn(|axis| pose.feet[axis] + stuck.offset[axis]);
        }
        self.travelled += time;
        if stick.pause_lifetime {
            self.sticky_age_offset = self.sticky_age_offset.wrapping_sub(1);
        } else {
            // C7B1A0 returns TIMER_TICK here, unlike C88B50's motion dt.
            let age = self.age_frames() as f32 * TIMER_TICK;
            if age >= self.ballistics.lifetime as f32 {
                return self.explode(targets, accepts, wall, step);
            }
        }
        if self.frame_age >= stuck.release_frame {
            return self.release_attachment(step);
        }
        Ok(())
    }

    fn release_attachment(&mut self, step: &mut FlightStep) -> Result<(), IndexError> {
        self.stuck = None;
        self.velocity = [0.0; 3];
        if self.attachment_count
            > self
                .ballistics
                .stick
                .expect("an attachment has a policy")
                .release_threshold
        {
            step.end = Some(self.finish());
        }
        Ok(())
    }

    /// The explosion at its position (combat.py `_fly`: every target's
    /// distance to the capsule, here to its shapes when it has them, scales
    /// the damage), and the end. A body the explosion can't see takes
    /// nothing ([`Self::in_sight`]; beyond combat.py, which hurt bodies
    /// behind walls).
    fn explode(
        &mut self,
        targets: &[ActorTarget],
        accepts: &mut impl FnMut(Option<&HitDefinition>, u32) -> bool,
        wall: &mut impl MapRay,
        step: &mut FlightStep,
    ) -> Result<(), IndexError> {
        // A collision is not necessarily an explosion: 0164 st14/st18
        // (Zen's orbs) have no blast config. The client gates its explosion
        // dispatch on that config's presence (0x7FF789C85110), not damage.
        self.exploded = self.ballistics.blast.is_some();
        if let Some(blast) = self
            .ballistics
            .blast
            .as_ref()
            .filter(|blast| blast.hit.amount > 0.0 && blast.aura.is_none())
        {
            for ActorTarget { entity, pose, .. } in targets {
                let entity = *entity;
                let distance = pose.surface_distance(self.position);
                let damage = blast.hit.amount * blast.multiplier(distance);
                if damage > 0.0 && self.in_sight(pose, wall)? && accepts(Some(&blast.hit), entity) {
                    step.impacts.push(Impact {
                        entity,
                        distance,
                        damage: if blast.hit.damage { damage } else { 0.0 },
                        critical: false,
                        loadout: blast.hit.loadout,
                        tags: blast.hit.tags,
                        heal: if blast.hit.allies { damage } else { 0.0 },
                        pools: PoolKinds::ALL,
                        knockback: None,
                    });
                }
            }
        }
        step.end = Some(self.finish());
        Ok(())
    }

    fn finish(&mut self) -> FlightEnd {
        self.ended = true;
        FlightEnd {
            point: self.position,
            exploded: self.exploded,
            travelled: self.travelled,
            knockback: None,
        }
    }

    /// Its explosion on its shooter's own body at `own`, once it exploded
    /// and when it sees him ([`Self::in_sight`]): the blast's damage at the
    /// body's distance times the explosion's self-damage scale, and its
    /// push ([`Self::push_at`]) times the explosion's self-push scale
    /// ([`lucy_script::weapons::Blast::self_knockback`]; none without one),
    /// only while the body is inside the explosion's damage rings, the
    /// outer radius left out: the client's own push (`0x7FF789A433F0`)
    /// gives nothing past the last ring whose radius the distance is below.
    /// Assumption: the client measures that distance from the sight rays'
    /// origin to the body's axis less its radius; the server measures it
    /// as it does the damage's. Beyond Python, which never hurt or pushed
    /// the shooter.
    pub fn own_blast(
        &self,
        own: &TargetPose,
        mut wall: impl MapRay,
    ) -> Result<Option<OwnBlast>, IndexError> {
        let Some(blast) = self.ballistics.blast.as_ref().filter(|_| self.exploded) else {
            return Ok(None);
        };
        let distance = own.surface_distance(self.position);
        let amount = if blast.aura.is_some() {
            0.0
        } else {
            blast.hit.amount.max(0.0)
        };
        let damage = amount * blast.multiplier(distance) * blast.self_damage;
        let inside = blast.rings.iter().any(|&(radius, _)| distance < radius);
        let knockback = inside
            .then(|| self.push_at(own, blast.self_knockback))
            .flatten();
        if !(damage > 0.0 || knockback.is_some()) || !self.in_sight(own, &mut wall)? {
            return Ok(None);
        }
        Ok(Some(OwnBlast {
            distance,
            damage,
            loadout: blast.hit.loadout,
            tags: blast.hit.tags,
            direction: self.blast_line(own),
            knockback,
        }))
    }

    /// The aura its explosion puts on a body at `pose` (Biotic Grenade's
    /// [`lucy_script::weapons::Blast::aura`]), once it exploded: when the
    /// body is within its rings and in its sight ([`Self::in_sight`]).
    pub fn blast_aura(
        &self,
        pose: &TargetPose,
        mut wall: impl MapRay,
    ) -> Result<Option<u64>, IndexError> {
        let Some((blast, aura)) = self
            .ballistics
            .blast
            .as_ref()
            .filter(|_| self.exploded)
            .and_then(|blast| Some((blast, blast.aura?)))
        else {
            return Ok(None);
        };
        let reached = blast.multiplier(pose.surface_distance(self.position)) > 0.0
            && self.in_sight(pose, &mut wall)?;
        Ok(reached.then_some(aura))
    }

    /// Its explosion's push on a body at `pose`, once it exploded and when
    /// it sees the body ([`Self::in_sight`]): [`Self::push_at`], whole.
    pub fn blast_push(
        &self,
        pose: &TargetPose,
        mut wall: impl MapRay,
    ) -> Result<Option<Vec3>, IndexError> {
        let Some(push) = self.push_at(pose, 1.0) else {
            return Ok(None);
        };
        Ok(self.in_sight(pose, &mut wall)?.then_some(push))
    }

    /// Its explosion's push on a body at `pose` (none before it exploded),
    /// times `scale` (the explosion's self-push scale for its shooter, 1
    /// for others): the client's formula ([`lucy_script::weapons::Knockback::push`],
    /// `0x7FF789C7B3C0`) along the line from the explosion to the body's
    /// centre (half its height above the feet; along the projectile's
    /// flight when they meet), at the body's distance.
    fn push_at(&self, pose: &TargetPose, scale: f64) -> Option<Vec3> {
        let blast = self.ballistics.blast.as_ref().filter(|_| self.exploded)?;
        if scale <= 0.0 {
            return None;
        }
        let distance = pose.surface_distance(self.position);
        blast
            .knockback
            .as_ref()?
            .push(self.blast_line(pose), distance, scale)
    }

    /// Whether its explosion sees a body at `pose`, as the client's own push
    /// tests its shooter (`0x7FF789A433F0`): a ray of the explosion's sight
    /// profile ([`lucy_script::weapons::Blast::sight`]) from 0.2 m back along
    /// its flight ([`SIGHT_BACK`]) to the body's centre (half its height
    /// above the feet) meets no map collision, or failing that one to the
    /// point of the body's axis at the origin's height (between its feet and
    /// its top). An explosion without the test sees every body.
    /// Assumption: the server's damage, other bodies' pushes and auras take
    /// the same test as that push (no client code deals them; walls stopping
    /// explosions is the public rule).
    fn in_sight(&self, pose: &TargetPose, wall: &mut impl MapRay) -> Result<bool, IndexError> {
        let Some(profile) = self.ballistics.blast.as_ref().and_then(|blast| blast.sight) else {
            return Ok(true);
        };
        let heading = self.heading();
        let origin: Vec3 =
            std::array::from_fn(|axis| self.position[axis] - SIGHT_BACK * heading[axis]);
        let [x, y, z] = pose.feet;
        let centre = [x, y + pose.height / 2.0, z];
        let level = [x, origin[1].clamp(y, y + pose.height), z];
        for point in [centre, level] {
            let line: Vec3 = std::array::from_fn(|axis| point[axis] - origin[axis]);
            let reach = dot(line, line).sqrt();
            if reach < 1e-6 {
                return Ok(true);
            }
            let direction = line.map(|part| part / reach);
            if wall(origin, direction, reach, Some(profile), MapShape::Ray)?
                .is_none_or(|hit| hit.distance >= reach)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The unit direction of component-50 velocity, including gravity.
    fn heading(&self) -> Vec3 {
        let velocity = self.velocity.map(f64::from);
        let length = dot(velocity, velocity).sqrt();
        if length > 0.0 {
            velocity.map(|part| part / length)
        } else {
            [0.0, 0.0, 1.0]
        }
    }

    /// The ability its explosion is (its blast's health change's loadout).
    pub fn blast_loadout(&self) -> Option<u64> {
        self.ballistics.blast.as_ref()?.hit.loadout
    }

    /// The unit line from where it is to the centre of a body at `pose`
    /// (half its height above the feet); along its flight when they meet.
    fn blast_line(&self, pose: &TargetPose) -> Vec3 {
        let centre = [pose.feet[0], pose.feet[1] + pose.height / 2.0, pose.feet[2]];
        let line: [f64; 3] = std::array::from_fn(|axis| centre[axis] - self.position[axis]);
        [line, self.heading()]
            .into_iter()
            .find_map(|[x, y, z]| {
                let length = x.hypot(y).hypot(z);
                (length > 0.0).then_some([x / length, y / length, z / length])
            })
            .unwrap_or_default()
    }
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn dot32(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] * b[0] + a[1] * b[1]) + a[2] * b[2]
}

fn pose_of(targets: &[ActorTarget], entity: u32) -> Option<&TargetPose> {
    targets
        .iter()
        .find(|target| target.entity == entity)
        .map(|target| &target.pose)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_physics::collision::index::{SceneTriangle, TriangleIndex};
    use lucy_script::weapons::{
        ActorRadii, BLAST_SIGHT_PROFILE, Blast, DamageFalloff, DamageTags, HitDefinition,
        Knockback, PhysicalImpact, Stick,
    };

    fn enemies(targets: &[(u32, TargetPose)]) -> Vec<ActorTarget> {
        targets
            .iter()
            .map(|(entity, pose)| ActorTarget {
                entity: *entity,
                pose: pose.clone(),
                relation: crate::hitscan::TargetRelation::Enemy,
            })
            .collect()
    }

    fn pulse_stick() -> Stick {
        Stick {
            surfaces: [true; 3],
            body: true,
            modifier_2829d9bf: Some(false),
            max_attachments: 1,
            release_threshold: 0,
            pause_lifetime: false,
            lifetime_cap: 1.0,
            hold: 999.0,
            map_normal_offset: 0.0,
            direction_offset: 0.0,
            release_on_dead: true,
            align_normal: true,
            ceiling_normal: -std::f64::consts::FRAC_1_SQRT_2,
            floor_normal: std::f64::consts::FRAC_1_SQRT_2,
        }
    }

    const LOADOUT: u64 = 0x0b90_0000_0000_008e;
    const TICK: f64 = MOTION_TICK as f64;

    /// Independent C7FC80 f32 accumulation for collision-free straight
    /// segments only; no flight deadlines, contact selection or bounce.
    fn linear_motion(
        origin: Vec3,
        velocity: [f32; 3],
        frames: u32,
        fraction: f32,
    ) -> (Vec3, f64, f64) {
        linear_scaled_motion(origin, velocity, 1.0, frames, fraction)
    }

    fn linear_scaled_motion(
        origin: Vec3,
        velocity: [f32; 3],
        scale: f32,
        frames: u32,
        fraction: f32,
    ) -> (Vec3, f64, f64) {
        let mut point = origin.map(|part| part as f32);
        let mut seconds = 0.0;
        let mut distance = 0.0_f32;
        for fraction in (0..frames)
            .map(|_| 1.0)
            .chain((fraction > 0.0).then_some(fraction))
        {
            let next: [f32; 3] =
                std::array::from_fn(|axis| point[axis] + (velocity[axis] * MOTION_TICK) * scale);
            let delta: [f32; 3] = std::array::from_fn(|axis| next[axis] - point[axis]);
            let length = ((delta[0] * delta[0] + delta[1] * delta[1]) + delta[2] * delta[2]).sqrt();
            point = std::array::from_fn(|axis| point[axis] + delta[axis] * fraction);
            seconds += f64::from(MOTION_TICK * fraction);
            distance += length * fraction;
        }
        (point.map(f64::from), seconds, f64::from(distance))
    }

    fn lifetime_motion(speed: f32, lifetime: f32, frames: u32) -> (Vec3, f64, f64) {
        let fraction = (lifetime - frames as f32 * MOTION_TICK) / MOTION_TICK;
        linear_motion([0.0; 3], [0.0, 0.0, speed], frames - 1, fraction)
    }

    fn straight_contact(
        origin: Vec3,
        speed: f32,
        frames: u32,
        coordinate: f64,
    ) -> (Vec3, f64, f64) {
        let (start, _, _) = linear_motion(origin, [0.0, 0.0, speed], frames, 0.0);
        let next = start[2] as f32 + speed * MOTION_TICK;
        let fraction = ((coordinate - start[2]) / f64::from(next - start[2] as f32)) as f32;
        linear_motion(origin, [0.0, 0.0, speed], frames, fraction)
    }

    #[test]
    fn gravity_precedes_position_and_clips_velocity_with_the_endpoint() {
        let vy = -12.25_f32 * MOTION_TICK;
        let trial_y = 1.0_f32 + vy * MOTION_TICK;
        let dy = trial_y - 1.0;
        let dz = 10.0_f32 * MOTION_TICK;
        let half_range = (dy * dy + dz * dz).sqrt() * 0.5;
        for (clip_lifetime, clip_range) in [(false, false), (true, false), (false, true)] {
            let mut flight = ProjectileFlight::new(
                ProjectileBallistics {
                    speed: 10.0,
                    gravity: 12.25,
                    lifetime: if clip_lifetime {
                        f64::from(1.5 * MOTION_TICK)
                    } else {
                        10.0
                    },
                    range: clip_range.then_some(f64::from(half_range)),
                    blast: None,
                    ..helix()
                },
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                Some(1000),
            )
            .unwrap();
            let step = flight.advance(1001, &[], |_, _| true, no_wall).unwrap();
            assert!(
                step.contacts.is_empty(),
                "range/lifetime clipping is not a contact"
            );
            // C8042A..C804AD: trial velocity first, then endpoint;
            // C82C80 interpolates BOTH from their pre-step values.
            let fraction = if clip_lifetime {
                (1.5 * MOTION_TICK - MOTION_TICK) / MOTION_TICK
            } else if clip_range {
                half_range / (dy * dy + dz * dz).sqrt()
            } else {
                1.0
            };
            assert_eq!(flight.velocity, [0.0, vy * fraction, 10.0]);
            assert_eq!(
                flight.position(),
                [
                    0.0,
                    f64::from(1.0 + (trial_y - 1.0) * fraction),
                    f64::from((10.0 * MOTION_TICK) * fraction),
                ]
            );
            assert_eq!(step.end.is_some(), fraction < 1.0);
        }
    }

    #[test]
    fn point_sphere_equality_keeps_point_time_and_backs_off_only_the_centre() {
        let witness = [0.0, 1.0, 1.0];
        let query = |_: Vec3, _: Vec3, _: f64, radius: f64| {
            Ok(Some(WallHit {
                distance: if radius == 0.0 { 1.0 } else { 0.9 },
                point: witness,
                normal: [0.0, 0.0, -1.0],
                entity: 0,
                node: 0,
            }))
        };
        let (distance, met) = contact(
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            2.0,
            ActorRadii::default(),
            0.1,
            &[],
            None,
            &[],
            |_| true,
            |radius| query([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 2.0, radius),
        )
        .unwrap()
        .unwrap();
        // C85500: f32(.9 + .1) == f32(1), so the initial point wins.
        assert_eq!(distance, 1.0);
        let Contact::Map { hit, radius } = met else {
            panic!("point hit must win the equal sphere query");
        };
        assert_eq!((hit.point, radius), (witness, 0.0));

        for coordinate in [1.0_f32, 0.004] {
            let mut flight = ProjectileFlight::new(
                ProjectileBallistics {
                    speed: 125.0,
                    map_radius: if coordinate == 1.0 { 0.1 } else { 0.0 },
                    blast: None,
                    ..helix()
                },
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                Some(1000),
            )
            .unwrap();
            let end = flight
                .advance(
                    1001,
                    &[],
                    |_, _| true,
                    |_, _, _, _, shape| {
                        Ok(Some(WallHit {
                            distance: f64::from(match shape {
                                MapShape::ProjectilePoint => coordinate,
                                MapShape::Sphere(_) => coordinate - 0.1,
                                MapShape::Ray => {
                                    panic!("a blast-free projectile casts no sight ray")
                                }
                            }),
                            point: [0.0, 1.0, f64::from(coordinate)],
                            entity: 0,
                            node: 0,
                            normal: [0.0, 0.0, -1.0],
                        }))
                    },
                )
                .unwrap()
                .end
                .unwrap();
            let expected = if coordinate >= 0.005 {
                coordinate - 0.005
            } else {
                0.0
            };
            assert_eq!(end.point, [0.0, 1.0, f64::from(expected)]);
            assert_eq!(
                end.travelled,
                straight_contact([0.0, 1.0, 0.0], 125.0, 0, f64::from(coordinate)).1
            );
        }
    }

    #[test]
    fn bounce_push_uses_radius_and_actual_obstacle_witness() {
        use lucy_script::weapons::Bounce;
        for (radius, separation) in [(0.0_f32, 0.0_f32), (0.1, 0.09), (0.1, 0.1), (0.2, 0.09)] {
            let mut flight = ProjectileFlight::new(
                ProjectileBallistics {
                    speed: 10.0,
                    bounce: Some(Bounce {
                        count: 99,
                        bounces: [true; 3],
                        ends: [false; 3],
                        restitution: 0.5,
                        tangent_deceleration: 0.0,
                        tangent_scale: 1.0,
                        ceiling: -0.7,
                        floor: 0.7,
                    }),
                    ..helix()
                },
                [0.0, f64::from(separation), 0.0],
                [0.0, -1.0, 0.0],
                Some(1000),
            )
            .unwrap();
            assert!(flight.bounce(
                WallHit {
                    distance: 0.0,
                    point: [0.0; 3],
                    normal: [0.0, 1.0, 0.0],
                    entity: 0,
                    node: 0,
                },
                f64::from(radius),
                0.0,
            ));
            // C87C27..C87C7E: max(1 mm, radius - |centre-witness| - 2.5 mm).
            let push = (radius - separation - 0.0025).max(0.0).max(0.001);
            assert_eq!(flight.position(), [0.0, f64::from(separation + push), 0.0]);
            assert_eq!(flight.velocity, [0.0, 5.0, 0.0]);
        }
    }

    #[test]
    fn outward_zero_fraction_overlaps_push_without_flipping_velocity() {
        let mut flight = ProjectileFlight::new(
            junkrat_grenade(),
            [54.5654296875, 1.0059988498687744, 42.19281768798828],
            [0.0, 1.0, 0.0],
            Some(4619),
        )
        .unwrap();
        let velocity = [0.0, 6.337_564_f32, 0.0];
        flight.velocity = velocity;
        let hit = WallHit {
            distance: 0.0,
            point: [54.5654296875, 1.0099987983703613, 42.19281768798828],
            normal: [0.0, f64::from(1.000_000_1_f32), 0.0],
            entity: 0,
            node: 0,
        };
        // Two actual C87B80 entries at frame4752, after its point hit:
        // ~93.5 mm then ~8 mm, with positive velocity unchanged.
        for expected_y in [1.099_498_9_f32, 1.107_498_8_f32] {
            assert!(flight.bounce(hit, 0.1, 0.0));
            assert_eq!(flight.position()[1], f64::from(expected_y));
            assert_eq!(flight.velocity, velocity);
        }
        let position = flight.position();
        assert!(flight.bounce(hit, 0.1, 0.5));
        assert_eq!(flight.position(), position);
        assert_eq!(flight.velocity, velocity);
    }

    #[test]
    fn contact_interpolates_velocity_before_bouncing_and_flies_the_remainder() {
        use lucy_script::weapons::Bounce;
        let wall_z = (10.0_f32 * MOTION_TICK) * 0.5;
        let world = wall_at(f64::from(wall_z));
        let mut flight = ProjectileFlight::new(
            ProjectileBallistics {
                speed: 10.0,
                gravity: 12.25,
                blast: None,
                bounce: Some(Bounce {
                    count: 99,
                    bounces: [true; 3],
                    ends: [false; 3],
                    restitution: 0.5,
                    tangent_deceleration: 0.0,
                    tangent_scale: 1.0,
                    ceiling: -0.7,
                    floor: 0.7,
                }),
                ..helix()
            },
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            Some(1000),
        )
        .unwrap();
        assert!(
            flight
                .advance(1001, &[], |_, _| true, cast(&world))
                .unwrap()
                .end
                .is_none()
        );
        // C7FC80 rolls trial velocity back by the hit fraction .5.
        // C87B80 reflects z; the remaining .5 frame applies gravity again.
        let trial_vy = -12.25_f32 * MOTION_TICK;
        let dy = (1.0_f32 + trial_vy * MOTION_TICK) - 1.0;
        let dz = 10.0_f32 * MOTION_TICK;
        let impact_y = 1.0_f32 + dy * 0.5;
        let moved_y = impact_y - 1.0;
        let moved_z = dz * 0.5;
        let moved = (moved_y * moved_y + moved_z * moved_z).sqrt();
        let centre_y = impact_y - moved_y / moved * 0.005;
        let centre_z = (moved_z - moved_z / moved * 0.005) - 0.001;
        let half = 0.5 * MOTION_TICK;
        let vy = trial_vy * 0.5 - half * 12.25;
        assert_eq!(flight.velocity, [0.0, vy, -5.0]);
        assert_eq!(
            flight.position(),
            [
                0.0,
                f64::from(centre_y + vy * half),
                f64::from(centre_z - 5.0 * half)
            ]
        );
        assert_eq!(flight.travelled, 2.0 * f64::from(half));
        assert_eq!(flight.bounces, 1);
    }

    #[test]
    fn an_expiry_burst_keeps_command_frame_separate_from_clipped_age() {
        let mut shell = scrap_shell(1000);
        shell.set_owner_frame(1000);
        shell.advance(1000, &[], |_, _| true, no_wall).unwrap();
        let end = shell
            .advance(1020, &[], |_, _| true, no_wall)
            .unwrap()
            .end
            .unwrap();
        let physical = lifetime_motion(60.0, 0.15, 9).1;
        assert!((end.travelled - physical).abs() < 1e-12);
        assert_eq!(shell.owner_impact_frame(), Some(1009));
        let mut children: Vec<_> = shell.take_expiry_children().collect();
        let config = scrap_shell(1000).expiry_volley.unwrap().volley;
        let expected = crate::weapon_spread::ring_directions(
            [0.0, 0.0, 1.0],
            config.count,
            config.rings.as_ref().unwrap(),
            // A34ED0 iterates intermediate frames (A3512A/A35370).
            // C80853 expires at1009; C89250 must NOT seed at target1020.
            crate::weapon_spread::expiry_seed(1009, 0xa012_3456),
            0,
        );
        assert_eq!(
            children
                .iter()
                .map(|child| child.velocity)
                .collect::<Vec<_>>(),
            expected
                .into_iter()
                .map(|direction| direction.map(|part| part as f32 * 80.0))
                .collect::<Vec<_>>()
        );
        for child in &mut children {
            assert_eq!(child.last_tick, Some(1009));
            assert_eq!(child.owner_impact_frame(), Some(1009));
            let expected = linear_motion(child.position(), child.velocity, 11, 0.0).2;
            assert!(
                child
                    .advance(1020, &[], |_, _| true, no_wall)
                    .unwrap()
                    .end
                    .is_none()
            );
            assert_eq!(child.frame_age, 11);
            assert_eq!(child.owner_impact_frame(), Some(1020));
            assert_eq!(child.flown, expected);
        }
    }

    /// `01C6` st12's 60 m/s shell and its evaluated native expiry child:
    /// st66 sets #230 = 8°, st70 sets #476 = 6.6. No explosion ring.
    fn scrap_shell(frame: u32) -> ProjectileFlight {
        let child = ProjectileBallistics {
            speed: 80.0,
            lifetime: 5.0,
            range: Some(100.0),
            definition: Some(0x0400_0000_0000_029a),
            direct: Some(HitDefinition {
                falloff: Some(DamageFalloff {
                    start: 15.0,
                    end: 30.0,
                    floor: 0.3,
                }),
                ..hit(6.6)
            }),
            blast: None,
            ..helix()
        };
        let shell = ProjectileBallistics {
            speed: 60.0,
            lifetime: f64::from(0.15_f32),
            range: Some(100.0),
            definition: Some(0x0400_0000_0000_0295),
            direct: Some(hit(50.0)),
            blast: None,
            ..helix()
        };
        let mut flight =
            ProjectileFlight::new(shell, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(frame)).unwrap();
        flight.set_expiry_volley(
            Box::new(ExpiryVolley {
                ballistics: child,
                count: 25,
                rings: Some(lucy_script::weapons::PelletRings {
                    spread: 8.0,
                    jitter: 0.6,
                    roll: Some(0.0),
                    rows: vec![(0.0, 1), (0.3, 5), (0.6, 10), (1.0, 9)],
                    aspect: 1.0,
                }),
                fan: None,
                lift: 0.0,
                cone: 0.0,
                aim: [[180.0; 2], [0.0; 2], [0.0; 2], [0.0; 2]],
                inherit_velocity: [0.0; 2],
            }),
            0xa012_3456,
            frame,
        );
        flight
    }

    /// The entity a flight leaves goes with its first contact that ends or
    /// sticks it, once; a bounce or a pass keeps it.
    #[test]
    fn a_flight_leaves_its_entity_once_at_the_first_contact_that_ends_or_sticks_it() {
        let impact = ProjectileImpactCreation {
            recipe: Arc::new(ProjectileImpactSpawn {
                source: lucy_script::vm::Site {
                    entity: 0xa000_0101,
                    instance: 1,
                    graph: 0x09ba,
                    node: Some(7),
                },
                definition: 0x0400_0000_0000_103a,
                graph: Some(0x09bb),
                variables: Default::default(),
                native_fields: Default::default(),
            }),
            hero: 0x02e0_0000_0000_0065,
            team: 2,
            owner: 0xa000_0100,
        };
        let mut flight =
            ProjectileFlight::new(helix(), [0.0; 3], [0.0, 0.0, 1.0], Some(0)).unwrap();
        flight.set_impact_spawn(impact.clone());
        let contact = |disposition| FlightContact {
            frame: 7,
            centre: [1.0, 2.0, 3.0],
            kind: ContactKind::Map {
                witness: [1.0, 1.9, 3.0],
                normal: [0.0, 1.0, 0.0],
                entity: 0,
                node: 0,
            },
            disposition,
        };
        assert_eq!(
            flight.take_impact_spawn(&contact(ContactDisposition::Bounce)),
            None
        );
        assert_eq!(
            flight.take_impact_spawn(&contact(ContactDisposition::Continue)),
            None
        );
        assert_eq!(
            flight.take_impact_spawn(&contact(ContactDisposition::Stick)),
            Some(impact)
        );
        assert_eq!(
            flight.take_impact_spawn(&contact(ContactDisposition::End)),
            None
        );
    }

    #[test]
    fn an_expiry_volley_releases_independent_child_flights_once() {
        let frame = 1000;
        let mut shell = scrap_shell(frame);
        let boost = CombatMod {
            kind: lucy_script::vm::DAMAGE_DEALT,
            value: 0.5,
            multiplies: false,
            required: Vec::new(),
            exempt: Vec::new(),
            added: Vec::new(),
            owner: 0xa000_0101,
            credit: 0xa000_0201,
            identifier: lucy_script::wire::Value::Null,
            capped: false,
            party: None,
        };
        shell.launch(|| vec![boost.clone()]);
        for tick in frame..frame + 9 {
            assert!(
                shell
                    .advance(tick, &[], |_, _| true, no_wall)
                    .unwrap()
                    .end
                    .is_none()
            );
            assert_eq!(shell.take_expiry_children().count(), 0);
        }
        let tick = frame + 9;
        let end = shell
            .advance(tick, &[], |_, _| true, no_wall)
            .unwrap()
            .end
            .unwrap();
        // Creation counts toward the deadline without moving. Eight
        // complete physical steps, then the ninth frame's f32 remainder.
        let (point, physical, _) = lifetime_motion(60.0, 0.15, 9);
        assert!((end.travelled - physical).abs() < 1e-12);
        assert_eq!(end.point[2], point[2]);
        assert!(!end.exploded);
        let mut children: Vec<_> = shell.take_expiry_children().collect();
        assert_eq!(children.len(), 25);
        assert_eq!(shell.take_expiry_children().count(), 0);
        assert_eq!(
            shell.advance(tick + 1, &[], |_, _| true, no_wall).unwrap(),
            FlightStep::default()
        );
        assert_eq!(shell.take_expiry_children().count(), 0);
        assert!(children.iter().all(|child| {
            child.position() == end.point
                && child.definition() == Some(0x0400_0000_0000_029a)
                && child.direct().unwrap().amount == 6.6
                && child.flown == 0.0
        }));
        // A child's falloff starts at its own origin, not the parent's
        // accumulated path.
        let direct = children[0].direct().unwrap();
        assert_eq!(direct.damage_at(15.0, false), 6.6);
        assert_eq!(direct.damage_at(30.0, false), 6.6 * 0.3);
        let captured = children[0].launch_modifiers().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(
            (captured[0].value, captured[0].credit),
            (boost.value, boost.credit)
        );
        assert!(std::ptr::eq(
            captured.as_ptr(),
            children[1].launch_modifiers().unwrap().as_ptr(),
        ));
        let expected = crate::weapon_spread::ring_directions(
            [0.0, 0.0, 1.0],
            25,
            scrap_shell(frame)
                .expiry_volley
                .as_ref()
                .unwrap()
                .volley
                .rings
                .as_ref()
                .unwrap(),
            crate::weapon_spread::expiry_seed(frame + 9, 0xa012_3456),
            0,
        );
        assert_eq!(
            children
                .iter()
                .map(|child| child.velocity)
                .collect::<Vec<_>>(),
            expected
                .into_iter()
                .map(|direction| direction.map(|part| part as f32 * 80.0))
                .collect::<Vec<_>>()
        );
        let target = [(7, target(0.0, 10.5))];
        let mut damage = 0.0;
        for child in &mut children {
            // The parent's release does not release these children. Nor
            // does a later boost replace the parent's captured modifiers.
            child.launch(|| panic!("a child must inherit the launch capture"));
            assert_eq!(
                child
                    .advance(tick, &enemies(&target), |_, _| true, no_wall)
                    .unwrap(),
                FlightStep::default()
            );
            // The burst is now at8.04 m, not9: the body at10.5 m is
            // beyond one 1.28 m child step, but within its second step.
            assert_eq!(
                child
                    .advance(tick + 1, &enemies(&target), |_, _| true, no_wall)
                    .unwrap(),
                FlightStep::default()
            );
            let step = child
                .advance(tick + 2, &enemies(&target), |_, _| true, no_wall)
                .unwrap();
            assert_eq!(step.impacts.len(), 1);
            damage += step.impacts[0].damage;
        }
        assert!((damage - 25.0 * 6.6).abs() < 1e-9);
    }

    #[test]
    fn a_shell_hit_releases_no_expiry_children() {
        let mut shell = scrap_shell(1000);
        let targets = [(7, target(0.0, 5.0))];
        let hit = (1000..1010)
            .find_map(|tick| {
                let step = shell
                    .advance(tick, &enemies(&targets), |_, _| true, no_wall)
                    .unwrap();
                step.end.map(|end| (tick, step.impacts, end))
            })
            .unwrap();
        assert_eq!(hit.1.len(), 1);
        assert_eq!(hit.1[0].damage, 50.0);
        assert!(hit.2.travelled < 0.15);
        assert_eq!(shell.take_expiry_children().count(), 0);
        assert_eq!(
            shell
                .advance(hit.0 + 100, &[], |_, _| true, no_wall)
                .unwrap(),
            FlightStep::default()
        );
        assert_eq!(shell.take_expiry_children().count(), 0);
    }

    fn hit(amount: f64) -> HitDefinition {
        HitDefinition {
            physical: PhysicalImpact::NONE,
            amount,
            loadout: Some(LOADOUT),
            critical: 1.0,
            falloff: None,
            tags: DamageTags::NONE,
            allies: false,
            damage: true,
            filter: None,
            aura: None,
            knockback: None,
        }
    }

    /// Soldier: 76's Helix Rocket as graph `0254` node 35 has it, swept as
    /// a point (its 0.2 m radius: `a_projectile_meets_bodies_by_its_radius`).
    fn helix() -> ProjectileBallistics {
        ProjectileBallistics {
            speed: 50.0,
            lifetime: 2.0,
            range: None,
            definition: Some(0x0400_0000_0000_072c),
            direct: Some(hit(40.0)),
            blast: Some(Blast {
                hit: hit(80.0),
                on_expiry: false,
                rings: vec![(1.0, 1.0), (3.0, 0.5)],
                self_damage: 0.5,
                aura: None,
                sight: Some(BLAST_SIGHT_PROFILE),
                self_knockback: 1.0,
                knockback: Some(Knockback {
                    away: 4.0,
                    upward: 6.0,
                    lift: 0.0,
                    away_rings: vec![(0.5, 1.0), (3.0, 0.75)],
                    upward_rings: vec![(0.5, 1.0), (3.0, 0.25)],
                }),
            }),
            actor_radii: ActorRadii {
                enemy: 0.0,
                ally: 0.0,
            },
            body_continuations: 0,
            map_radius: 0.0,
            gravity: 0.0,
            stick: None,
            bounce: None,
            unmodelled: Vec::new(),
            landing: None,
            ray_profile: None,
        }
    }

    /// Tracer's Pulse Bomb as graph `0034` state 0 has it in the Practice
    /// Range: 15 m/s, 5 damage where it sticks, 350 within 2 m falling to
    /// ×0.2 at 4 m. Its gravity (30) is left out where a test aims straight.
    fn pulse_bomb(gravity: f64) -> ProjectileBallistics {
        ProjectileBallistics {
            speed: 15.0,
            lifetime: 5.0,
            range: None,
            definition: Some(0x0400_0000_0000_0045),
            direct: Some(hit(5.0)),
            blast: Some(Blast {
                hit: hit(350.0),
                on_expiry: false,
                rings: vec![(2.0, 1.0), (4.0, 0.2)],
                self_damage: 0.0,
                aura: None,
                sight: Some(BLAST_SIGHT_PROFILE),
                self_knockback: 1.0,
                knockback: None,
            }),
            actor_radii: ActorRadii {
                enemy: 0.0,
                ally: 0.0,
            },
            body_continuations: 0,
            map_radius: 0.0,
            gravity,
            stick: Some(pulse_stick()),
            bounce: None,
            landing: None,
            unmodelled: Vec::new(),
            ray_profile: None,
        }
    }

    fn target(x: f64, z: f64) -> TargetPose {
        TargetPose {
            feet: [x, 0.0, z],
            height: 2.0,
            radius: 0.5,
            eye: 1.55,
            yaw: 0.0,
            shapes: None,
        }
    }

    fn no_wall(
        _: Vec3,
        _: Vec3,
        _: f64,
        profile: Option<u64>,
        shape: MapShape,
    ) -> Result<Option<WallHit>, IndexError> {
        if profile == Some(BLAST_SIGHT_PROFILE) {
            assert_eq!(
                shape,
                MapShape::Ray,
                "explosion sight is always an exact point ray"
            );
        }
        Ok(None)
    }

    fn damage(step: &FlightStep) -> Vec<(u32, f64)> {
        step.impacts
            .iter()
            .map(|impact| (impact.entity, impact.damage))
            .collect()
    }

    /// A wall across the flight at `z`, from x −50 to 50 and y 0 to 50.
    fn wall_at(z: f64) -> TriangleIndex {
        let corner = |x: f64, y: f64| [x, y, z];
        TriangleIndex::new([
            SceneTriangle {
                vertices: [corner(-50.0, 0.0), corner(50.0, 0.0), corner(50.0, 50.0)],
                mask: 0x18,
                surface: 0,
            },
            SceneTriangle {
                vertices: [corner(-50.0, 0.0), corner(50.0, 50.0), corner(-50.0, 50.0)],
                mask: 0x18,
                surface: 0,
            },
        ])
        .unwrap()
    }

    /// A floor at y 0, x and z from −50 to 50.
    fn floor() -> TriangleIndex {
        TriangleIndex::new([
            SceneTriangle {
                vertices: [[-50.0, 0.0, -50.0], [50.0, 0.0, 50.0], [50.0, 0.0, -50.0]],
                mask: 0x18,
                surface: 0,
            },
            SceneTriangle {
                vertices: [[-50.0, 0.0, -50.0], [-50.0, 0.0, 50.0], [50.0, 0.0, 50.0]],
                mask: 0x18,
                surface: 0,
            },
        ])
        .unwrap()
    }

    fn cast(world: &TriangleIndex) -> impl MapRay + '_ {
        cast_category(world, 0x18)
    }

    fn cast_category(world: &TriangleIndex, category: u16) -> impl MapRay + '_ {
        move |origin, direction, reach, profile, shape| {
            if profile == Some(BLAST_SIGHT_PROFILE) {
                assert_eq!(
                    shape,
                    MapShape::Ray,
                    "explosion sight is always an exact point ray"
                );
            }
            match shape {
                MapShape::Ray | MapShape::ProjectilePoint => {
                    let hit = if shape == MapShape::Ray {
                        world.cast_ray(origin, direction, reach, category)
                    } else {
                        world.cast_ray_including_origin(origin, direction, reach, category)
                    };
                    hit.map(|hit| {
                        hit.map(|hit| WallHit {
                            distance: hit.distance,
                            point: hit.point,
                            normal: hit.normal,
                            entity: 0,
                            node: 0,
                        })
                    })
                }
                MapShape::Sphere(radius) => {
                    let end =
                        std::array::from_fn(|axis| (origin[axis] + direction[axis] * reach) as f32);
                    world
                        .sweep_sphere(origin.map(|part| part as f32), end, radius as f32, category)
                        .map(|hit| {
                            hit.map(|hit| WallHit {
                                distance: reach * f64::from(hit.fraction),
                                point: hit.point.map(f64::from),
                                normal: hit.normal.map(f64::from),
                                entity: 0,
                                node: 0,
                            })
                        })
                }
            }
        }
    }

    #[test]
    fn helix_sweeps_missed_ticks_and_applies_direct_damage_before_splash() {
        let targets = [
            (1, target(0.0, 3.0)),
            (2, target(2.5, 2.5)),
            (3, target(4.0, 2.5)),
        ];
        let mut flight =
            ProjectileFlight::new(helix(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        assert_eq!(
            flight
                .advance(1000, &enemies(&targets), |_, _| true, no_wall)
                .unwrap(),
            FlightStep::default()
        );
        assert_eq!(
            flight
                .advance(
                    1000,
                    &enemies(&targets),
                    |_, _| true,
                    |_, _, _, _, _| panic!("duplicate tick")
                )
                .unwrap(),
            FlightStep::default()
        );
        let step = flight
            .advance(1004, &enemies(&targets), |_, _| true, no_wall)
            .unwrap();
        let end = step.end.as_ref().unwrap();
        assert_eq!(end.point, [0.0, 1.0, 2.5]);
        let physical = straight_contact([0.0, 1.0, 0.0], 50.0, 3, 2.5).1;
        assert!((end.travelled - physical).abs() < 1e-12);
        assert!(end.exploded);
        assert_eq!(damage(&step), [(1, 40.0), (1, 80.0), (2, 60.0)]);
        assert!(
            step.impacts
                .iter()
                .all(|impact| impact.loadout == Some(LOADOUT) && !impact.critical)
        );
        assert_eq!(
            flight
                .advance(
                    1005,
                    &enemies(&targets),
                    |_, _| true,
                    |_, _, _, _, _| panic!("already ended")
                )
                .unwrap(),
            FlightStep::default()
        );
        // Absent blast versus a present, harmless blast: both still deal
        // their direct 40, but only the latter requests an explosion.
        for explodes in [false, true] {
            let mut ballistics = helix();
            if explodes {
                ballistics.blast.as_mut().unwrap().hit.amount = 0.0;
            } else {
                ballistics.blast = None;
            }
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                    .unwrap();
            let step = flight
                .advance(1004, &enemies(&targets), |_, _| true, no_wall)
                .unwrap();
            let end = step.end.as_ref().unwrap();
            assert_eq!(end.point, [0.0, 1.0, 2.5]);
            assert!((end.travelled - physical).abs() < 1e-12);
            assert_eq!(end.exploded, explodes);
            assert_eq!(damage(&step), [(1, 40.0)]);
        }
    }

    /// A Helix Rocket (radius 0.2 m) flying 0.6 m beside a body's axis
    /// strikes its capsule (radius 0.5) where the rocket's surface meets
    /// it; as a point it would pass by. A wall stops its centre. One whose
    /// sweep passes the bodies flies through one to the wall behind it.
    #[test]
    fn authored_body_budget_continues_once_per_actor_with_native_remainder() {
        // Fire Strike's pure-straight count999 class: several bodies in
        // one command frame, each accepted once despite overlapping them.
        let mut strike = ProjectileFlight::new(
            ProjectileBallistics {
                speed: 125.0,
                blast: None,
                body_continuations: 999,
                ..helix()
            },
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            Some(1000),
        )
        .unwrap();
        let actors = enemies(&[
            (1, target(0.0, 0.5)),
            (2, target(0.0, 1.0)),
            (3, target(0.0, 1.5)),
        ]);
        let step = strike.advance(1001, &actors, |_, _| true, no_wall).unwrap();
        assert!(step.end.is_none());
        assert_eq!(
            step.impacts
                .iter()
                .map(|hit| hit.entity)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(step.contacts.len(), 3);
        assert!(
            step.contacts
                .iter()
                .all(|contact| contact.disposition == ContactDisposition::Continue)
        );
        assert_eq!(strike.contact_history, [1, 2, 3]);
        assert!((strike.position()[2] - 2.0).abs() < 1e-6);

        // Ashe14FD's count50 map-bounce stage and Torb16DA's count20
        // impact-spawn stage must still terminate on the first body.
        // Parse the raw stages here, even when the empty authored block
        // has no modelled runtime payload, then exercise real flight.
        for (name, budget, stage) in [
            ("Ashe14FD", 50, "m_E365DB20"),
            ("Torb16DA", 20, "m_49CBA3BC"),
        ] {
            let mut fields = serde_json::json!({
                "m_projectileSpeed":125.0,"m_projectileLifetime":2.0,
                "m_6396149F":{"m_modifyHealth":{"m_amount":75.0},"m_B4454CD7":budget}
            });
            fields[stage] = serde_json::json!({});
            let node: lucy_script::graph::Node = serde_json::from_value(serde_json::json!({
                "pos":2,"class":"STUStatescriptStateWeaponVolley","uid":2,"rid":2,
                "remote":-1,"state":1,"client_only":false,"server_only":false,"fields":fields
            }))
            .unwrap();
            let ballistics = ProjectileBallistics::from_authored(&node, |value| {
                lucy_script::expr::evaluate(value, &mut lucy_script::expr::EmptyContext)
            })
            .unwrap()
            .unwrap();
            assert_eq!(ballistics.body_continuations, 0, "{name}");
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                    .unwrap();
            let step = flight
                .advance(
                    1001,
                    &enemies(&[(1, target(0.0, 1.0)), (2, target(0.0, 1.5))]),
                    |_, _| true,
                    no_wall,
                )
                .unwrap();
            assert!(step.end.is_some(), "{name}");
            assert_eq!(
                step.impacts
                    .iter()
                    .map(|hit| hit.entity)
                    .collect::<Vec<_>>(),
                [1],
                "{name}"
            );
            assert_eq!(step.contacts.len(), 1, "{name}");
            assert_eq!(
                step.contacts[0].disposition,
                ContactDisposition::End,
                "{name}"
            );
        }

        let mut flight = ProjectileFlight::new(
            ProjectileBallistics {
                speed: 125.0,
                blast: None,
                body_continuations: 1,
                ..helix()
            },
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            Some(1000),
        )
        .unwrap();
        let mut actors = enemies(&[(1, target(0.0, 1.0))]);
        let first = flight.advance(1001, &actors, |_, _| true, no_wall).unwrap();
        assert!(first.end.is_none());
        assert_eq!(
            first
                .impacts
                .iter()
                .map(|hit| hit.entity)
                .collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(first.contacts.len(), 1);
        assert_eq!(first.contacts[0].disposition, ContactDisposition::Continue);
        assert_eq!(first.contacts[0].centre, [0.0, 1.0, 0.5]);
        // The remainder leaves the first actor, rather than immediately
        // accepting that actor again at fraction zero.
        assert!((flight.position()[2] - 2.0).abs() < 1e-6);
        // Re-overlap that SAME body next frame: history persists across
        // frames too. Only the second distinct body can use the last hit.
        actors[0].pose.feet[2] = 2.0;
        actors.extend(enemies(&[(2, target(0.0, 3.0))]));
        let second = flight.advance(1002, &actors, |_, _| true, no_wall).unwrap();
        assert!(second.end.is_some());
        assert_eq!(
            second
                .impacts
                .iter()
                .map(|hit| hit.entity)
                .collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(second.contacts.len(), 1);
        assert_eq!(second.contacts[0].disposition, ContactDisposition::End);
        assert_eq!(second.contacts[0].centre, [0.0, 1.0, 2.5]);
        assert_eq!(flight.contact_history, [1, 2]);
    }

    #[test]
    fn a_projectile_meets_bodies_by_its_radius() {
        // Hip Ana uses the same relation passes as scoped contact: the
        // authored #10601 width expands only allies, not ordinary enemies.
        for width in [0.3_f32, 0.4_f32] {
            for relation in [
                crate::hitscan::TargetRelation::Enemy,
                crate::hitscan::TargetRelation::Ally,
            ] {
                let mut flight = ProjectileFlight::new(
                    ProjectileBallistics {
                        actor_radii: ActorRadii {
                            enemy: 0.0,
                            ally: f64::from(width),
                        },
                        blast: None,
                        ..helix()
                    },
                    [0.0, 1.0, 0.0],
                    [0.0, 0.0, 1.0],
                    Some(1000),
                )
                .unwrap();
                let target = ActorTarget {
                    entity: 7,
                    pose: target(0.75, 3.0),
                    relation,
                };
                let step = flight
                    .advance(1004, std::slice::from_ref(&target), |_, _| true, no_wall)
                    .unwrap();
                assert_eq!(
                    step.end.is_some(),
                    relation == crate::hitscan::TargetRelation::Ally
                );
                assert_eq!(
                    step.contacts.len(),
                    usize::from(relation == crate::hitscan::TargetRelation::Ally)
                );
                if let Some(contact) = step.contacts.first() {
                    assert!(matches!(contact.kind, ContactKind::Body { entity: 7, .. }));
                }
            }
        }
        let targets = [(1, target(0.6, 3.0))];
        let rocket = ProjectileBallistics {
            actor_radii: ActorRadii {
                enemy: 0.2,
                ally: 0.0,
            },
            ..helix()
        };
        let mut point =
            ProjectileFlight::new(helix(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000)).unwrap();
        assert!(
            point
                .advance(1004, &enemies(&targets), |_, _| true, no_wall)
                .unwrap()
                .impacts
                .is_empty()
        );
        let mut flight =
            ProjectileFlight::new(rocket.clone(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                .unwrap();
        let step = flight
            .advance(1004, &enemies(&targets), |_, _| true, no_wall)
            .unwrap();
        let end = step.end.as_ref().unwrap();
        // The centres are 0.7 m apart where they meet: 0.6 across, so
        // sqrt(0.49 - 0.36) along the flight before the body's axis.
        let met = 3.0 - (0.7f64 * 0.7 - 0.6 * 0.6).sqrt();
        let expected = straight_contact([0.0, 1.0, 0.0], 50.0, 3, met).0;
        assert!((end.point[2] - expected[2]).abs() < 1e-9, "{:?}", end.point);
        assert_eq!(step.impacts[0].entity, 1);
        assert_eq!(step.contacts.len(), 1);
        assert!(matches!(
            step.contacts[0].kind,
            ContactKind::Body { entity: 1, .. }
        ));
        assert_eq!(step.contacts[0].disposition, ContactDisposition::End);
        assert_eq!(step.impacts[0].damage, 40.0);

        let world = wall_at(2.0);
        let mut walled =
            ProjectileFlight::new(rocket, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000)).unwrap();
        let step = walled
            .advance(
                1004,
                &enemies(&[(1, target(0.0, 2.8))]),
                |_, _| true,
                cast(&world),
            )
            .unwrap();
        // C85FD1 backs the centre 5 mm off the point hit without
        // changing its witness or collision time.
        assert_eq!(
            step.end.as_ref().unwrap().point,
            [0.0, 1.0, f64::from(2.0_f32 - 0.005)]
        );
        assert!(step.impacts.is_empty(), "{step:?}");

        // Through the body on its axis to the wall 1 m behind it; the
        // explosion there still reaches the body, 0.5 m from its surface.
        let world = wall_at(4.0);
        let mut passing =
            ProjectileFlight::new(helix(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000)).unwrap();
        passing.pass_bodies();
        let step = passing
            .advance(
                1006,
                &enemies(&[(1, target(0.0, 3.0))]),
                |_, _| true,
                cast(&world),
            )
            .unwrap();
        // CECE40 admits the next frame's tiny positive point hit:
        // after five native f32 steps, z=3.999999761581421. Its
        // remaining travel to the plane is <5 mm, so C85FD1 keeps START.
        let expected = linear_motion([0.0, 1.0, 0.0], [0.0, 0.0, 50.0], 5, 0.0).0;
        assert_eq!(step.end.as_ref().unwrap().point, expected);
        assert_eq!(damage(&step), [(1, 80.0)]);
    }

    /// The wall wins over the body behind it, and stops the explosion: the
    /// body beyond it takes nothing (where Python's splash reached it for
    /// 70), the one beside the burst on this side its 80.
    #[test]
    fn walls_win_closer_impact_and_last_partial_tick_is_swept() {
        let world = wall_at(1.0);
        let mut flight =
            ProjectileFlight::new(helix(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000)).unwrap();
        let step = flight
            .advance(
                1002,
                &enemies(&[(1, target(0.0, 3.0)), (2, target(1.2, 0.2))]),
                |_, _| true,
                cast(&world),
            )
            .unwrap();
        assert_eq!(
            step.end.as_ref().unwrap().point,
            [0.0, 1.0, f64::from(1.0_f32 - 0.005)]
        );
        assert_eq!(damage(&step), [(2, 80.0)]);
        for explodes in [false, true] {
            let mut ballistics = helix();
            if explodes {
                ballistics.blast.as_mut().unwrap().hit.amount = 0.0;
            } else {
                ballistics.blast = None;
            }
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                    .unwrap();
            let step = flight
                .advance(
                    1002,
                    &enemies(&[(1, target(0.0, 3.0)), (2, target(1.2, 0.2))]),
                    |_, _| true,
                    cast(&world),
                )
                .unwrap();
            let end = step.end.as_ref().unwrap();
            assert_eq!(end.point, [0.0, 1.0, f64::from(1.0_f32 - 0.005)]);
            let physical = straight_contact([0.0, 1.0, 0.0], 50.0, 1, 1.0).1;
            assert!((end.travelled - physical).abs() < 1e-12);
            assert_eq!(end.exploded, explodes);
            assert!(step.impacts.is_empty());
        }
        let short = ProjectileBallistics {
            // Creation consumes 16 ms without motion; 26 ms leaves a
            // final physical 10 ms sweep (C82C80's f32 lifetime cut).
            lifetime: f64::from(0.026_f32),
            ..helix()
        };
        let mut flight =
            ProjectileFlight::new(short.clone(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        let step = flight
            .advance(
                1000,
                &enemies(&[(1, target(0.0, 1.0))]),
                |_, _| true,
                no_wall,
            )
            .unwrap();
        let end = step.end.as_ref().unwrap();
        // C82C80 clips first; C85500 then fractions the shortened chord.
        let limit = (0.026_f32 - MOTION_TICK) / MOTION_TICK;
        let reach = (50.0 * MOTION_TICK) * limit;
        let physical = f64::from((MOTION_TICK * limit) * (0.5 / reach));
        assert_eq!((end.point[2], end.travelled), (0.5, physical));
        assert_eq!(step.impacts[0].damage, 40.0);
        let mut flight =
            ProjectileFlight::new(short, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        let step = flight
            .advance(
                1000,
                &enemies(&[(1, target(1.0, 1.0))]),
                |_, _| true,
                no_wall,
            )
            .unwrap();
        let end = step.end.as_ref().unwrap();
        let (point, partial, _) = lifetime_motion(50.0, 0.026, 1);
        assert_eq!((end.point[2], end.travelled), (point[2], partial));
        assert!(step.impacts.is_empty());

        // A finite lifetime shorter than the committed creation frame
        // expires at the next advance without constructor-side expiry.
        let short = ProjectileBallistics {
            lifetime: 0.01,
            ..helix()
        };
        let mut flight =
            ProjectileFlight::new(short, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000)).unwrap();
        assert_eq!(
            flight.advance(1000, &[], |_, _| true, no_wall).unwrap(),
            FlightStep::default()
        );
        let step = flight
            .advance(
                1001,
                &enemies(&[(1, target(0.0, 1.0))]),
                |_, _| true,
                no_wall,
            )
            .unwrap();
        let end = step.end.unwrap();
        assert_eq!((end.point, end.travelled), ([0.0, 1.0, 0.0], 0.0));
        assert!(step.impacts.is_empty());
    }

    /// Moira's Biotic Orb (`10E4` rid19: 20 m/s, 99 bounces off every kind
    /// of surface, restitution 1) fired at a wall 2 m ahead comes back at
    /// full speed: 10 ticks (0.16 s) fly 2 m to the wall, then 1.2 m back
    /// from 1 mm off it. A block whose floors don't bounce (Sombra's
    /// Translocator `0C19` st5) ends on the floor; one with no bounces left
    /// ends at the wall.
    #[test]
    fn a_bouncing_projectile_comes_back_off_the_wall() {
        use lucy_script::weapons::Bounce;
        let orb = |bounce| ProjectileBallistics {
            speed: 20.0,
            lifetime: 7.0,
            range: None,
            definition: Some(0x0400_0000_0000_1e61),
            direct: None,
            blast: None,
            actor_radii: ActorRadii {
                enemy: 0.0,
                ally: 0.0,
            },
            body_continuations: 0,
            map_radius: 0.0,
            gravity: 0.0,
            stick: None,
            bounce: Some(bounce),
            landing: None,
            unmodelled: Vec::new(),
            ray_profile: None,
        };
        let moira = Bounce {
            count: 99,
            bounces: [true; 3],
            ends: [false; 3],
            restitution: 1.0,
            tangent_deceleration: 0.0,
            tangent_scale: 1.0,
            ceiling: -std::f64::consts::FRAC_1_SQRT_2,
            floor: std::f64::consts::FRAC_1_SQRT_2,
        };
        let wall = wall_at(2.0);
        let mut flight =
            ProjectileFlight::new(orb(moira), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                .unwrap();
        let step = flight.advance(1010, &[], |_, _| true, cast(&wall)).unwrap();
        assert!(step.impacts.is_empty() && step.end.is_none());
        assert_eq!(step.contacts.len(), 1);
        assert_eq!(step.contacts[0].disposition, ContactDisposition::Bounce);
        assert!(
            (flight.position[2] - (2.0 - 0.005 - 0.001 - 1.2)).abs() < 1e-6,
            "{:?}",
            flight.position
        );
        assert_eq!(flight.velocity, [0.0, 0.0, -20.0]);

        let translocator = Bounce {
            bounces: [true, true, false],
            ..moira
        };
        let mut flight = ProjectileFlight::new(
            orb(translocator),
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            Some(1000),
        )
        .unwrap();
        let end = flight
            .advance(1010, &[], |_, _| true, cast(&floor()))
            .unwrap()
            .end;
        assert!((end.unwrap().point[1] - 0.005).abs() < 1e-6);

        let spent = Bounce { count: 0, ..moira };
        let mut flight =
            ProjectileFlight::new(orb(spent), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                .unwrap();
        let end = flight
            .advance(1010, &[], |_, _| true, cast(&wall))
            .unwrap()
            .end;
        assert!((end.unwrap().point[2] - f64::from(2.0_f32 - 0.005)).abs() < 1e-6);
    }

    /// A Helix Rocket fired straight down from the eye bursts on the floor
    /// at its shooter's feet: he takes half its 80 and goes up at the line's
    /// vertical part × 6 m/s (the client's push, `Knockback::push`), times
    /// the explosion's self-push scale (Pharah's 1.875; without the flag,
    /// none, the damage all the same). Fired level at a
    /// wall 1 m ahead, it pushes him back from the wall and down along the
    /// line from the burst to his centre, plus up, by the knockback rings
    /// at his distance; a body behind that wall it doesn't reach. A rocket
    /// that runs out of time doesn't explode and does nothing to him.
    #[test]
    fn a_helix_hurts_and_pushes_its_own_shooter() {
        let own = target(0.0, 0.0);
        let at_feet = |self_knockback| {
            let mut rocket = helix();
            rocket.blast.as_mut().unwrap().self_knockback = self_knockback;
            let mut flight =
                ProjectileFlight::new(rocket, [0.0, 1.55, 0.0], [0.0, -1.0, 0.0], Some(1000))
                    .unwrap();
            let step = flight
                .advance(1002, &[], |_, _| true, cast(&floor()))
                .unwrap();
            assert!((step.end.unwrap().point[1] - f64::from(0.005_f32)).abs() < 1e-9);
            flight.own_blast(&own, cast(&floor())).unwrap().unwrap()
        };
        let blast = at_feet(1.0);
        assert!(blast.distance < 1e-9);
        // Straight up the line's vertical part × 6 (`m_10399AE7`), times the
        // self-push scale; the push away has no ground part there.
        assert_eq!(
            (blast.damage, blast.loadout, blast.knockback),
            (40.0, Some(LOADOUT), Some([0.0, 6.0, 0.0]))
        );
        assert_eq!(at_feet(1.875).knockback, Some([0.0, 11.25, 0.0]));
        let unpushed = at_feet(0.0);
        assert_eq!((unpushed.damage, unpushed.knockback), (40.0, None));

        let wall = wall_at(1.0);
        let mut flight =
            ProjectileFlight::new(helix(), [0.0, 1.55, 0.0], [0.0, 0.0, 1.0], Some(1000)).unwrap();
        let step = flight.advance(1002, &[], |_, _| true, cast(&wall)).unwrap();
        let point = [0.0, f64::from(1.55_f32), f64::from(1.0_f32 - 0.005)];
        assert_eq!(step.end.unwrap().point, point);
        let blast = flight.own_blast(&own, cast(&wall)).unwrap().unwrap();
        // From the capsule's top end, 1.5 m up, less its radius.
        assert!((blast.distance - (point[2].hypot(point[1] - 1.5) - 0.5)).abs() < 1e-12);
        assert_eq!(blast.damage, 40.0);
        // C85FD1's 5 mm backoff changes both distance and push direction.
        // C7FC80 also stores the original eye height as f32.
        let down = point[1] - 1.0;
        let length = down.hypot(point[2]);
        let line = [0.0, -down / length, -point[2] / length];
        let expected = helix()
            .blast
            .unwrap()
            .knockback
            .unwrap()
            .push(line, blast.distance, 1.0);
        assert_eq!(blast.knockback, expected);
        let [x, y, z] = expected.unwrap();
        assert!(x == 0.0 && y == 0.0 && z < 0.0);
        assert_eq!(
            flight.own_blast(&target(0.0, 1.5), cast(&wall)).unwrap(),
            None
        );

        let short = ProjectileBallistics {
            lifetime: 0.01,
            ..helix()
        };
        let mut flight =
            ProjectileFlight::new(short, [0.0, 1.55, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        assert!(
            flight
                .advance(1000, &[], |_, _| true, no_wall)
                .unwrap()
                .end
                .is_some()
        );
        assert_eq!(flight.own_blast(&own, no_wall).unwrap(), None);
    }

    /// C7FC80's semi-implicit f32 arc, swept in chords even across missed
    /// command frames; C85FD1 backs the centre off the point witness.
    #[test]
    fn an_arc_lands_where_its_native_discrete_chord_meets_the_ground() {
        let grenade = ProjectileBallistics {
            speed: 20.0,
            gravity: 9.8,
            ..helix()
        };
        let ground = floor();
        let mut flight =
            ProjectileFlight::new(grenade, [0.0, 1.5, 0.0], [1.0, 0.0, 0.0], Some(1000)).unwrap();
        let mut end = None;
        let mut tick = 1000;
        while end.is_none() {
            tick += 3;
            end = flight
                .advance(tick, &[], |_, _| true, cast(&ground))
                .unwrap()
                .end;
        }
        let end = end.unwrap();
        // Thirty-four complete gravity-first frames precede the floor
        // crossing in frame35. Accumulate f32 state, not an analytic arc.
        let mut x = 0.0_f32;
        let mut y = 1.5_f32;
        let mut vy = 0.0_f32;
        for _ in 0..34 {
            vy -= MOTION_TICK * 9.8;
            x += 20.0 * MOTION_TICK;
            y += vy * MOTION_TICK;
        }
        vy -= MOTION_TICK * 9.8;
        let dx = (x + 20.0 * MOTION_TICK) - x;
        let dy = (y + vy * MOTION_TICK) - y;
        let fraction = (-f64::from(y) / f64::from(dy)) as f32;
        let impact_x = x + dx * fraction;
        let impact_y = y + dy * fraction;
        let moved_x = impact_x - x;
        let moved_y = impact_y - y;
        let length = (moved_x * moved_x + moved_y * moved_y).sqrt();
        let point = [
            f64::from(impact_x - moved_x / length * 0.005),
            f64::from(impact_y - moved_y / length * 0.005),
            0.0,
        ];
        let physical = 34.0 * TICK + f64::from(MOTION_TICK * fraction);
        assert!((end.travelled - physical).abs() < 1e-3, "{}", end.travelled);
        assert!((end.point[0] - point[0]).abs() < 0.02, "{:?}", end.point);
        assert!((end.point[1] - point[1]).abs() < 1e-9 && end.point[2] == 0.0);
        assert_eq!(tick, 1036);
    }

    /// The arc dips onto a short target that a straight shot passes over.
    #[test]
    fn an_arc_hits_a_target_below_its_line_of_fire() {
        let short = TargetPose {
            feet: [10.0, 0.0, 0.0],
            height: 0.9,
            radius: 0.3,
            eye: 0.7,
            yaw: 0.0,
            shapes: None,
        };
        let fly = |gravity| {
            let ballistics = ProjectileBallistics {
                speed: 20.0,
                lifetime: 0.7,
                gravity,
                blast: None,
                ..helix()
            };
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0, 1.5, 0.0], [1.0, 0.0, 0.0], Some(1000))
                    .unwrap();
            (1001..1100)
                .map(|tick| {
                    flight
                        .advance(tick, &enemies(&[(7, short.clone())]), |_, _| true, no_wall)
                        .unwrap()
                })
                .find(|step| step.end.is_some())
                .unwrap()
        };
        let straight = fly(0.0);
        assert!(straight.impacts.is_empty());
        // Creation consumes a deadline frame: 42 full physical steps,
        // then the native frame43 remainder, not .7 s of travel.
        let expected = lifetime_motion(20.0, 0.7, 43).0[2];
        assert!((straight.end.unwrap().point[0] - expected).abs() < 1e-9);
        let arc = fly(9.8);
        assert_eq!(damage(&arc), [(7, 40.0)]);
        let point = arc.end.unwrap().point;
        assert!(point[0] > 9.0 && point[0] < 10.0, "{point:?}");
        assert!(point[1] > 0.0 && point[1] < 0.9, "{point:?}");
    }

    /// A body with hit shapes is met by them: a bolt passing 0.4 m from its
    /// one 0.3 m sphere flies by, where the capsule (0.5 m) caught it; one
    /// at the sphere stops on its surface, and its blast there is at 0 m.
    /// A direct hit that scores headshots (2, as Genji's shuriken) doubles
    /// on a critical shape, and on the capsule at or above the eye less
    /// 0.2 m (1.35 m up), not below; the Helix Rocket's (1) never does.
    #[test]
    fn a_body_with_shapes_is_swept_and_blasted_by_its_shapes() {
        use crate::hitboxes::HitShape;
        let head = HitShape {
            a: [0.0, 1.0, 0.0],
            b: [0.0, 1.0, 0.0],
            radius: 0.3,
            critical: true,
            fixed: true,
        };
        let shaped = TargetPose {
            shapes: Some(crate::hitscan::HitShapes::Placed(vec![head].into())),
            ..target(5.0, 0.0)
        };
        let fly = |z, body: &TargetPose| {
            let mut flight =
                ProjectileFlight::new(helix(), [0.0, 1.0, z], [1.0, 0.0, 0.0], Some(1000)).unwrap();
            (1001..1200)
                .map(|tick| {
                    flight
                        .advance(tick, &enemies(&[(4, body.clone())]), |_, _| true, no_wall)
                        .unwrap()
                })
                .find(|step| step.end.is_some())
                .unwrap()
        };
        assert_eq!(damage(&fly(0.4, &target(5.0, 0.0))), [(4, 40.0), (4, 80.0)]);
        let by = fly(0.4, &shaped);
        assert!(by.impacts.is_empty());
        // C7B1E0's frame125 cut: 124 physical steps plus its f32
        // remainder, not speed times the full two-second lifetime.
        let expected = lifetime_motion(50.0, 2.0, 125).0[2];
        assert!((by.end.unwrap().point[0] - expected).abs() < 1e-9);
        let struck = fly(0.0, &shaped);
        assert_eq!(damage(&struck), [(4, 40.0), (4, 80.0)]);
        assert!((struck.end.unwrap().point[0] - f64::from(4.7_f32)).abs() < 1e-9);
        assert!(struck.impacts.iter().all(|impact| !impact.critical));
        let shuriken = |y, body: &TargetPose| {
            let ballistics = ProjectileBallistics {
                direct: Some(HitDefinition {
                    critical: 2.0,
                    ..hit(30.0)
                }),
                blast: None,
                ..helix()
            };
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0, y, 0.0], [1.0, 0.0, 0.0], Some(1000))
                    .unwrap();
            let step = (1001..1200)
                .map(|tick| {
                    flight
                        .advance(tick, &enemies(&[(4, body.clone())]), |_, _| true, no_wall)
                        .unwrap()
                })
                .find(|step| step.end.is_some())
                .unwrap();
            let [impact] = step.impacts.as_slice() else {
                panic!("{step:?}");
            };
            (impact.damage, impact.critical)
        };
        assert_eq!(shuriken(1.0, &shaped), (60.0, true));
        assert_eq!(shuriken(1.4, &target(5.0, 0.0)), (60.0, true));
        assert_eq!(shuriken(1.0, &target(5.0, 0.0)), (30.0, false));
    }

    /// The Pulse Bomb sticks to the bot it hits (5 damage), rides along as
    /// the bot moves, and explodes a second later where the bot then is:
    /// 350 to the bot it is on, ×0.6 to a body 3 m away, nothing to the one
    /// it passed.
    #[test]
    fn a_sticking_projectile_rides_its_target_until_its_capped_native_age() {
        let mut ballistics = pulse_bomb(0.0);
        // An unknown attachment-only modifier cannot suppress direct HP
        // delivery or pretend to be a known false flag at contact.
        ballistics.stick.as_mut().unwrap().modifier_2829d9bf = None;
        let mut flight =
            ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(999)).unwrap();
        let mut bot = target(0.0, 3.0);
        let behind = target(-3.0, 0.0);
        let mut stuck = None;
        for tick in 1000..1100 {
            let step = flight
                .advance(
                    tick,
                    &enemies(&[(1, bot.clone()), (2, behind.clone())]),
                    |_, _| true,
                    no_wall,
                )
                .unwrap();
            assert!(step.end.is_none());
            if !step.impacts.is_empty() {
                assert_eq!(damage(&step), [(1, 5.0)]);
                assert_eq!(step.contacts[0].disposition, ContactDisposition::Stick);
                stuck = Some(tick);
                break;
            }
        }
        // 2.5 m at 15 m/s: in the 11th tick.
        let stuck = stuck.unwrap();
        assert_eq!(stuck, 1010);
        let mut tick = stuck;
        let step = loop {
            tick += 1;
            bot.feet[0] += 0.05;
            let near = target(bot.feet[0] + 3.5, 2.5);
            let step = flight
                .advance(
                    tick,
                    &enemies(&[(1, bot.clone()), (2, behind.clone()), (3, near)]),
                    |_, _| true,
                    |_, _, _, profile, shape| {
                        // Only its explosion's exact point sight rays.
                        assert_eq!(profile, Some(BLAST_SIGHT_PROFILE));
                        assert_eq!(shape, MapShape::Ray);
                        Ok(None)
                    },
                )
                .unwrap();
            if step.end.is_some() {
                break step;
            }
            assert!(step.impacts.is_empty());
        };
        let end = step.end.as_ref().unwrap();
        // C88B50: at age11, round((5 - 11*motion_dt - 1)/motion_dt)=239.
        // C8EEB0 expires at (74+239)*timer_dt >=5; age73 is still below.
        assert_eq!(tick, 999 + 74);
        assert!((end.travelled - 74.0 * TICK).abs() < 1e-9);
        assert_eq!(end.point, [bot.feet[0], 1.0, 2.5]);
        let hits = damage(&step);
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert_eq!(hits[0], (1, 350.0));
        assert_eq!(hits[1].0, 3);
        assert!((hits[1].1 - 210.0).abs() < 1e-9);
    }

    /// A zero-cap attachment ends quietly even with a damaging blast.
    /// Contact geometry, attachment offsets and the held lifetime clock
    /// remain independent of that terminal policy.
    #[test]
    fn surface_stick_cap_zero_reports_contact_before_immediate_end() {
        let world = floor();
        // Beside the vertical flight, but within its retained 80-damage blast.
        let nearby = enemies(&[(1, target(1.0, 0.0))]);
        let mut ballistics = helix();
        ballistics.speed = 125.0;
        ballistics.blast.as_mut().unwrap().sight = None;
        ballistics.stick = Some(Stick {
            surfaces: [false, false, true],
            body: false,
            lifetime_cap: 0.0,
            pause_lifetime: true,
            ..pulse_stick()
        });
        let mut flight =
            ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], Some(1000))
                .unwrap();
        let step = flight
            .advance(1001, &nearby, |_, _| true, cast(&world))
            .unwrap();
        assert!(step.end.is_some() && step.impacts.is_empty());
        assert!(!step.end.as_ref().unwrap().exploded);
        assert_eq!(step.end.as_ref().unwrap().point, [0.0; 3]);
        let [contact] = step.contacts.as_slice() else {
            panic!("one accepted floor contact");
        };
        assert_eq!(
            (contact.frame, contact.disposition),
            (1001, ContactDisposition::Stick)
        );
        let ContactKind::Map {
            witness, normal, ..
        } = contact.kind
        else {
            panic!("floor witness");
        };
        assert_eq!(witness, [0.0; 3]);
        assert_eq!(normal, [0.0, 1.0, 0.0]);
        assert_eq!(contact.centre, [0.0, f64::from(0.005_f32), 0.0]);
        assert!(
            flight
                .advance(1002, &[], |_, _| true, no_wall)
                .unwrap()
                .contacts
                .is_empty()
        );

        let mut offset_ballistics = helix();
        offset_ballistics.speed = 125.0;
        offset_ballistics.blast = None;
        offset_ballistics.stick = Some(Stick {
            surfaces: [false, false, true],
            body: false,
            lifetime_cap: 0.0,
            map_normal_offset: 0.075,
            direction_offset: 0.025,
            ..pulse_stick()
        });
        let mut offset_flight = ProjectileFlight::new(
            offset_ballistics,
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            Some(1000),
        )
        .unwrap();
        let offset = offset_flight
            .advance(1001, &[], |_, _| true, cast(&world))
            .unwrap();
        assert_eq!(offset.contacts[0].centre, [0.0, f64::from(0.005_f32), 0.0]);
        // C88EDF normal add, followed by C88F86 restored-velocity add.
        assert_eq!(
            offset.end.unwrap().point,
            [0.0, f64::from(0.075_f32 - 0.025_f32), 0.0]
        );

        let mut ballistics = helix();
        ballistics.speed = 125.0;
        ballistics.lifetime = f64::from(2.0 * MOTION_TICK);
        ballistics.blast = None;
        ballistics.stick = Some(Stick {
            surfaces: [false, false, true],
            body: false,
            lifetime_cap: -1.0,
            pause_lifetime: true,
            hold: f64::from(4.0 * MOTION_TICK),
            release_threshold: 999,
            ..pulse_stick()
        });
        let mut flight =
            ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], Some(1000))
                .unwrap();
        assert_eq!(
            flight
                .advance(1001, &[], |_, _| true, cast(&world))
                .unwrap()
                .contacts[0]
                .disposition,
            ContactDisposition::Stick
        );
        for tick in 1002..1005 {
            let step = flight.advance(tick, &[], |_, _| true, no_wall).unwrap();
            assert!(step.contacts.is_empty() && step.end.is_none());
            assert_eq!(flight.deadline_age(), MOTION_TICK);
        }
        let released = flight.advance(1005, &[], |_, _| true, no_wall).unwrap();
        assert!(released.contacts.is_empty() && released.end.is_none());
        assert!(flight.stuck.is_none());
        assert_eq!(flight.velocity, [0.0; 3]);
        assert_eq!(flight.sticky_age_offset, -4);
        let expired = flight.advance(1006, &[], |_, _| true, no_wall).unwrap();
        assert!(expired.contacts.is_empty() && expired.end.is_some());
    }

    #[test]
    fn a_sticking_projectile_holds_on_a_surface_and_a_miss_ends_quietly() {
        let world = wall_at(1.0);
        let mut flight = ProjectileFlight::new(
            pulse_bomb(30.0),
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            Some(999),
        )
        .unwrap();
        let bot = (1, target(0.0, 3.0));
        let bots = [bot.clone(), (2, target(1.5, 0.0))];
        let mut steps = (1000..1200).map(|tick| {
            flight
                .advance(tick, &enemies(&bots), |_, _| true, cast(&world))
                .unwrap()
        });
        let step = steps
            .find(|step| step.end.is_some() || !step.impacts.is_empty())
            .unwrap();
        assert_eq!(damage(&step), [(2, 350.0)]);
        // C7FC80: four complete gravity-first chords, then z=1 on
        // chord5. C88EB3 sticks at raw hit+00, replacing C85FD1's
        // backed-off centre (+70) with the obstacle witness.
        let mut y = 1.0_f32;
        let mut z = 0.0_f32;
        let mut vy = 0.0_f32;
        for _ in 0..4 {
            vy -= MOTION_TICK * 30.0;
            y += vy * MOTION_TICK;
            z += 15.0 * MOTION_TICK;
        }
        vy -= MOTION_TICK * 30.0;
        let dy = (y + vy * MOTION_TICK) - y;
        let dz = (z + 15.0 * MOTION_TICK) - z;
        let fraction = ((1.0 - f64::from(z)) / f64::from(dz)) as f32;
        let impact_y = y + dy * fraction;
        let impact_z = z + dz * fraction;
        let expected_y = impact_y;
        let expected_z = impact_z;
        let end = step.end.unwrap();
        let physical = 4.0 * TICK + f64::from(MOTION_TICK * fraction);
        // Surface contact on age5: round((5 - 5*motion_dt - 1)/motion_dt)=245.
        // Held expiry is age68: (68+245)*timer_dt >=5.
        assert!(physical < 5.0 * TICK);
        assert!((end.travelled - 68.0 * TICK).abs() < 1e-9);
        assert!((end.point[2] - f64::from(expected_z)).abs() < 1e-9);
        assert!((end.point[1] - f64::from(expected_y)).abs() < 1e-3);
        let quick = ProjectileBallistics {
            lifetime: 0.1,
            ..pulse_bomb(0.0)
        };
        let mut flight =
            ProjectileFlight::new(quick, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(999)).unwrap();
        let step = (1000..1100)
            .map(|tick| {
                flight
                    .advance(
                        tick,
                        &enemies(std::slice::from_ref(&bot)),
                        |_, _| true,
                        no_wall,
                    )
                    .unwrap()
            })
            .find(|step| step.end.is_some())
            .unwrap();
        assert!(step.impacts.is_empty());
        // Five complete physical steps, then the native sixth-frame
        // f32 lifetime cut. The creation frame consumes deadline age.
        let physical = lifetime_motion(15.0, 0.1, 6).1;
        assert!((step.end.unwrap().travelled - physical).abs() < 1e-12);
    }

    /// Upstream `test_hand_cannon_direct_damage_uses_the_authored_falloff`
    /// (b3c5138): a Hand Cannon pellet (graph `0D0A` state 2: 80 m/s, 500 m
    /// reach, 6 damage falling from 15 m to ×0.3 at 30 m) does 6.0, 3.9 and
    /// 1.8 to a body 5, 23 and 35 m ahead, whose capsule it meets 0.5 m
    /// short.
    #[test]
    fn a_direct_hit_falls_off_with_the_distance_flown() {
        let hand_cannon = ProjectileBallistics {
            speed: 80.0,
            lifetime: 10.0,
            range: Some(500.0),
            definition: None,
            direct: Some(HitDefinition {
                falloff: Some(DamageFalloff {
                    start: 15.0,
                    end: 30.0,
                    floor: 0.3,
                }),
                ..hit(6.0)
            }),
            blast: None,
            actor_radii: ActorRadii {
                enemy: 0.0,
                ally: 0.0,
            },
            body_continuations: 0,
            map_radius: 0.0,
            gravity: 0.0,
            stick: None,
            bounce: None,
            landing: None,
            unmodelled: Vec::new(),
            ray_profile: None,
        };
        for (ahead, expected) in [(5.0, 6.0), (23.0, 3.9), (35.0, 1.8)] {
            let mut flight = ProjectileFlight::new(
                hand_cannon.clone(),
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                Some(999),
            )
            .unwrap();
            let body = [(1, target(0.0, ahead))];
            let step = (1000..1100)
                .map(|tick| {
                    flight
                        .advance(tick, &enemies(&body), |_, _| true, no_wall)
                        .unwrap()
                })
                .find(|step| step.end.is_some())
                .unwrap();
            let [(1, damage)] = damage(&step)[..] else {
                panic!("one direct hit: {step:?}")
            };
            assert!((damage - expected).abs() < 0.02, "{ahead} m: {damage}");
        }
    }

    /// A volley's range ends its flight along its path (the client's step
    /// `0x7FF789C82C80`): 10 m at 20 m/s is half a second flying straight,
    /// longer for a projectile its graphs slow (0.275, a Biotic Orb's) and
    /// for an arc, whose path is longer than the line to where it ends.
    #[test]
    fn a_range_ends_the_flight_along_its_path() {
        let ranged = |gravity, scale: f64, up: f64| {
            let ballistics = ProjectileBallistics {
                speed: 20.0,
                lifetime: 5.0,
                range: Some(10.0),
                gravity,
                ..helix()
            };
            let direction = [0.0, up.sin(), up.cos()];
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0; 3], direction, Some(1000)).unwrap();
            flight.set_speed_scale(scale);
            let end = (1001..2000)
                .find_map(|tick| flight.advance(tick, &[], |_, _| true, no_wall).unwrap().end)
                .unwrap();
            (end, flight.flown)
        };
        let (straight, flown) = ranged(0.0, 1.0, 0.0);
        assert!(!straight.exploded);
        assert!((flown - 10.0).abs() < 1e-9 && (straight.point[2] - 10.0).abs() < 1e-9);
        let before = linear_motion([0.0; 3], [0.0, 0.0, 20.0], 31, 0.0);
        let next = before.0[2] as f32 + 20.0 * MOTION_TICK;
        let fraction = (10.0_f32 - before.2 as f32) / (next - before.0[2] as f32);
        let expected = linear_motion([0.0; 3], [0.0, 0.0, 20.0], 31, fraction);
        assert!((straight.travelled - expected.1).abs() < 1e-9);
        let (slowed, _) = ranged(0.0, 0.275, 0.0);
        assert!((slowed.point[2] - 10.0).abs() < 1e-9);
        // C7FC80 scales displacement after multiplying velocity by h.
        let before = linear_scaled_motion([0.0; 3], [0.0, 0.0, 20.0], 0.275, 113, 0.0);
        let next = before.0[2] as f32 + (20.0_f32 * MOTION_TICK) * 0.275;
        let fraction = (10.0_f32 - before.2 as f32) / (next - before.0[2] as f32);
        let expected = linear_scaled_motion([0.0; 3], [0.0, 0.0, 20.0], 0.275, 113, fraction);
        assert!((slowed.travelled - expected.1).abs() < 1e-9);
        let (arc, flown) = ranged(9.8, 1.0, std::f64::consts::FRAC_PI_4);
        assert!((flown - 10.0).abs() < 1e-9);
        let line = arc.point.iter().map(|part| part * part).sum::<f64>().sqrt();
        assert!(line < 10.0 && arc.travelled > 0.5, "{arc:?}");
    }

    /// Sigma's `187F` expiry flag runs the same native area hit as an
    /// impact. The ray misses the bot, but its burst reaches the body.
    #[test]
    fn an_expiry_blast_reaches_a_body_beside_the_flight() {
        for range_end in [false, true] {
            let mut ballistics = helix();
            ballistics.blast.as_mut().unwrap().on_expiry = true;
            if range_end {
                ballistics.range = Some(27.5);
            } else {
                ballistics.lifetime = 0.55;
            }
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                    .unwrap();
            let targets = [(1, target(1.0, 27.5))];
            let step = (1001..1100)
                .map(|tick| {
                    flight
                        .advance(tick, &enemies(&targets), |_, _| true, no_wall)
                        .unwrap()
                })
                .find(|step| step.end.is_some())
                .unwrap();
            assert_eq!(damage(&step), [(1, 80.0)]);
            let end = step.end.unwrap();
            assert!(end.exploded);
            // Range counts distance, not the committed creation frame.
            // Lifetime expiry is 33 full physical steps plus frame34's
            // f32 remainder (C7B1E0 -> C82C80).
            let physical = if range_end {
                let before = linear_motion([0.0; 3], [0.0, 0.0, 50.0], 34, 0.0);
                let next = before.0[2] as f32 + 50.0 * MOTION_TICK;
                let fraction = (27.5_f32 - before.2 as f32) / (next - before.0[2] as f32);
                linear_motion([0.0; 3], [0.0, 0.0, 50.0], 34, fraction).1
            } else {
                lifetime_motion(50.0, 0.55, 34).1
            };
            assert!((end.travelled - physical).abs() < 1e-12);
        }
    }

    fn junkrat_grenade() -> ProjectileBallistics {
        use lucy_script::weapons::{Bounce, Landing};
        let mut grenade = helix();
        grenade.speed = 10.0;
        grenade.lifetime = 10.0;
        grenade.gravity = 12.25;
        grenade.direct = None;
        grenade.blast.as_mut().unwrap().on_expiry = true;
        grenade.bounce = Some(Bounce {
            count: 100,
            bounces: [true; 3],
            ends: [false; 3],
            restitution: 0.5,
            tangent_deceleration: 300.0,
            tangent_scale: 0.75,
            ceiling: -std::f64::consts::FRAC_1_SQRT_2,
            floor: 0.5,
        });
        grenade.landing = Some(Landing {
            surfaces: [false, false, true],
            speed: 8.5,
            lifetime: f64::from(0.2f32),
            minimum_age: 0.5,
        });
        grenade
    }

    /// Junkrat `022B`: a slow floor bounce arms a 0.2 s lifetime no
    /// earlier than launch + 0.5 s, not the volley's 10 s failsafe.
    #[test]
    fn a_slow_floor_bounce_arms_the_grenades_short_lifetime() {
        let mut flight = ProjectileFlight::new(
            junkrat_grenade(),
            [0.0, 0.1, 0.0],
            [0.0, -1.0, 0.0],
            Some(1000),
        )
        .unwrap();
        let step = (1001..1700)
            .map(|tick| {
                flight
                    .advance(tick, &[], |_, _| true, cast(&floor()))
                    .unwrap()
            })
            .find(|step| step.end.is_some())
            .unwrap();
        let end = step.end.unwrap();
        assert!(end.exploded);
        assert_eq!(flight.landing_anchor, Some(31));
        assert_eq!(flight.frame_age, 44);
        // C7B1E0 uses anchor31, integer offset612. Frame44 therefore
        // starts at q=625, leaving 9.536743e-7 s, not another full tick.
        // No permanent creation-frame subtraction survives the rebase.
        // Only frame1 splits at a contact in this fixture. Native
        // consumed/remainder seconds are rounded separately as f32.
        let trial_y = 0.1_f32 + (-10.0_f32 - MOTION_TICK * 12.25) * MOTION_TICK;
        let fraction = ((0.0_f64 - f64::from(0.1_f32)) / f64::from(trial_y - 0.1_f32)) as f32;
        assert_eq!(fraction.to_bits(), 0x3f1c_ec9f);
        assert_eq!((MOTION_TICK * fraction).to_bits(), 0x3c20_b0c3);
        let split_correction =
            f64::from(MOTION_TICK * fraction) + f64::from(MOTION_TICK * (1.0 - fraction)) - TICK;
        let final_seconds = MOTION_TICK * ((10.0_f32 - 625.0 * MOTION_TICK) / MOTION_TICK);
        let physical = 43.0 * TICK + split_correction + f64::from(final_seconds);
        assert!((end.travelled - physical).abs() < 1e-12, "{end:?}");
    }

    #[test]
    fn a_fast_bounce_does_not_arm_landing_and_a_late_slow_bounce_anchors_to_its_frame() {
        let mut grenade = junkrat_grenade();
        // The first oblique bounce still exceeds the speed gate:
        // tangent (20 - 300*.016)*.75 = 11.4; normal 15*.5 = 7.5.
        grenade.speed = 25.0;
        let mut fast =
            ProjectileFlight::new(grenade, [0.0; 3], [0.0, -0.6, 0.8], Some(1000)).unwrap();
        assert!(fast.bounce(
            WallHit {
                distance: 0.0,
                point: [0.0; 3],
                normal: [0.0, 1.0, 0.0],
                entity: 0,
                node: 0,
            },
            0.0,
            0.0,
        ));
        fast.arm_landing([0.0, 1.0, 0.0]);
        assert!(fast.landing_anchor.is_none());
        let tangent = 20.0_f32 * (((20.0 - 300.0 * MOTION_TICK) / 20.0) * 0.75);
        let normal = -0.5 * (-0.6_f32 * 25.0);
        assert_eq!(fast.velocity, [0.0, normal, tangent]);

        // A settled floor bounce later than the minimum anchors to its
        // command frame, never to clipped physical seconds.
        fast.frame_age = 134;
        fast.velocity = [0.0, 1.0, 0.0];
        fast.arm_landing([0.0, 1.0, 0.0]);
        assert_eq!(fast.landing_anchor, Some(134));
        fast.frame_age = 147;
        assert_eq!(
            (fast.ballistics.lifetime as f32 - fast.deadline_age()).max(0.0),
            10.0_f32 - 625.0 * MOTION_TICK
        );
    }

    #[test]
    fn a_recorded_junkrat_world_shot_matches_native_contact_and_landing_expiry() {
        // C7FC80 seq2805, herogapsa-junkrat3. Keep world coordinates:
        // translating the floor to zero changes persisted f32 rounding.
        let velocity: Vec3 = [0.0, -24.97998809814453, 1.0001306533813477];
        let mut replay = ProjectileFlight::new(
            ProjectileBallistics {
                speed: 25.0,
                map_radius: 0.1,
                ..junkrat_grenade()
            },
            [54.5654296875, 2.250030517578125, 42.1474609375],
            [0.0, 0.0, 1.0],
            Some(4619),
        )
        .unwrap();
        replay.velocity = velocity.map(|part| part as f32);
        // Actual Range cache 0688.rays.col, mesh0 triangle173063,
        // ckey9bfaddea0db3f1253453de176e4670b7. Its y is NOT exactly1.
        let ground = TriangleIndex::new([SceneTriangle {
            vertices: [
                [58.34064865112305, 0.9999988079071045, 40.49106979370117],
                [47.00359344482422, 0.9999988079071045, 42.42011642456055],
                [59.17936325073242, 0.9999988079071045, 45.420223236083984],
            ],
            mask: 0x1fdf,
            surface: 0,
        }])
        .unwrap();
        // Check the recorded first contact independently of flight
        // control flow: two full f32 steps, then the third swept chord.
        let mut start = replay.position().map(|part| part as f32);
        let mut incoming = velocity.map(|part| part as f32);
        for _ in 0..2 {
            incoming[1] -= MOTION_TICK * 12.25;
            for axis in 0..3 {
                start[axis] += incoming[axis] * MOTION_TICK;
            }
        }
        incoming[1] -= MOTION_TICK * 12.25;
        let trial = std::array::from_fn(|axis| start[axis] + incoming[axis] * MOTION_TICK);
        let contact = ground
            .sweep_sphere(start, trial, 0.1, 0x40)
            .unwrap()
            .unwrap();
        let centre_y = start[1] + (trial[1] - start[1]) * contact.fraction;
        assert_eq!(centre_y, 1.099_998_7_f32);
        assert_eq!(contact.point[1], 1.009_998_8_f32);
        assert_eq!(contact.normal[1], 1.000_000_1_f32);
        let mut native_cast = cast_category(&ground, 0x40);
        let (tick, end) = (4620..4800)
            .find_map(|tick| {
                if tick == 4752 {
                    // Native C7FC80 entry before the second floor contact.
                    assert_eq!(
                        replay.position(),
                        [54.5654296875, 1.131474494934082, 42.19281768798828]
                    );
                    assert_eq!(replay.velocity, [0.0, -12.548_757_f32, 0.0]);
                }
                replay
                    .advance(tick, &[], |_, _| true, &mut native_cast)
                    .unwrap()
                    .end
                    .map(|end| (tick, end))
            })
            .unwrap();
        assert_eq!(replay.landing_anchor, Some(133));
        assert_eq!(
            replay.bounces, 4,
            "sphere, point, then two outward overlaps"
        );
        assert_eq!((tick, replay.frame_age), (4765, 146));
        assert_eq!((end.point[1] * 10_000.0).round() / 10_000.0, 2.1020);
        // C83CB0 anchors4752; C7B1E0/C82C80 expire13 frames later.
        // Each nonzero contact splits one tick into separately rounded
        // seconds. Derive the second fraction from its recorded native
        // pre-step state and actual floor, not the failed duration output.
        let second_start = 1.131_474_5_f32;
        let second_velocity = -12.548_757_f32 - MOTION_TICK * 12.25;
        let second_end = second_start + second_velocity * MOTION_TICK;
        let second_fraction = ((f64::from(0.999_998_8_f32) - f64::from(second_start))
            / f64::from(second_end - second_start)) as f32;
        assert_eq!(second_fraction.to_bits(), 0x3f25_0e98);
        let split_correction = |fraction: f32| {
            f64::from(MOTION_TICK * fraction) + f64::from(MOTION_TICK * (1.0 - fraction)) - TICK
        };
        let final_seconds = MOTION_TICK * ((10.0_f32 - 625.0 * MOTION_TICK) / MOTION_TICK);
        let physical = 145.0 * TICK
            + split_correction(contact.fraction)
            + split_correction(second_fraction)
            + f64::from(final_seconds);
        assert!(
            (end.travelled - physical).abs() < 1e-12,
            "recorded-shot replay: frame={tick} physical={physical:.9} point={:?}",
            end.point
        );
    }

    #[test]
    fn creation_ages_the_deadline_without_delaying_the_first_motion() {
        // Native Hog recordings: birth+9 expiry after ~8.04 m, not 9 m.
        // Eight complete physical frames plus the ninth frame's cut:
        // f32(.15) - f32(9 * motion_dt), where motion_dt=0.0159999989.
        for fired_at in [Some(1000), None] {
            let ballistics = ProjectileBallistics {
                speed: 60.0,
                lifetime: f64::from(0.15_f32),
                direct: None,
                blast: None,
                ..helix()
            };
            let mut flight =
                ProjectileFlight::new(ballistics.clone(), [0.0; 3], [0.0, 0.0, 1.0], fired_at)
                    .unwrap();
            if fired_at.is_some() {
                assert_eq!(
                    flight.advance(1000, &[], |_, _| true, no_wall).unwrap(),
                    FlightStep::default()
                );
            }
            assert_eq!(
                flight.advance(1001, &[], |_, _| true, no_wall).unwrap(),
                FlightStep::default()
            );
            assert_eq!(flight.position(), [0.0, 0.0, f64::from(60.0 * MOTION_TICK)]);
            let end = (1002..1020)
                .find_map(|tick| flight.advance(tick, &[], |_, _| true, no_wall).unwrap().end)
                .unwrap();
            let (point, physical, _) = lifetime_motion(60.0, 0.15, 9);
            assert_eq!(flight.frame_age, 9);
            assert!((end.travelled - physical).abs() < 1e-12);
            assert_eq!(end.point[2], point[2]);
            assert!((end.point[2] - 8.04).abs() < 1e-5);

            // A target jump traverses exactly the same intermediate
            // frames and stops physical simulation at expiry frame9.
            let mut catchup =
                ProjectileFlight::new(ballistics, [0.0; 3], [0.0, 0.0, 1.0], Some(1000)).unwrap();
            assert_eq!(
                catchup
                    .advance(1020, &[], |_, _| true, no_wall)
                    .unwrap()
                    .end,
                Some(end)
            );
            assert_eq!(catchup.frame_age, 9);
            assert_eq!(catchup.last_tick, Some(1009));
            assert_eq!(
                catchup.advance(1021, &[], |_, _| true, no_wall).unwrap(),
                FlightStep::default()
            );
        }
    }

    #[test]
    fn healing_projectile_passes_enemies_and_delivers_direct_aura_at_zero_health_amount() {
        const AURA: u64 = 0x04a0_0000_0000_02c8;
        let mut bodies = enemies(&[
            (1, target(0.0, 1.0)),
            (2, target(0.0, 3.0)),
            (3, target(8.0, 1.0)),
        ]);
        bodies[1].relation = crate::hitscan::TargetRelation::Ally;
        for amount in [0.0, 3.5] {
            let mut definition = hit(amount);
            definition.damage = false;
            definition.allies = true;
            definition.aura = Some(AURA);
            let mut ballistics = helix();
            ballistics.direct = Some(definition);
            ballistics.blast = None;
            let mut flight =
                ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                    .unwrap();
            assert!(flight.damaging(), "a zero-amount aura still needs a flight");
            assert!(!flight.credits_damage());
            let step = flight
                .advance(
                    1010,
                    &bodies,
                    |hit, entity| hit.unwrap().admits_relation(entity == 1),
                    no_wall,
                )
                .unwrap();
            assert_eq!(step.direct_auras, [(2, AURA)]);
            let [contact] = step.contacts.as_slice() else {
                panic!("only the eligible ally is a physical contact: {step:?}");
            };
            assert!(matches!(contact.kind, ContactKind::Body { entity: 2, .. }));
            assert_eq!(contact.disposition, ContactDisposition::End);
            assert!(step.end.is_some());
            if amount == 0.0 {
                assert!(step.impacts.is_empty());
            } else {
                let [impact] = step.impacts.as_slice() else {
                    panic!("{step:?}");
                };
                assert_eq!((impact.entity, impact.damage, impact.heal), (2, 0.0, 3.5));
            }
            assert!(
                flight
                    .advance(1011, &bodies, |_, _| true, no_wall)
                    .unwrap()
                    .direct_auras
                    .is_empty()
            );
        }
        let mut zero_damage = helix();
        zero_damage.direct.as_mut().unwrap().amount = 0.0;
        zero_damage.blast = None;
        let flight =
            ProjectileFlight::new(zero_damage, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        assert!(
            !flight.credits_damage(),
            "zero amount gives no ordinary weapon credit"
        );
    }

    #[test]
    fn a_projectile_direct_hit_keeps_vector_rings_and_volley_identity() {
        use lucy_script::weapons::{DirectHitForce, ForceOrigin, Knockback};
        let force = Arc::new(DirectHitForce {
            origin: Some(ForceOrigin::Point([0.0; 3])),
            vector: Some([0.0, 0.0, 20.0]),
            radial: Some(Knockback {
                away: 20.0,
                upward: 0.0,
                lift: 5.0,
                away_rings: vec![(8.0, 1.0), (15.0, 0.0)],
                upward_rings: vec![(8.0, 1.0), (15.0, 0.0)],
            }),
            speed_cap: 20.0,
            flag_9b350209: true,
        });
        let mut ballistics = helix();
        ballistics.blast = None;
        ballistics.direct.as_mut().unwrap().knockback = Some(Arc::clone(&force));
        let mut flight =
            ProjectileFlight::new(ballistics, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000))
                .unwrap();
        let volley = crate::combat::DirectHitVolley::new(lucy_script::vm::ShotEvent {
            entity: 0xa000_0101,
            creator: 0xa000_0101,
            instance: 3,
            graph: 0x1513,
            raw_state: 38,
            frame: 1000,
            time_ms: 16000,
            activation: 4,
            activation_ms: 16000,
            ordinal: 0,
            spread: None,
        });
        flight.set_direct_volley(Arc::clone(&volley));
        let step = flight
            .advance(
                1001,
                &enemies(&[(2, target(0.0, 1.0))]),
                |_, _| true,
                no_wall,
            )
            .unwrap();
        let [impact] = step.impacts.as_slice() else {
            panic!("one direct hit: {step:?}");
        };
        assert_eq!(impact.damage, 40.0);
        assert_eq!(impact.loadout, Some(LOADOUT));
        let retained = impact.knockback.as_ref().unwrap();
        assert!(Arc::ptr_eq(retained, &force));
        assert_eq!(retained.push([1.0, 0.0, 0.0], 11.5), Some([0.0, 5.0, 10.0]));
        assert_eq!(flight.direct_volley().unwrap().key, volley.key);
    }
}
