//! The reference hitscan rule for retail 104319.
//!
//! Ports target rewind and direct-hit selection from ow174/game/combat.py.
//! Target eligibility and damage delivery belong to the match. Capsule and
//! static intersections use the existing collision kernels.
//!
//! Beyond the reference (which hit every body as one capsule): a body with
//! hit shapes ([`crate::hitboxes`]) is hit by them, turned by its facing,
//! and a hit is critical when the shape it enters is: the nearest of its
//! model's physics body (fixed in its frame) that the ray enters, else the
//! nearest of its hit list (a bot's posed each tick by its animation,
//! [`crate::bot_animation`]), as the client's `0x7FF789B00C50` lets the
//! physics body's hit replace the hit list's. A rewound shot meets the
//! shapes of the retained tick nearest its view. A standing player's body
//! has its hero's rest-pose shapes, a crouched one the capsule.

use std::{
    collections::{HashMap, VecDeque},
    f64::consts::PI,
    fs, io,
    path::Path,
    sync::Arc,
};

use lucy_core::guid::parse_guid;
use lucy_physics::{
    collision::{
        index::{IndexError, RayHit, SphereHit},
        scene::CollisionScene,
    },
    contact::{math::rotate as rotate_contact, world::ContactWorld},
    static_ray::{Vec3, capsule_entry_distance, segment_distance},
};
use lucy_script::{
    vm::{MapHit, MapRays},
    weapons::{ActorRadii, DamageTags, HitDefinition},
};
use lucy_wire::commands::Command;
use serde::Deserialize;

use crate::{bot_animation::rotate, hitboxes::HitShape};

pub const DEFAULT_REACH: f64 = 200.0;
const HISTORY: usize = 64;
const HEAD_BELOW_EYE: f64 = 0.2;
const ANGLE_STEP: f64 = std::f64::consts::TAU / 65536.0;

/// The derived ray profiles file, in the runtime `data` folder (the
/// `lucy-assets` derivation `game_ray_profiles`).
pub const RAY_PROFILES_FILE: &str = "game_ray_profiles_174.json";

/// The map mask of an unprofiled hitscan shot: the client's generic query
/// takes profile `0001` (`0x7FF789AFEEB0`), whose default category is
/// `m_E552CFAA` alone (`lucy_assets` `ray_profiles`). Projectile setup
/// instead supplies `0002` (`weapons::DEFAULT_PROJECTILE_PROFILE`), with
/// the same map mask. A player clip (mask `0x1B9F`, like the one above the
/// Range spawn) lacks that bit, so shots pass it (refs `Grapple.md`).
pub const DEFAULT_MAP_MASK: u16 = 0x0040;

/// Whether a shot or projectile whose volley names no ray profile meets
/// the bodies: profile `0001` stores `m_0220680A` 9, so its rays test the
/// bodies' hit shapes ([`RayProfiles::meets_bodies`]).
pub const DEFAULT_MEETS_BODIES: bool = true;

/// What a ray of each ray profile (`097`, `STU_8EFC337B`) meets
/// (`lucy_assets` `ray_profiles`):
/// - the map: a map triangle or prop shape stops a shot or projectile of
///   the profile when its mask shares a bit with the profile's map mask
///   (`m_category` packed);
/// - the living bodies, players' and bots', only when the profile has its
///   rays test the bodies' hit shapes (`m_0220680A` bit 0). The client's
///   query (`0x7FF789AFEEB0`) tests a body's model hit shapes, which carry
///   no category, only then; otherwise it tests the model's bodies in the
///   physics world against the profile's body mask (`m_CBCB2AB9` packed),
///   and a living body has one there, a capsule of category 0x2000, which
///   no profile's body mask holds. So such a ray passes every living body:
///   Widowmaker's Grappling Hook (`0018`), Soldier: 76's Biotic Field
///   (`011D`), Orisa's volleys `0CCB` (`012A`) and `0CF5` (`00F2`) and 23
///   other profiles (refs report `WeaponRays.md` "Body masks").
#[derive(Debug, Default)]
pub struct RayProfiles {
    profiles: HashMap<u64, RayProfile>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
struct RayProfile {
    map: u16,
    hit_shapes: bool,
    body: u16,
}

#[derive(Deserialize)]
struct RawRayProfiles {
    profiles: HashMap<String, RayProfile>,
}

impl RayProfiles {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let invalid = |error: String| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {error}", path.display()),
            )
        };
        let data = fs::read(path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        let raw: RawRayProfiles =
            serde_json::from_slice(&data).map_err(|error| invalid(error.to_string()))?;
        let profiles = raw
            .profiles
            .into_iter()
            .map(|(guid, profile)| {
                let guid = parse_guid(&guid).ok_or_else(|| invalid(format!("bad GUID {guid}")))?;
                Ok((guid, profile))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self { profiles })
    }

    fn profile(&self, profile: Option<u64>) -> Option<&RayProfile> {
        profile.and_then(|profile| self.profiles.get(&profile))
    }

    /// The map mask of a volley's profile: [`DEFAULT_MAP_MASK`] when it
    /// names none, or one the install lacks.
    pub fn map_mask(&self, profile: Option<u64>) -> u16 {
        self.profile(profile)
            .map_or(DEFAULT_MAP_MASK, |profile| profile.map)
    }

    pub(crate) fn body_mask(&self, profile: Option<u64>) -> u16 {
        self.profile(profile)
            .map_or(SHOT_CATEGORIES, |profile| profile.body)
    }

    /// Whether a ray of a volley's profile meets the living bodies:
    /// [`DEFAULT_MEETS_BODIES`] when it names none, or one the install
    /// lacks.
    pub fn meets_bodies(&self, profile: Option<u64>) -> bool {
        self.profile(profile)
            .map_or(DEFAULT_MEETS_BODIES, |profile| profile.hit_shapes)
    }
}

/// The server placeables' models that the client's rays meet
/// (`crate::map_areas::PlaceableBody::ray_scene`), each with its switched
/// group in the movers' world and its entity: a model meets a ray while
/// its group is on there (`crate::scene_assets` switches the groups as the
/// placeables stand or go), unless the ray is its own entity's. The
/// shots' rays meet a model's category 1 and 0x80 shapes (body mask &
/// 0x81); a script's ray (the statescript line of sight `0x7FF789BB3570`
/// asks for 0x1081) also meets its animated parts (category 0x1000). The
/// shapes that move (on a path, or on an idle animation's bones) are
/// moving shapes of the movers' world (`moving`: each one's group, entity,
/// shape, category and its geometry in the shape's own frame).
#[derive(Default)]
pub struct PlaceableRays {
    pub(crate) contacts: Option<Arc<ContactWorld>>,
    scenes: Vec<(usize, u32, CollisionScene)>,
    moving: Vec<(usize, u32, u32, u16, CollisionScene)>,
    pub(crate) query_parts: Vec<(u32, u32, u16)>,
    receivers: Vec<(u32, u64)>,
}

/// The categories the client's world ray meets for a shot (body mask &
/// 0x81, refs `WeaponRays.md`) and the animated parts' a script's ray
/// meets too.
const SHOT_CATEGORIES: u16 = 0x81;
const ANIMATED_CATEGORY: u16 = 0x1000;

impl std::fmt::Debug for PlaceableRays {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaceableRays")
            .field("scenes", &self.scenes)
            .finish_non_exhaustive()
    }
}

impl PlaceableRays {
    /// `scenes`: each model's switched group, entity and fixed shapes;
    /// `moving`: each moving shape's group, entity, shape in the movers'
    /// world, category and geometry in that shape's frame.
    pub fn new(
        contacts: Arc<ContactWorld>,
        scenes: Vec<(usize, u32, CollisionScene)>,
        moving: Vec<(usize, u32, u32, u16, CollisionScene)>,
        query_parts: Vec<(u32, u32, u16)>,
        receivers: Vec<(u32, u64)>,
    ) -> Self {
        Self {
            contacts: Some(contacts),
            scenes,
            moving,
            query_parts,
            receivers,
        }
    }

    /// The map's first hit along a unit direction (`scene`), or a standing
    /// placeable model's nearer one, but not `caster`'s own model; with
    /// `animated` (a script's ray) its animated parts too. Moving shapes
    /// meet it where they stand now.
    #[allow(clippy::too_many_arguments)]
    pub fn cast_ray(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        mask: u16,
        animated: bool,
    ) -> Result<Option<RayHit>, IndexError> {
        self.cast_ray_with_policy::<false>(scene, caster, origin, direction, length, mask, animated)
    }

    /// The native projectile point query, including contacts at its origin
    /// and arbitrarily close ahead, with the same placeable filtering.
    #[allow(clippy::too_many_arguments)]
    pub fn cast_ray_including_origin(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        mask: u16,
        animated: bool,
    ) -> Result<Option<RayHit>, IndexError> {
        self.cast_ray_with_policy::<true>(scene, caster, origin, direction, length, mask, animated)
    }

    #[allow(clippy::too_many_arguments)]
    fn cast_ray_with_policy<const INCLUDING_ORIGIN: bool>(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        mask: u16,
        animated: bool,
    ) -> Result<Option<RayHit>, IndexError> {
        let cast = |model: &CollisionScene, origin, direction, length| {
            if INCLUDING_ORIGIN {
                model.cast_ray_including_origin(origin, direction, length, mask)
            } else {
                model.cast_ray(origin, direction, length, mask)
            }
        };
        let mut hit = cast(scene, origin, direction, length)?;
        let Some(contacts) = &self.contacts else {
            return Ok(hit);
        };
        for (group, entity, model) in &self.scenes {
            if !contacts.is_on(*group) || caster == Some(*entity) {
                continue;
            }
            let reach = hit.map_or(length, |hit| hit.distance);
            if let Some(found) = cast(model, origin, direction, reach)? {
                if found.distance < reach || (INCLUDING_ORIGIN && hit.is_none()) {
                    hit = Some(found);
                }
            }
        }
        let categories = if animated {
            SHOT_CATEGORIES | ANIMATED_CATEGORY
        } else {
            SHOT_CATEGORIES
        };
        let moving = self
            .moving
            .iter()
            .filter(|(.., category, _)| category & categories != 0);
        for (group, entity, shape, _, part) in moving {
            if !contacts.is_on(*group) || caster == Some(*entity) {
                continue;
            }
            let Some(frame) = contacts.shapes()[*shape as usize].frame() else {
                continue;
            };
            let turn = frame.rotation.map(f64::from);
            let back = [-turn[0], -turn[1], -turn[2], turn[3]];
            let offset = std::array::from_fn(|k| origin[k] - f64::from(frame.translation[k]));
            let reach = hit.map_or(length, |hit| hit.distance);
            let local = cast(part, rotate(back, offset), rotate(back, direction), reach)?;
            if let Some(found) =
                local.filter(|found| found.distance < reach || (INCLUDING_ORIGIN && hit.is_none()))
            {
                let point = rotate(turn, found.point);
                hit = Some(RayHit {
                    point: std::array::from_fn(|k| point[k] + f64::from(frame.translation[k])),
                    normal: rotate(turn, found.normal),
                    ..found
                });
            }
        }
        Ok(hit)
    }

    /// The first sphere contact with the map or an enabled placeable, using
    /// the same model geometry, categories and caster exclusion as a ray.
    /// Every model keeps the full segment so fractions remain comparable.
    #[allow(clippy::too_many_arguments)]
    pub fn sweep_sphere(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        start: [f32; 3],
        end: [f32; 3],
        radius: f32,
        mask: u16,
        animated: bool,
    ) -> Result<Option<SphereHit>, IndexError> {
        let mut hit = scene.sweep_sphere(start, end, radius, mask)?;
        let Some(contacts) = &self.contacts else {
            return Ok(hit);
        };
        for (group, entity, model) in &self.scenes {
            if !contacts.is_on(*group) || caster == Some(*entity) {
                continue;
            }
            let fraction = hit.map_or(1.0, |hit| hit.fraction);
            if let Some(found) = model
                .sweep_sphere(start, end, radius, mask)?
                .filter(|found| found.fraction < fraction)
            {
                hit = Some(found);
            }
        }
        let categories = if animated {
            SHOT_CATEGORIES | ANIMATED_CATEGORY
        } else {
            SHOT_CATEGORIES
        };
        let moving = self
            .moving
            .iter()
            .filter(|(.., category, _)| category & categories != 0);
        for (group, entity, shape, _, part) in moving {
            if !contacts.is_on(*group) || caster == Some(*entity) {
                continue;
            }
            let Some(frame) = contacts.shapes()[*shape as usize].frame() else {
                continue;
            };
            let start = frame.local(start);
            let end = frame.local(end);
            let fraction = hit.map_or(1.0, |hit| hit.fraction);
            if let Some(found) = part
                .sweep_sphere(start, end, radius, mask)?
                .filter(|found| found.fraction < fraction)
            {
                hit = Some(SphereHit {
                    point: frame.place(found.point),
                    normal: rotate_contact(frame.rotation, found.normal),
                    ..found
                });
            }
        }
        Ok(hit)
    }
}

/// The map's collision as a script's ray casts meet it
/// (`lucy_script::vm` ray casts): the ray cache and the standing server
/// placeables' models, masked by the cast's ray profile's map mask as a
/// shot of that profile is.
#[derive(Debug)]
pub struct SceneRays {
    scene: Arc<CollisionScene>,
    pub(crate) placeables: Arc<PlaceableRays>,
    pub(crate) profiles: Arc<RayProfiles>,
}

impl SceneRays {
    /// The map for every script world of a match.
    pub fn shared(
        scene: &Arc<CollisionScene>,
        placeables: &Arc<PlaceableRays>,
        profiles: &Arc<RayProfiles>,
    ) -> Arc<dyn MapRays> {
        Arc::new(Self {
            scene: Arc::clone(scene),
            placeables: Arc::clone(placeables),
            profiles: Arc::clone(profiles),
        })
    }
}

impl MapRays for SceneRays {
    fn placement_cast(
        &self,
        query: &lucy_script::vm::placement::PlacementCast<'_>,
    ) -> Option<Option<lucy_script::vm::placement::PlacementHit>> {
        crate::placement::cast(self, query)
    }

    fn placement_overlap(
        &self,
        query: &lucy_script::vm::placement::PlacementOverlap<'_>,
    ) -> Option<Option<u32>> {
        crate::placement::overlap(self, query)
    }

    fn placement_overlap_ignored(&self, entity: u32) -> Option<bool> {
        self.placeables
            .receivers
            .iter()
            .find(|&&(id, _)| id == entity)
            .map(|&(_, receiver)| receiver == 0x0E90_0000_0000_002A)
    }
    fn cast(
        &self,
        caster: Option<u32>,
        origin: [f64; 3],
        direction: [f64; 3],
        reach: f64,
        profile: Option<u64>,
    ) -> Option<Option<MapHit>> {
        let hit = self
            .placeables
            .cast_ray(
                &self.scene,
                caster,
                origin,
                direction,
                reach,
                self.profiles.map_mask(profile),
                true,
            )
            .ok()?;
        Some(hit.map(|hit| MapHit {
            distance: hit.distance,
            point: hit.point,
            normal: hit.normal,
        }))
    }

    fn meets_bodies(&self, profile: Option<u64>) -> bool {
        self.profiles.meets_bodies(profile)
    }

    fn map_mask(&self, profile: Option<u64>) -> u16 {
        self.profiles.map_mask(profile)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TargetPose {
    pub feet: Vec3,
    pub height: f64,
    pub radius: f64,
    pub eye: f64,
    /// The facing in radians: forward is `[sin, 0, cos]`.
    pub yaw: f64,
    /// The body's hit shapes in its frame; `None`: the capsule from the
    /// feet to `height`, critical from `eye` less 0.2 m up.
    pub shapes: Option<Arc<[HitShape]>>,
}

impl TargetPose {
    pub(crate) fn segment(&self) -> [Vec3; 2] {
        let [x, y, z] = self.feet;
        [
            [x, y + self.radius, z],
            [x, y + self.radius.max(self.height - self.radius), z],
        ]
    }

    /// A point of the body's frame in the world: turned by the facing about
    /// the feet (the frame's +Z to `[sin yaw, 0, cos yaw]`).
    fn place(&self, [x, y, z]: Vec3) -> Vec3 {
        let (sin, cos) = self.yaw.sin_cos();
        let [fx, fy, fz] = self.feet;
        [fx + x * cos + z * sin, fy + y, fz - x * sin + z * cos]
    }

    /// The body's shapes in the world: segment ends, radius, critical,
    /// fixed.
    fn placed(&self) -> impl Iterator<Item = (Vec3, Vec3, f64, bool, bool)> + '_ {
        self.shapes
            .iter()
            .flat_map(|shapes| shapes.iter())
            .map(|shape| {
                (
                    self.place(shape.a),
                    self.place(shape.b),
                    shape.radius,
                    shape.critical,
                    shape.fixed,
                )
            })
    }

    /// The body's critical shapes in the world, each as the middle of its
    /// segment and its radius (the `lucy::hits` trace).
    pub(crate) fn critical_shapes(&self) -> impl Iterator<Item = (Vec3, f64)> + '_ {
        self.placed()
            .filter(|shape| shape.3)
            .map(|(a, b, radius, ..)| (std::array::from_fn(|k| (a[k] + b[k]) * 0.5), radius))
    }

    /// Where a ray, or a sphere of radius `size` swept along it, first
    /// enters the body within `length`: the distance, and for a body with
    /// shapes whether the shape it enters is critical: the nearest of the
    /// fixed shapes it enters (the model's physics body, whose hit replaces
    /// the hit list's in the client's `0x7FF789B00C50`,
    /// [`crate::hitboxes`]), else the nearest of the others (the earlier
    /// one of the list on a tie). `None` for the capsule, whose head zone
    /// the caller applies. A sphere meets a shape where its centre comes
    /// within the shape's radius plus `size`.
    pub(crate) fn entry(
        &self,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        size: f64,
    ) -> Option<(f64, Option<bool>)> {
        if self.shapes.is_none() {
            let [a, b] = self.segment();
            return capsule_entry_distance(origin, direction, length, a, b, self.radius + size)
                .map(|distance| (distance, None));
        }
        self.placed()
            .filter_map(|(a, b, radius, critical, fixed)| {
                capsule_entry_distance(origin, direction, length, a, b, radius + size)
                    .map(|distance| (distance, critical, fixed))
            })
            .min_by(|left, right| right.2.cmp(&left.2).then(left.0.total_cmp(&right.0)))
            .map(|(distance, critical, _)| (distance, Some(critical)))
    }

    /// Whether a hit at height `impact_y` that entered the body as
    /// [`TargetPose::entry`] says (`entered`) struck the head: the entered
    /// shape's own flag, or on the capsule at or above the eye less 0.2 m
    /// (combat.py `_hitscan`).
    pub(crate) fn head(&self, entered: Option<bool>, impact_y: f64) -> bool {
        entered.unwrap_or_else(|| impact_y >= self.feet[1] + self.eye - HEAD_BELOW_EYE)
    }

    /// How far a point is from the body's surface, 0 inside it.
    pub(crate) fn surface_distance(&self, point: Vec3) -> f64 {
        if self.shapes.is_none() {
            let [a, b] = self.segment();
            return (segment_distance(point, a, b) - self.radius).max(0.0);
        }
        self.placed()
            .map(|(a, b, radius, ..)| (segment_distance(point, a, b) - radius).max(0.0))
            .fold(f64::INFINITY, f64::min)
    }
}

/// The angle a `share` of the way from `from` to `to` along the shorter
/// turn.
fn turned(from: f64, to: f64, share: f64) -> f64 {
    let turn = (to - from + PI).rem_euclid(2.0 * PI) - PI;
    from + turn * share
}

#[derive(Clone, Copy, Debug)]
pub struct ViewFrame {
    command: u32,
    rewind: f64,
}

impl ViewFrame {
    pub fn from_command(command: &Command, quanta: u32) -> Self {
        assert!(quanta != 0);
        Self {
            command: command.frame,
            rewind: command.view_delay(quanta) * 1_000_000.0 / f64::from(quanta),
        }
    }

    /// The poses of a world tick, as a bot's shot sees them (combat.py
    /// `_shoot`: `view_tick = self.tick` without a command).
    pub fn at(tick: u32) -> Self {
        Self {
            command: tick,
            rewind: 0.0,
        }
    }

    fn distance_to(self, frame: u32) -> f64 {
        f64::from(frame.wrapping_sub(self.command) as i32) + self.rewind
    }
}

/// History belongs to one body generation. Replacements discard its poses
/// and use their own start tick to reject shots aimed before they existed.
pub struct TargetHistory {
    replacement: Option<u32>,
    poses: VecDeque<(u32, TargetPose)>,
}

impl TargetHistory {
    pub fn new(replacement: Option<u32>) -> Self {
        Self {
            replacement,
            poses: VecDeque::new(),
        }
    }

    pub fn record(&mut self, tick: u32, pose: TargetPose) {
        if let Some((last, latest)) = self.poses.back_mut() {
            match (tick.wrapping_sub(*last) as i32).cmp(&0) {
                std::cmp::Ordering::Less => return,
                std::cmp::Ordering::Equal => {
                    *latest = pose;
                    return;
                }
                std::cmp::Ordering::Greater => {}
            }
        }
        if self.poses.len() == HISTORY {
            self.poses.pop_front();
        }
        self.poses.push_back((tick, pose));
    }

    /// The body as a view saw it: its feet and facing between the two
    /// retained poses around the view's time, the posture (height, eye) and
    /// shapes of the nearer one (a bot's shapes are posed each tick,
    /// [`crate::bot_animation`]), the radius of the body now.
    pub fn at(&self, view: ViewFrame, current: TargetPose) -> Option<TargetPose> {
        if self
            .replacement
            .is_some_and(|tick| view.distance_to(tick) > 0.0)
        {
            return None;
        }
        let upper = self
            .poses
            .partition_point(|(tick, _)| view.distance_to(*tick) <= 0.0);
        let sampled = match (
            upper.checked_sub(1).and_then(|index| self.poses.get(index)),
            self.poses.get(upper),
        ) {
            (Some((earlier_tick, earlier)), Some((later_tick, later))) => {
                let share = -view.distance_to(*earlier_tick)
                    / f64::from(later_tick.wrapping_sub(*earlier_tick));
                let posture = if share < 0.5 { earlier } else { later };
                TargetPose {
                    feet: std::array::from_fn(|axis| {
                        earlier.feet[axis] + (later.feet[axis] - earlier.feet[axis]) * share
                    }),
                    height: posture.height,
                    eye: posture.eye,
                    yaw: turned(earlier.yaw, later.yaw, share),
                    shapes: posture.shapes.clone(),
                    ..current
                }
            }
            (Some((_, pose)), None) | (None, Some((_, pose))) => TargetPose {
                radius: current.radius,
                ..pose.clone()
            },
            (None, None) => current,
        };
        Some(sampled)
    }
}

/// An eligible actor and its relation to this shooter. Relation belongs to
/// the query, not the retained physical pose.
#[derive(Clone)]
pub struct ActorTarget {
    pub entity: u32,
    pub pose: TargetPose,
    pub relation: TargetRelation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetRelation {
    Enemy,
    Ally,
}

/// A physical query result; map witnesses are never projectile centres.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Contact {
    Body {
        entity: u32,
        critical: bool,
    },
    Map {
        hit: crate::projectile_flight::WallHit,
        radius: f64,
    },
}

/// C85500: initial point cast, then map, enemy and ally sphere passes.
/// Point actors short-circuit every positive-radius pass (C7F190).
/// Each later pass compares f32 travel + its own radius strictly '<'.
#[allow(clippy::too_many_arguments)]
pub(crate) fn contact(
    origin: Vec3,
    direction: Vec3,
    reach: f64,
    radii: ActorRadii,
    map_radius: f64,
    targets: &[ActorTarget],
    excluded: &[u32],
    mut accepts: impl FnMut(u32) -> bool,
    mut wall: impl FnMut(f64) -> Result<Option<crate::projectile_flight::WallHit>, IndexError>,
) -> Result<Option<(f64, Contact)>, IndexError> {
    let mut bodies = |relation: Option<TargetRelation>, radius| {
        let mut nearest = None;
        for target in targets {
            if excluded.contains(&target.entity) {
                continue;
            }
            if relation.is_some_and(|relation| target.relation != relation) {
                continue;
            }
            if let Some((distance, entered)) = target.pose.entry(origin, direction, reach, radius) {
                if nearest.is_none_or(|(best, _)| distance < best) && accepts(target.entity) {
                    nearest = Some((
                        distance,
                        Contact::Body {
                            entity: target.entity,
                            critical: target
                                .pose
                                .head(entered, origin[1] + direction[1] * distance),
                        },
                    ));
                }
            }
        }
        nearest
    };
    let mut selected = bodies(None, 0.0);
    // One initial map query, shared with the point actor selection.
    if let Some(hit) = wall(0.0)?.filter(|hit| (0.0..=reach).contains(&hit.distance)) {
        if selected.is_none_or(|(best, _)| hit.distance < best) {
            selected = Some((hit.distance, Contact::Map { hit, radius: 0.0 }));
        }
    }
    if matches!(selected, Some((_, Contact::Body { .. }))) {
        return Ok(selected);
    }
    let mut selected_radius = 0.0;
    let mut replace = |candidate: Option<(f64, Contact)>, radius: f64| {
        if let Some((distance, hit)) = candidate {
            let travel = |distance: f64| (reach as f32) * (distance / reach) as f32;
            if selected.is_none_or(|(best, _)| {
                travel(distance) + (radius as f32) < travel(best) + selected_radius as f32
            }) {
                selected = Some((distance, hit));
                selected_radius = radius;
            }
        }
    };
    if map_radius > 0.0 {
        let map = wall(map_radius)?
            .filter(|hit| (0.0..=reach).contains(&hit.distance))
            .map(|hit| {
                (
                    hit.distance,
                    Contact::Map {
                        hit,
                        radius: map_radius,
                    },
                )
            });
        replace(map, map_radius);
    }
    for (relation, radius) in [
        (TargetRelation::Enemy, radii.enemy),
        (TargetRelation::Ally, radii.ally),
    ] {
        if radius > 0.0 {
            replace(bodies(Some(relation), radius), radius);
        }
    }
    Ok(selected)
}

pub struct HitscanShot {
    pub origin: Vec3,
    pub direction: Vec3,
    pub reach: f64,
    pub hit: HitDefinition,
    pub actor_radii: ActorRadii,
    pub map_radius: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impact {
    pub entity: u32,
    pub distance: f64,
    pub damage: f64,
    pub critical: bool,
    pub loadout: Option<u64>,
    /// The health change's damage tags (the struck body's `0011.025`).
    pub tags: DamageTags,
    /// What the body takes as healing when it is an ally the hit strikes
    /// ([`HitDefinition::ally_heal`]); 0: an ally takes nothing.
    pub heal: f64,
}

impl HitscanShot {
    /// A shot along a direction from an origin: a player's aim, turned by
    /// his volley's spread, or a bot's yaw (combat.py `_shoot`).
    pub fn along(
        origin: Vec3,
        direction: Vec3,
        reach: f64,
        hit: HitDefinition,
        actor_radii: ActorRadii,
        map_radius: f64,
    ) -> Self {
        Self {
            origin,
            direction,
            reach: if reach == 0.0 { DEFAULT_REACH } else { reach },
            hit,
            actor_radii,
            map_radius,
        }
    }

    /// Resolve eligible actors with the same native pass ordering as a
    /// projectile. Hitscan volleys have no authored map sphere pass.
    pub fn resolve(
        &self,
        targets: &[ActorTarget],
        accepts: impl FnMut(u32) -> bool,
        mut wall: impl FnMut(
            Vec3,
            Vec3,
            f64,
            f64,
        ) -> Result<Option<crate::projectile_flight::WallHit>, IndexError>,
    ) -> Result<Option<Impact>, IndexError> {
        if !self.hit.amount.is_finite() || (self.hit.amount <= 0.0 && self.hit.aura.is_none()) {
            return Ok(None);
        }
        let result = contact(
            self.origin,
            self.direction,
            self.reach,
            self.actor_radii,
            self.map_radius,
            targets,
            &[],
            accepts,
            |radius| wall(self.origin, self.direction, self.reach, radius),
        )?;
        let Some((
            distance,
            Contact::Body {
                entity,
                critical: head,
            },
        )) = result
        else {
            return Ok(None);
        };
        Ok(Some(Impact {
            entity,
            distance,
            damage: self.hit.damage_at(distance, head),
            critical: head && self.hit.critical > 1.0,
            loadout: self.hit.loadout,
            tags: self.hit.tags,
            heal: self.hit.ally_heal(),
        }))
    }
}

pub(crate) fn aim_direction(command: &Command) -> Vec3 {
    let (yaw, pitch) = command.aim();
    let (y_sin, y_cos) = (f64::from(yaw) * ANGLE_STEP).sin_cos();
    let (p_sin, p_cos) = (f64::from(pitch) * ANGLE_STEP).sin_cos();
    [y_sin * p_cos, -p_sin, y_cos * p_cos]
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_physics::collision::index::{SceneTriangle, TriangleIndex};
    use lucy_script::weapons::DamageFalloff;
    use lucy_wire::commands::Click;

    fn enemies(targets: impl IntoIterator<Item = (u32, TargetPose)>) -> Vec<ActorTarget> {
        targets
            .into_iter()
            .map(|(entity, pose)| ActorTarget {
                entity,
                pose,
                relation: TargetRelation::Enemy,
            })
            .collect()
    }

    fn wall(distance: f64) -> crate::projectile_flight::WallHit {
        crate::projectile_flight::WallHit {
            distance,
            point: [0.0, 0.0, distance],
            normal: [0.0, 0.0, -1.0],
        }
    }

    const MOVER: u16 = 0x18;
    const RIFLE: HitDefinition = HitDefinition {
        amount: 20.0,
        loadout: Some(0x0b90_0000_0000_008d),
        critical: 2.0,
        falloff: Some(DamageFalloff {
            start: 30.0,
            end: 50.0,
            floor: 0.3,
        }),
        tags: DamageTags::NONE,
        allies: false,
        damage: true,
        filter: None,
        aura: None,
    };

    fn standing(x: f64, z: f64) -> TargetPose {
        TargetPose {
            feet: [x, 0.0, z],
            height: 1.8,
            radius: 0.5,
            eye: 1.55,
            yaw: 0.0,
            shapes: None,
        }
    }

    #[test]
    fn selects_one_body_and_applies_map_occlusion_and_critical_damage() {
        let wall = |z: f64| {
            TriangleIndex::new([SceneTriangle {
                vertices: [[-5.0, 0.0, z], [5.0, 0.0, z], [0.0, 5.0, z]],
                mask: MOVER,
                surface: 3,
            }])
            .unwrap()
        };
        let blocked = wall(4.0);
        let behind = wall(11.0);
        let coincident = wall(9.5);
        let direct = HitscanShot::along(
            [0.0, 1.0, 0.0],
            aim_direction(&Command::default()),
            180.0,
            RIFLE,
            ActorRadii::default(),
            0.0,
        );
        let targets = [
            (1, standing(0.0, 12.0)),
            (2, standing(0.0, 10.0)),
            (3, standing(0.0, 10.0)),
        ];
        let resolve = |world: &TriangleIndex| {
            direct
                .resolve(
                    &enemies(targets.clone()),
                    |_| true,
                    |origin, direction, distance, _| {
                        world
                            .cast_ray(origin, direction, distance, MOVER)
                            .map(|hit| {
                                hit.map(|hit| crate::projectile_flight::WallHit {
                                    distance: hit.distance,
                                    point: hit.point,
                                    normal: hit.normal,
                                })
                            })
                    },
                )
                .unwrap()
        };
        assert!(resolve(&blocked).is_none());
        let hit = resolve(&behind).unwrap();
        assert_eq!(
            hit,
            Impact {
                entity: 2,
                distance: 9.5,
                damage: 20.0,
                critical: false,
                loadout: RIFLE.loadout,
                tags: RIFLE.tags,
                heal: 0.0,
            }
        );
        assert_eq!(resolve(&coincident), Some(hit));
        let headshot = HitscanShot {
            origin: [0.0, 1.4, 0.0],
            ..direct
        };
        let hit = headshot
            .resolve(&enemies(targets.clone()), |_| true, |_, _, _, _| Ok(None))
            .unwrap()
            .unwrap();
        assert_eq!(hit.entity, 2);
        assert!(hit.critical);
        assert_eq!(hit.damage, 40.0);
        let inside = HitscanShot {
            origin: [0.0, 1.0, 10.0],
            ..headshot
        };
        assert_eq!(
            inside
                .resolve(&enemies(targets.clone()), |_| true, |_, _, _, _| Ok(None))
                .unwrap()
                .unwrap()
                .distance,
            0.0
        );
        let short = HitscanShot {
            reach: 9.499,
            ..inside
        };
        let short = HitscanShot {
            origin: [0.0, 1.0, 0.0],
            ..short
        };
        assert!(
            short
                .resolve(&enemies(targets), |_| true, |_, _, _, _| Ok(None))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn relation_widths_use_native_point_map_enemy_ally_order() {
        let origin = [0.0, 1.0, 0.0];
        let direction = [0.0, 0.0, 1.0];
        let targets = [
            ActorTarget {
                entity: 1,
                pose: standing(1.0, 4.0),
                relation: TargetRelation::Ally,
            },
            ActorTarget {
                entity: 2,
                pose: standing(1.0, 4.0),
                relation: TargetRelation::Enemy,
            },
        ];
        let radii = ActorRadii {
            enemy: 0.5,
            ally: 0.5,
        };
        // Neither point cast meets a body. Equal enemy/ally tangent hits
        // retain the enemy pass, not the first actor in candidate order.
        let selected = contact(
            origin,
            direction,
            20.0,
            radii,
            0.0,
            &targets,
            &[],
            |_| true,
            |_| Ok(None),
        )
        .unwrap()
        .unwrap();
        assert!(matches!(selected, (4.0, Contact::Body { entity: 2, .. })));
        // Equal travel+radius retains the earlier map-sphere pass.
        let selected = contact(
            origin,
            direction,
            20.0,
            radii,
            0.75,
            &targets,
            &[],
            |_| true,
            |radius| Ok(Some(wall(if radius == 0.0 { 10.0 } else { 3.75 }))),
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            selected,
            (3.75, Contact::Map { radius: 0.75, .. })
        ));
        // A point-map hit ties an expanded actor's travel+radius too.
        let selected = contact(
            origin,
            direction,
            20.0,
            radii,
            0.0,
            &targets,
            &[],
            |_| true,
            |_| Ok(Some(wall(4.5))),
        )
        .unwrap()
        .unwrap();
        assert!(matches!(selected, (4.5, Contact::Map { radius: 0.0, .. })));
        // An eligible POINT actor short-circuits all positive-radius passes,
        // even though another actor's expanded entry would be much earlier.
        let point = ActorTarget {
            entity: 3,
            pose: standing(0.0, 8.0),
            relation: TargetRelation::Enemy,
        };
        let targets = [targets[0].clone(), targets[1].clone(), point];
        let mut casts = Vec::new();
        let selected = contact(
            origin,
            direction,
            20.0,
            radii,
            0.75,
            &targets,
            &[],
            |_| true,
            |radius| {
                casts.push(radius);
                Ok(None)
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(selected, (7.5, Contact::Body { entity: 3, .. })));
        assert_eq!(casts, [0.0]);
        // Scoped Ana: width comes from the ally expression, not the enemy
        // width. The same lateral enemy is missed by its zero-radius pass.
        for width in [0.3_f32, 0.4_f32] {
            let shot = HitscanShot::along(
                origin,
                direction,
                20.0,
                RIFLE,
                ActorRadii {
                    enemy: 0.0,
                    ally: f64::from(width),
                },
                0.0,
            );
            let mut target = ActorTarget {
                entity: 4,
                pose: standing(0.75, 3.0),
                relation: TargetRelation::Enemy,
            };
            assert!(
                shot.resolve(
                    std::slice::from_ref(&target),
                    |_| true,
                    |_, _, _, _| Ok(None)
                )
                .unwrap()
                .is_none()
            );
            target.relation = TargetRelation::Ally;
            assert_eq!(
                shot.resolve(
                    std::slice::from_ref(&target),
                    |_| true,
                    |_, _, _, _| Ok(None)
                )
                .unwrap()
                .unwrap()
                .entity,
                4
            );
        }
    }

    #[test]
    fn uses_click_aim_and_interpolates_view_time_across_wrap() {
        let command = Command {
            frame: 1,
            yaw: 0,
            extra: 12,
            click: Some(Click {
                yaw: 16_384,
                pitch: 0,
                subframe: u8::MAX,
            }),
            ..Command::default()
        };
        let shot = HitscanShot::along(
            [0.0, 1.0, 0.0],
            aim_direction(&command),
            0.0,
            RIFLE,
            ActorRadii::default(),
            0.0,
        );
        assert_eq!(shot.reach, DEFAULT_REACH);
        assert!((shot.direction[0] - 1.0).abs() < 1e-12 && shot.direction[2].abs() < 1e-12);
        let before = standing(8.0, 0.0);
        let crouched = TargetPose {
            height: 1.2,
            eye: 1.05,
            ..standing(12.0, 0.0)
        };
        let mut history = TargetHistory::new(Some(u32::MAX));
        history.record(u32::MAX, before);
        history.record(1, crouched.clone());
        history.record(0, standing(50.0, 0.0)); // a late sample cannot reorder the history
        let pose = history
            .at(ViewFrame::from_command(&command, 16_000), crouched.clone())
            .unwrap();
        assert_eq!(pose.feet, [10.5, 0.0, 0.0]);
        assert_eq!((pose.height, pose.eye), (1.2, 1.05));
        assert!(
            shot.resolve(&enemies([(7, pose)]), |_| true, |_, _, _, _| Ok(None))
                .unwrap()
                .unwrap()
                .critical
        );
        let early = Command {
            extra: 48,
            ..command
        };
        assert!(
            history
                .at(ViewFrame::from_command(&early, 16_000), crouched)
                .is_none()
        );
    }

    #[test]
    fn history_clamps_to_retained_samples_and_keeps_current_radius() {
        let mut history = TargetHistory::new(None);
        for tick in 0..70 {
            history.record(tick, standing(f64::from(tick), 0.0));
        }
        let current = TargetPose {
            radius: 0.4,
            ..standing(100.0, 0.0)
        };
        let seen = |frame| {
            history
                .at(
                    ViewFrame::from_command(
                        &Command {
                            frame,
                            ..Command::default()
                        },
                        16_000,
                    ),
                    current.clone(),
                )
                .unwrap()
        };
        assert_eq!((seen(0).feet[0], seen(0).radius), (6.0, 0.4));
        assert_eq!(seen(69).feet, [69.0, 0.0, 0.0]);
        assert_eq!(seen(100).feet, [69.0, 0.0, 0.0]);
    }

    fn sphere(centre: Vec3, radius: f64, critical: bool) -> HitShape {
        HitShape {
            a: centre,
            b: centre,
            radius,
            critical,
            fixed: true,
        }
    }

    fn shaped(feet: Vec3, yaw: f64, shapes: &[HitShape]) -> TargetPose {
        TargetPose {
            feet,
            yaw,
            shapes: Some(shapes.into()),
            ..standing(0.0, 0.0)
        }
    }

    fn level(origin: Vec3, direction: Vec3) -> HitscanShot {
        HitscanShot::along(origin, direction, 180.0, RIFLE, ActorRadii::default(), 0.0)
    }

    fn first(shot: &HitscanShot, targets: &[(u32, TargetPose)]) -> Option<Impact> {
        shot.resolve(
            &enemies(targets.iter().cloned()),
            |_| true,
            |_, _, _, _| Ok(None),
        )
        .unwrap()
    }

    #[test]
    fn a_body_with_shapes_is_hit_by_them_turned_by_its_facing() {
        // An arm out to the body's right (+X), as the capsule would not
        // have it.
        let arm = [HitShape {
            a: [0.4, 1.2, 0.0],
            b: [0.9, 1.2, 0.0],
            radius: 0.1,
            critical: false,
            fixed: true,
        }];
        let shot = level([0.8, 1.2, -5.0], [0.0, 0.0, 1.0]);
        let facing_ahead = shaped([0.0; 3], 0.0, &arm);
        let hit = first(&shot, &[(1, facing_ahead)]).unwrap();
        assert!((hit.distance - 4.9).abs() < 1e-9, "{hit:?}");
        assert!(!hit.critical);
        // A quarter turn swings the arm to -Z: the same shot passes by,
        // where the capsule (radius 0.5) would not have hit either way.
        let turned = shaped([0.0; 3], std::f64::consts::FRAC_PI_2, &arm);
        assert!(first(&shot, &[(1, turned.clone())]).is_none());
        let along_the_arm = level([-5.0, 1.2, -0.8], [1.0, 0.0, 0.0]);
        let hit = first(&along_the_arm, &[(1, turned)]).unwrap();
        assert!((hit.distance - 4.9).abs() < 1e-9, "{hit:?}");
    }

    #[test]
    fn only_the_critical_shape_is_critical() {
        let body = [
            sphere([0.0, 1.2, 0.0], 0.4, false),
            sphere([0.0, 1.9, 0.0], 0.15, true),
        ];
        let target = [(1, shaped([0.0, 0.0, 10.0], 0.0, &body))];
        let at = |height| first(&level([0.0, height, 0.0], [0.0, 0.0, 1.0]), &target);
        let head = at(1.9).unwrap();
        assert!(head.critical);
        assert_eq!(head.damage, 40.0);
        assert!((head.distance - 9.85).abs() < 1e-9);
        // Above the capsule's head line (eye 1.55 less 0.2) but on the body.
        let chest = at(1.45).unwrap();
        assert!(!chest.critical);
        assert_eq!(chest.damage, 20.0);
        assert!(at(2.1).is_none());
    }

    /// The physics body's fixed shapes decide a ray that enters one, even
    /// behind a posed hit-list shape it entered first (the client's
    /// `0x7FF789B00C50`): a Training Bot's assembly holds its posed chest
    /// where its fixed head is, and the client's shots there hit the head
    /// (game runs 2026-11-22, refs report `CombatFeel.md`). A ray that
    /// misses every fixed shape meets the posed ones.
    #[test]
    fn the_fixed_shapes_decide_before_the_posed_ones() {
        let posed = |centre, radius, critical| HitShape {
            fixed: false,
            ..sphere(centre, radius, critical)
        };
        let body = [
            posed([0.0, 1.66, 0.0], 0.48, false),
            posed([0.0, 3.0, 0.0], 0.3, true),
            sphere([0.0, 1.98, 0.0], 0.44, true),
            sphere([0.0, 1.37, 0.0], 0.48, false),
        ];
        let target = [(1, shaped([0.0, 0.0, 10.0], 0.0, &body))];
        let at = |height| first(&level([0.0, height, 0.0], [0.0, 0.0, 1.0]), &target);
        // The posed chest is entered 9.555 m out, the fixed head 9.583 m.
        let head = at(1.84).unwrap();
        assert!(head.critical);
        assert!((head.distance - (10.0 - (0.44f64.powi(2) - 0.14f64.powi(2)).sqrt())).abs() < 1e-9);
        // Above the fixed shapes, a posed head is struck.
        let high = at(3.0).unwrap();
        assert!(high.critical);
        assert!((high.distance - 9.7).abs() < 1e-9);
    }

    #[test]
    fn the_nearest_shape_of_all_bodies_wins() {
        // A shield arm in front of the head: the shot enters the arm first.
        let body = [
            sphere([0.0, 1.6, 0.0], 0.2, true),
            sphere([0.0, 1.6, -0.5], 0.1, false),
        ];
        let near = shaped([0.0, 0.0, 10.0], 0.0, &body);
        let shot = level([0.0, 1.6, 0.0], [0.0, 0.0, 1.0]);
        let hit = first(&shot, &[(1, near.clone())]).unwrap();
        assert!((hit.distance - 9.4).abs() < 1e-9);
        assert!(!hit.critical);
        // Turned around, the arm is behind the head.
        let back = shaped([0.0, 0.0, 10.0], std::f64::consts::PI, &body);
        let hit = first(&shot, &[(1, back)]).unwrap();
        assert!((hit.distance - 9.8).abs() < 1e-9);
        assert!(hit.critical);
        // A capsule body in front of it takes the shot, by the eye rule: its
        // top cap (1.3 m up, 0.5 m round) 0.4 m before its axis at 1.6 m.
        let hit = first(&shot, &[(1, near), (2, standing(0.0, 8.0))]).unwrap();
        assert_eq!((hit.entity, hit.critical), (2, true));
        assert!((hit.distance - 7.6).abs() < 1e-9, "{hit:?}");
    }

    #[test]
    fn history_rewinds_the_facing_along_the_shorter_turn() {
        let body = [sphere([0.0, 1.0, 0.0], 0.3, false)];
        let mut history = TargetHistory::new(None);
        history.record(10, shaped([0.0; 3], 3.0, &body));
        history.record(12, shaped([2.0, 0.0, 0.0], -3.0, &body));
        let current = shaped([5.0, 0.0, 0.0], 1.0, &body);
        let seen = |frame| {
            let command = Command {
                frame,
                ..Command::default()
            };
            history
                .at(ViewFrame::from_command(&command, 16_000), current.clone())
                .unwrap()
        };
        let middle = seen(11);
        assert_eq!(middle.feet, [1.0, 0.0, 0.0]);
        // From 3.0 to -3.0 rad through pi, not through 0.
        assert!(
            (middle.yaw - std::f64::consts::PI).abs() < 1e-12,
            "{}",
            middle.yaw
        );
        assert_eq!(middle.shapes.as_deref(), Some(&body[..]));
        assert_eq!(seen(10).yaw, 3.0);
        assert_eq!(seen(20).yaw, -3.0);
    }

    /// A bot's shapes are posed each tick; a rewound shot meets the pose
    /// of the retained tick nearest its view, not the body's pose now.
    #[test]
    fn history_rewinds_the_pose() {
        let low = [sphere([0.0, 1.0, 0.0], 0.3, false)];
        let high = [sphere([0.0, 2.0, 0.0], 0.3, true)];
        let mut history = TargetHistory::new(None);
        history.record(10, shaped([0.0; 3], 0.0, &low));
        history.record(12, shaped([0.0; 3], 0.0, &high));
        let current = shaped([0.0; 3], 0.0, &[sphere([0.0, 3.0, 0.0], 0.3, false)]);
        let seen = |frame| {
            let command = Command {
                frame,
                ..Command::default()
            };
            history
                .at(ViewFrame::from_command(&command, 16_000), current.clone())
                .unwrap()
        };
        assert_eq!(seen(10).shapes.as_deref(), Some(&low[..]));
        assert_eq!(seen(12).shapes.as_deref(), Some(&high[..]));
        assert_eq!(seen(20).shapes.as_deref(), Some(&high[..]));
        let at = |height: f64, frame| {
            first(
                &level([0.0, height, -5.0], [0.0, 0.0, 1.0]),
                &[(1, seen(frame))],
            )
        };
        assert!(at(1.0, 10).is_some_and(|hit| !hit.critical));
        assert!(at(1.0, 12).is_none());
        assert!(at(2.0, 12).is_some_and(|hit| hit.critical));
        assert!(at(3.0, 12).is_none());
    }

    /// The reference's capsule rule (combat.py `ray_capsule`, the head from
    /// the eye less 0.2 m), which players' bodies keep, on a Practice Range
    /// bot's capsule. The bot itself is now hit by its shapes (below).
    #[test]
    #[ignore = "requires a derived 104319 Practice Range scene"]
    fn practice_capsule_hits_match_reference_geometry() {
        use crate::scene_assets::SceneAssets;
        use lucy_content::maps::GameMap;

        let root = lucy_testkit::runtime_dir();
        let scene = SceneAssets::load(&root)
            .unwrap()
            .prepare(GameMap::practice_range())
            .unwrap();
        let bot = scene.bots().iter().find(|bot| bot.spawn.team == 1).unwrap();
        let target = TargetPose {
            shapes: None,
            ..scene.bot_target(bot)
        };
        let trace = |yaw, distance, height, frame| {
            let [x, y, z] = target.feet;
            let origin = if yaw == 0 {
                [x, y + height, z - distance]
            } else {
                [x - distance, y + height, z]
            };
            let command = Command {
                yaw,
                frame,
                ..Command::default()
            };
            HitscanShot::along(
                origin,
                aim_direction(&command),
                180.0,
                RIFLE,
                ActorRadii::default(),
                0.0,
            )
            .resolve(
                &enemies([(bot.entity, target.clone())]),
                |_| true,
                |origin, direction, length, _| {
                    scene
                        .hitscan_wall(origin, direction, length, None)
                        .map(|hit| hit.map(wall))
                },
            )
            .unwrap()
        };
        assert!(trace(0, 8.0, 1.0, 1000).is_none());
        let chest = trace(16_384, 8.0, 1.0, 1000).unwrap();
        assert_eq!(
            (chest.entity, chest.distance, chest.damage),
            (bot.entity, 7.5, 20.0)
        );
        let far = trace(16_384, 40.0, 1.55, 1000).unwrap();
        assert!(far.critical);
        assert!((far.distance - 39.502_506_281_446_74).abs() < 1e-9);
        assert!((far.damage - 26.696_491_205_974_56).abs() < 1e-9);
    }

    /// A Practice Range Training Bot as its hit shapes place it: its seven
    /// hit-list shapes posed at the start of its clock, then its physics
    /// body's seven fixed ones (its idle pose's first frame, hovering 0.5 m
    /// up with its arms down), facing its yaw: a shot from its side passing
    /// under it 0.15 m above its feet misses, where its capsule (from the
    /// feet) took it; a shot at its 2 m eye hits the head and is critical;
    /// one at 1.5 m, where the rest pose had the head, hits the chest and
    /// is not.
    #[test]
    #[ignore = "requires a derived 104319 Practice Range scene"]
    fn a_practice_bot_is_hit_by_its_shapes() {
        use crate::scene_assets::SceneAssets;
        use lucy_content::maps::GameMap;

        let scene = SceneAssets::load(lucy_testkit::runtime_dir())
            .unwrap()
            .prepare(GameMap::practice_range())
            .unwrap();
        let bot = scene.bots().iter().find(|bot| bot.spawn.team == 1).unwrap();
        let target = scene.bot_target(bot);
        let shapes = target.shapes.clone().unwrap();
        assert_eq!(shapes.len(), 14);
        assert_eq!(shapes.iter().filter(|shape| shape.fixed).count(), 7);
        let (sin, cos) = target.yaw.sin_cos();
        let forward = [sin, 0.0, cos];
        // The body's +X, to one side.
        let side = [cos, 0.0, -sin];
        let point = |ahead: f64, aside: f64, height: f64| -> Vec3 {
            std::array::from_fn(|axis| {
                target.feet[axis]
                    + forward[axis] * ahead
                    + side[axis] * aside
                    + if axis == 1 { height } else { 0.0 }
            })
        };
        let shoot = |pose: &TargetPose, origin: Vec3, direction: Vec3| {
            HitscanShot::along(origin, direction, 180.0, RIFLE, ActorRadii::default(), 0.0)
                .resolve(
                    &enemies([(bot.entity, pose.clone())]),
                    |_| true,
                    |_, _, _, _| Ok(None),
                )
                .unwrap()
        };
        let under = point(0.0, -8.0, 0.15);
        assert!(shoot(&target, under, side).is_none());
        let capsule = TargetPose {
            shapes: None,
            ..target.clone()
        };
        assert!(shoot(&capsule, under, side).is_some());
        let back = forward.map(|part| -part);
        let head = shoot(&target, point(8.0, 0.0, 2.0), back).unwrap();
        assert!(head.critical, "{head:?}");
        assert_eq!(head.damage, 40.0);
        // The fixed head sphere: 0.44 m round, its centre 1.9794 m up and
        // 0.0076 m back.
        let reach =
            8.0 + 0.007_644_56 - (0.44_f64.powi(2) - (2.0 - 1.979_360_3_f64).powi(2)).sqrt();
        assert!((head.distance - reach).abs() < 1e-6, "{head:?}");
        let chest = shoot(&target, point(8.0, 0.0, 1.5), back).unwrap();
        assert!(!chest.critical, "{chest:?}");
        assert_eq!(chest.damage, 20.0);
        // The chest sphere: 0.48 m round, its centre 1.37 m up.
        assert!((chest.distance - 7.54).abs() < 0.01, "{chest:?}");
    }

    /// A standing placeable's model meets a shot nearer than the map's wall
    /// behind it; while its group is off in the movers' world (the
    /// placeable gone) the shot passes it, and a model behind the wall
    /// never wins. An animated part meets only a script's ray, where the
    /// movers' world has moved it.
    #[test]
    fn placeable_models_meet_rays_while_their_group_is_on() {
        use lucy_physics::collision::cache::{Mesh, Placement, Shape, Triangle};
        use lucy_physics::contact::{
            math::ContactFrame,
            round::{RoundShape, Sphere},
            world::{StaticGeometry, StaticShape},
        };
        let wall = |z: f32| {
            let shape = Shape::Mesh {
                mask: 0x1FDF,
                mesh: Mesh {
                    vertices: vec![[-5.0, 0.0, z], [5.0, 0.0, z], [0.0, 5.0, z]],
                    triangles: vec![Triangle {
                        corners: [0, 1, 2],
                        wings: [-1; 3],
                        mask: 0x1FDF,
                        surface: 0,
                    }],
                },
            };
            let placement = Placement {
                model: 0,
                group: 0,
                translation: [0.0; 3],
                scale: [1.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
            };
            CollisionScene::placed_model(&[shape], placement).unwrap()
        };
        let map = wall(10.0);
        // Group 2: one animated part (a moving shape), its wall at z 0 in
        // its own frame.
        let part = StaticShape::new(
            StaticGeometry::Round {
                shape: RoundShape::Sphere(Sphere {
                    center: [0.0; 3],
                    radius: 0.5,
                }),
                mask: 0x1FDF,
            },
            Some(ContactFrame::IDENTITY),
            0,
        )
        .unwrap()
        .moving();
        let contacts = Arc::new(
            ContactWorld::new(Vec::new())
                .unwrap()
                .with_switched(vec![Vec::new(), Vec::new(), vec![part]])
                .unwrap(),
        );
        let rays = PlaceableRays::new(
            Arc::clone(&contacts),
            vec![(0, 0x8000_0001, wall(5.0)), (1, 0x8000_0002, wall(15.0))],
            vec![(2, 0x8000_0003, 0, 0x1000, wall(0.0))],
            vec![(0, 0x8000_0003, 0x1000)],
            Vec::new(),
        );
        let cast = |caster: Option<u32>, mask, animated| {
            rays.cast_ray(
                &map,
                caster,
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                50.0,
                mask,
                animated,
            )
            .unwrap()
        };
        let sweep = |caster: Option<u32>, mask, animated| {
            rays.sweep_sphere(
                &map,
                caster,
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 50.0],
                0.25,
                mask,
                animated,
            )
            .unwrap()
        };
        let point_cast = |origin, length, caster, animated, including_origin| {
            let cast = if including_origin {
                PlaceableRays::cast_ray_including_origin
            } else {
                PlaceableRays::cast_ray
            };
            cast(
                &rays,
                &map,
                caster,
                origin,
                [0.0, 0.0, 1.0],
                length,
                0x1FDF,
                animated,
            )
            .unwrap()
        };
        // Native point queries retain exact and sub-micrometre contacts;
        // hitscan and script rays keep their existing positive-distance cutoff.
        let near = f64::from(f32::EPSILON) * 2.0;
        for distance in [0.0, near] {
            let origin = [0.0, 1.0, 10.0 - distance];
            assert!(point_cast(origin, 1.0, None, false, false).is_none());
            let hit = point_cast(origin, 1.0, None, false, true).unwrap();
            assert_eq!((hit.distance, hit.point), (distance, [0.0, 1.0, 10.0]));
        }
        let swept_distance = |caster| sweep(caster, 0x1FDF, false).unwrap().fraction * 50.0;
        let distance = |caster: Option<u32>| cast(caster, 0x1FDF, false).unwrap().distance;
        assert_eq!(distance(None), 10.0);
        assert!((swept_distance(None) - 9.75).abs() < 0.0001);
        contacts.switch(1, true);
        assert_eq!(distance(None), 10.0);
        assert!((swept_distance(None) - 9.75).abs() < 0.0001);
        contacts.switch(0, true);
        assert_eq!(distance(None), 5.0);
        assert!((swept_distance(None) - 4.75).abs() < 0.0001);
        // A placeable's own ray passes its model.
        assert_eq!(distance(Some(0x8000_0001)), 10.0);
        assert!((swept_distance(Some(0x8000_0001)) - 9.75).abs() < 0.0001);
        for distance in [0.0, near] {
            let origin = [0.0, 1.0, 5.0 - distance];
            assert!(point_cast(origin, 1.0, None, false, false).is_none());
            let hit = point_cast(origin, 1.0, None, false, true).unwrap();
            assert_eq!((hit.distance, hit.point), (distance, [0.0, 1.0, 5.0]));
            assert!(point_cast(origin, 1.0, Some(0x8000_0001), false, true).is_none());
        }
        let origin = [0.0, 1.0, 5.0 - near];
        assert_eq!(
            point_cast(origin, near, None, false, true)
                .unwrap()
                .distance,
            near
        );
        assert!(point_cast(origin, near * 0.5, None, false, true).is_none());
        contacts.switch(0, false);
        assert!(point_cast(origin, 1.0, None, false, true).is_none());
        contacts.switch(0, true);
        // A mask the model doesn't stop passes it.
        assert!(cast(None, 0x2000, false).is_none());
        assert!(sweep(None, 0x2000, false).is_none());
        // The animated part, moved 3 m along z, meets a script's ray where
        // it stands now, and a shot's not at all.
        contacts.switch(0, false);
        contacts.switch(2, true);
        let frame = ContactFrame {
            translation: [0.0, 0.0, 3.0],
            ..ContactFrame::IDENTITY
        };
        contacts.place([(0, frame)]).unwrap();
        let hit = cast(None, 0x1FDF, true).unwrap();
        assert_eq!((hit.distance, hit.point), (3.0, [0.0, 1.0, 3.0]));
        assert_eq!(distance(None), 10.0);
        let sphere = sweep(None, 0x1FDF, true).unwrap();
        assert!((sphere.fraction * 50.0 - 2.75).abs() < 0.0001);
        assert!((sphere.point[2] - 2.99).abs() < 0.0001);
        assert!(sphere.normal[2] < -0.9999);
        assert_eq!(sphere.mask, 0x1FDF);
        assert!((swept_distance(None) - 9.75).abs() < 0.0001);
        let own = sweep(Some(0x8000_0003), 0x1FDF, true).unwrap();
        assert!((own.fraction * 50.0 - 9.75).abs() < 0.0001);
        assert!(sweep(None, 0x2000, true).is_none());
        for distance in [0.0, near] {
            let origin = [0.0, 1.0, 3.0 - distance];
            assert!(point_cast(origin, 1.0, None, true, false).is_none());
            let hit = point_cast(origin, 1.0, None, true, true).unwrap();
            assert_eq!((hit.distance, hit.point), (distance, [0.0, 1.0, 3.0]));
            assert!(point_cast(origin, 1.0, None, false, true).is_none());
            assert!(point_cast(origin, 1.0, Some(0x8000_0003), true, true).is_none());
        }
        let origin = [0.0, 1.0, 3.0 - near];
        assert_eq!(
            point_cast(origin, near, None, true, true).unwrap().distance,
            near
        );
        assert!(point_cast(origin, near * 0.5, None, true, true).is_none());
        contacts.switch(2, false);
        assert!(point_cast(origin, 1.0, None, true, true).is_none());
        contacts.switch(2, true);

        // Turn the local wall into a floor. The sphere reaches it while
        // its centre ray still ends above it; the witness stays on the
        // padded obstacle, not at the moving sphere's centre.
        let half_turn = std::f32::consts::FRAC_1_SQRT_2;
        contacts
            .place([(
                0,
                ContactFrame {
                    translation: [0.0, 3.0, 0.0],
                    rotation: [half_turn, 0.0, 0.0, half_turn],
                },
            )])
            .unwrap();
        let floor = rays
            .sweep_sphere(
                &map,
                None,
                [0.0, 4.0, 1.0],
                [0.0, 3.1, 1.0],
                0.25,
                0x1FDF,
                true,
            )
            .unwrap()
            .unwrap();
        let centre_y = 4.0 - 0.9 * floor.fraction;
        assert!((centre_y - 3.25).abs() < 0.0001);
        assert!((floor.point[1] - 3.01).abs() < 0.0001);
        assert!((floor.point[2] - 1.0).abs() < 0.0001);
        assert!(floor.normal[1] > 0.9999);
        assert_eq!(floor.mask, 0x1FDF);
        assert!(
            rays.cast_ray(
                &map,
                None,
                [0.0, 4.0, 1.0],
                [0.0, -1.0, 0.0],
                0.9,
                0x1FDF,
                true,
            )
            .unwrap()
            .is_none()
        );
        contacts.switch(2, false);
        assert!(
            rays.sweep_sphere(
                &map,
                None,
                [0.0, 4.0, 1.0],
                [0.0, 3.1, 1.0],
                0.25,
                0x1FDF,
                true,
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn native_predicate_rejection_does_not_hide_the_next_hitscan_body() {
        // Exercise both the initial point pass and the expanded enemy pass.
        for (lateral, radius) in [(0.0, 0.0), (0.75, 0.5)] {
            let shot = HitscanShot::along(
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                20.0,
                RIFLE,
                ActorRadii {
                    enemy: radius,
                    ally: radius,
                },
                0.0,
            );
            let bodies = enemies([
                (1, standing(lateral, 2.0)),
                (2, standing(lateral, 4.0)),
                (3, standing(8.0, 1.0)),
            ]);
            let mut queried = Vec::new();
            let impact = shot
                .resolve(
                    &bodies,
                    |entity| {
                        queried.push(entity);
                        entity == 2
                    },
                    |_, _, _, _| Ok(None),
                )
                .unwrap()
                .unwrap();
            assert_eq!(queried, [1, 2]);
            assert_eq!(impact.entity, 2);
            assert_eq!(impact.damage, 20.0);
            let aura_only = HitscanShot::along(
                shot.origin,
                shot.direction,
                shot.reach,
                HitDefinition {
                    amount: 0.0,
                    damage: false,
                    allies: true,
                    aura: Some(0x04a0_0000_0000_02c8),
                    ..RIFLE
                },
                shot.actor_radii,
                0.0,
            );
            let ally = ActorTarget {
                entity: 2,
                pose: standing(lateral, 4.0),
                relation: TargetRelation::Ally,
            };
            let impact = aura_only
                .resolve(&[ally], |_| true, |_, _, _, _| Ok(None))
                .unwrap()
                .unwrap();
            assert_eq!((impact.damage, impact.heal), (0.0, 0.0));
        }
    }

    #[test]
    fn selector_queries_preserve_body_categories_entities_flags_and_exclusions() {
        use lucy_physics::{
            collision::cache::Placement,
            contact::{
                round::{RoundShape, Sphere},
                world::{StaticGeometry, StaticShape},
            },
        };
        use lucy_script::vm::placement::{PlacementCast, PlacementOverlap};
        let shape = |z| {
            StaticShape::new(
                StaticGeometry::Round {
                    shape: RoundShape::Sphere(Sphere {
                        center: [0.0, 0.0, z],
                        radius: 1.0,
                    }),
                    mask: 0x40,
                },
                None,
                1,
            )
            .unwrap()
        };
        let contacts = Arc::new(
            ContactWorld::new(vec![shape(8.0)])
                .unwrap()
                .with_switched(vec![vec![shape(4.0)]])
                .unwrap(),
        );
        // Switched groups start off; this models a published live model.
        assert!(contacts.switch(0, true));
        let shape_id = contacts.group_shapes(0).start;
        let scene = CollisionScene::placed_model(
            &[],
            Placement {
                model: 0,
                group: 0,
                translation: [0.0; 3],
                scale: [1.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
            },
        )
        .unwrap();
        const ENTITY: u32 = 0x8000_0001;
        const PROFILE: u64 = 0x0690_0000_0000_012F;
        let map = SceneRays {
            scene: Arc::new(scene),
            placeables: Arc::new(PlaceableRays::new(
                Arc::clone(&contacts),
                Vec::new(),
                Vec::new(),
                vec![(shape_id, ENTITY, 0x1000)],
                vec![(ENTITY, 0x0E90_0000_0000_002A)],
            )),
            profiles: Arc::new(RayProfiles {
                profiles: HashMap::from([(
                    PROFILE,
                    RayProfile {
                        map: 0x40,
                        body: 0x1081,
                        hit_shapes: false,
                    },
                )]),
            }),
        };
        let mut query = PlacementCast {
            start: [0.0; 3],
            end: [0.0, 0.0, 12.0],
            radius: 0.0,
            profile: Some(PROFILE),
            ignore: &[],
        };
        let hit = map.placement_cast(&query).unwrap().unwrap();
        assert_eq!(
            (hit.entity, hit.point, hit.surface),
            (ENTITY, [0.0, 0.0, 3.0], 0x10000)
        );
        assert_eq!(map.placement_overlap_ignored(ENTITY), Some(true));
        let ignore = [ENTITY];
        query.ignore = &ignore;
        let hit = map.placement_cast(&query).unwrap().unwrap();
        assert_eq!((hit.entity, hit.point), (0, [0.0, 0.0, 7.0]));
        query.ignore = &[];
        query.profile = None; // Default body mask 0x81 excludes animated category0x1000.
        assert_eq!(map.placement_cast(&query).unwrap().unwrap().entity, 0);
        let mut overlap = PlacementOverlap {
            a: [0.0, 0.0, 4.0],
            b: [0.0, 0.0, 4.5],
            radius: 0.1,
            profile: Some(PROFILE),
            ignore: &[],
        };
        assert_eq!(map.placement_overlap(&overlap), Some(Some(ENTITY)));
        overlap.ignore = &ignore;
        assert_eq!(map.placement_overlap(&overlap), Some(None));
        overlap.ignore = &[];
        contacts.switch(0, false);
        assert_eq!(map.placement_overlap(&overlap), Some(None));
    }
}
