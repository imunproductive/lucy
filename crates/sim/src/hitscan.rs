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
    sync::{Arc, RwLock},
};

use lucy_core::guid::parse_guid;
use lucy_physics::{
    collision::{
        index::{IndexError, RayHit, SphereHit},
        scene::CollisionScene,
    },
    contact::{
        math::{ContactFrame, rotate as rotate_contact},
        mesh::ContactBounds,
        world::{ContactWorld, StaticGeometry, scene_category_admitted},
    },
    static_ray::{Vec3, capsule_entry_distance, segment_distance},
};
use lucy_script::{
    expr::EntityTransform,
    timeline::FRAME_MS,
    vitals::PoolKinds,
    vm::{
        MapHit, MapRays, TRAIL, TRAIL_STEP_MS,
        placement::PlacementHit,
        placement_prompt::{PlacementPromptAttachment, PlacementPromptCast},
    },
    weapons::{ActorRadii, DamageTags, HitDefinition},
};
use lucy_wire::commands::Command;
use serde::Deserialize;

use crate::{
    bot_animation::rotate, hitboxes::HitShape, model_pose::hit::HitPose,
    placement_regions::PlacementRegions, spawn_geometry::SpawnGeometry,
};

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

/// Profile `0001`'s physics-shape categories, kept whole for the entity
/// query (the world query alone narrows this to `body & 0x81`).
pub const DEFAULT_BODY_MASK: u16 = 0x1081;

/// Whether a shot or projectile whose volley names no ray profile meets
/// the bodies: profile `0001` stores `m_0220680A` 9, so its rays test the
/// bodies' hit shapes ([`RayProfiles::meets_bodies`]).
pub const DEFAULT_MEETS_BODIES: bool = true;

/// Profile `0001`'s deny mask: a dead entity and one with a status
/// ([`crate::scene::DEAD`], [`crate::scene::SHIELDED`]).
pub const DEFAULT_DENY_MASK: u64 = crate::scene::DEAD | crate::scene::SHIELDED;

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
    body: u16,
    hit_shapes: bool,
    deny: u64,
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

    /// Physics-shape categories met through an entity's model. In
    /// particular, 0x1000 parts are not world-ray geometry, but are met by
    /// the entity query once their owner is in spatial group 0x10000.
    pub fn body_mask(&self, profile: Option<u64>) -> u16 {
        self.profile(profile)
            .map_or(DEFAULT_BODY_MASK, |profile| profile.body)
    }

    /// Whether a ray of a volley's profile meets the living bodies:
    /// [`DEFAULT_MEETS_BODIES`] when it names none, or one the install
    /// lacks.
    pub fn meets_bodies(&self, profile: Option<u64>) -> bool {
        self.profile(profile)
            .map_or(DEFAULT_MEETS_BODIES, |profile| profile.hit_shapes)
    }

    /// The filter word bits (component 26) of the entities a ray of the
    /// profile passes (`m_5CE47069`; the client's entity walk
    /// `0x7FF789B83200`). Seventeen profiles have none and meet every
    /// entity. Not modelled: the client also admits an entity that the query
    /// itself lists.
    pub fn deny_mask(&self, profile: Option<u64>) -> u64 {
        self.profile(profile)
            .map_or(DEFAULT_DENY_MASK, |profile| profile.deny)
    }
}

/// A map contact and the authored owner selected by that same query pass.
/// Entity zero denotes world geometry, not a missing model identity.
#[derive(Clone, Copy, Debug)]
pub struct MapContact<T> {
    pub hit: T,
    pub entity: u32,
    pub part: Option<u32>,
    pub node: u32,
}

/// One authored model part, with both legacy ray geometry and native
/// contact geometry in the same query frame.
pub struct ModelQueryPart {
    pub group: usize,
    pub entity: u32,
    pub part: u32,
    pub node: u32,
    pub category: u16,
    pub frame: ContactFrame,
    pub scene: CollisionScene,
    pub native: Arc<StaticGeometry>,
    /// A solid's property dword (low material, high surface flags); meshes
    /// keep theirs per triangle.
    pub properties: Option<u32>,
}

struct ModelQueryGeometry {
    group: usize,
    entity: u32,
    part: u32,
    node: u32,
    category: u16,
    scene: CollisionScene,
    native: Arc<StaticGeometry>,
    surface_flags: Option<u16>,
    /// The shared physics proxy owned by this existing model slot, when placed.
    native_proxy: Option<u32>,
}

/// The server placeables' models that the client's rays meet
/// (`crate::map_areas::PlaceableBody::ray_scene`), each with its switched
/// group in the movers' world and its entity: a model meets a ray while
/// its group is on there (`crate::scene_assets` switches the groups as the
/// placeables stand or go), unless the ray is its own entity's. The
/// world ray meets category `body & 0x81`; the entity query keeps the
/// profile's complete body mask, including animated category 0x1000.
/// Moving physics shapes use their current frames in the movers' world.
/// Category-zero posed parts are independent model-query geometry, selected
/// only by the profile's hit-shapes bit, not physics masks or categories.
#[derive(Default)]
pub struct PlaceableRays {
    pub(crate) contacts: Option<Arc<ContactWorld>>,
    scenes: Vec<(usize, u32, u16, CollisionScene)>,
    moving: Vec<(usize, u32, u32, u16, CollisionScene)>,
    models: Vec<ModelQueryGeometry>,
    model_slots: HashMap<(usize, u32), usize>,
    poses: RwLock<PlaceablePoses>,
    pub(crate) query_parts: Vec<(u32, u32, u16)>,
    receivers: Vec<(u32, u64)>,
}

struct QueryPose {
    frame: ContactFrame,
    bounds: Option<ContactBounds>,
    enabled: bool,
}

impl QueryPose {
    /// Whether the part stands wholly outside the box `low` to `high`, a
    /// centimetre allowed for the queries' own tolerances.
    fn outside(&self, low: Vec3, high: Vec3) -> bool {
        const MARGIN: f64 = 0.01;
        self.bounds.is_some_and(|bounds| {
            (0..3).any(|k| {
                f64::from(bounds.low[k]) > high[k] + MARGIN
                    || f64::from(bounds.high[k]) < low[k] - MARGIN
            })
        })
    }
}

#[derive(Default)]
struct PlaceablePoses {
    query_poses: Vec<QueryPose>,
    entity_frames: HashMap<(u32, Option<u32>), EntityTransform>,
    part_nodes: HashMap<u32, u32>,
}

impl std::fmt::Debug for PlaceableRays {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaceableRays")
            .field("scenes", &self.scenes)
            .finish_non_exhaustive()
    }
}

impl PlaceableRays {
    /// `scenes`: each model's switched group, entity, category and fixed shapes;
    /// `moving`: each moving shape's group, entity, shape in the movers'
    /// world, category and geometry in that shape's frame.
    /// `models`: authored parts with their initial query frames. Category
    /// zero is model-only geometry whose masks must already be normalized
    /// to `u16::MAX`; physics parts retain their authored geometry masks.
    /// `query_parts`: unique, ID-sorted legacy proxy metadata for shapes without
    /// model slots (for example team walls). `bind_query_proxies` supplies exact
    /// entity/category metadata for every bound physics part and replaces any
    /// overlapping legacy record; `receivers`: entity receiver IDs.
    pub fn new(
        contacts: Arc<ContactWorld>,
        scenes: Vec<(usize, u32, u16, CollisionScene)>,
        moving: Vec<(usize, u32, u32, u16, CollisionScene)>,
        models: Vec<ModelQueryPart>,
        query_parts: Vec<(u32, u32, u16)>,
        receivers: Vec<(u32, u64)>,
    ) -> Self {
        let mut model_slots = HashMap::with_capacity(models.len());
        let mut model_poses = Vec::with_capacity(models.len());
        let models = models
            .into_iter()
            .enumerate()
            .map(|(slot, model)| {
                model_slots.insert((model.group, model.part), slot);
                model_poses.push(QueryPose {
                    frame: model.frame,
                    bounds: model.native.bounds(Some(model.frame)),
                    enabled: true,
                });
                ModelQueryGeometry {
                    group: model.group,
                    entity: model.entity,
                    part: model.part,
                    node: model.node,
                    category: model.category,
                    scene: model.scene,
                    native: model.native,
                    surface_flags: model.properties.map(|properties| (properties >> 16) as u16),
                    native_proxy: None,
                }
            })
            .collect();
        Self {
            contacts: Some(contacts),
            scenes,
            moving,
            models,
            model_slots,
            poses: RwLock::new(PlaceablePoses {
                query_poses: model_poses,
                ..PlaceablePoses::default()
            }),
            query_parts,
            receivers,
        }
    }

    /// Bind group-local physics proxies to their authored model slots. Their
    /// pose and eligibility have exactly the same owner as the model query.
    /// Publish their exact entity/category metadata for placement queries too,
    /// retaining legacy unmapped proxies and sorting once by global proxy ID.
    pub(crate) fn bind_query_proxies(
        &mut self,
        bindings: impl IntoIterator<Item = (usize, u32, u32)>,
    ) {
        let contacts = self.contacts.as_ref().expect("registered native world");
        for (group, part, index) in bindings {
            let slot = self.model_slots[&(group, part)];
            let id = contacts.group_shapes(group).start + index;
            self.models[slot].native_proxy = Some(id);
            self.poses
                .get_mut()
                .unwrap()
                .part_nodes
                .insert(id, self.models[slot].node);
        }
        let legacy = self.query_parts.len();
        for model in &self.models {
            let Some(id) = model.native_proxy else {
                continue;
            };
            let metadata = (id, model.entity, model.category);
            match self.query_parts[..legacy].binary_search_by_key(&id, |&(id, _, _)| id) {
                Ok(index) => self.query_parts[index] = metadata,
                Err(_) => self.query_parts.push(metadata),
            }
        }
        self.query_parts.sort_unstable_by_key(|&(id, _, _)| id);
    }

    /// Publish the current query frames of registered model parts.
    /// Unknown keys are ignored; omitted parts retain their previous pose.
    pub(crate) fn pose_models(&self, frames: impl IntoIterator<Item = (usize, u32, ContactFrame)>) {
        let mut current = self.poses.write().unwrap();
        for (group, part, frame) in frames {
            if let Some(&slot) = self.model_slots.get(&(group, part)) {
                let pose = &mut current.query_poses[slot];
                if pose.frame != frame {
                    pose.frame = frame;
                    pose.bounds = self.models[slot].native.bounds(Some(frame));
                    if let Some(id) = self.models[slot].native_proxy {
                        let contacts = self.contacts.as_ref().expect("registered native world");
                        let proxy = &contacts.shapes()[id as usize];
                        if proxy.is_moving() && proxy.frame() != Some(frame) {
                            contacts
                                .place([(id, frame)])
                                .expect("a moving model proxy has a finite frame");
                        }
                    }
                }
            }
        }
    }

    /// Enable or disable one registered query part without changing its
    /// stable ID, pose, or the actual frames of its entity and siblings.
    /// Unknown keys are ignored; the switched group must also be enabled.
    pub fn set_model_part_enabled(&self, group: usize, part: u32, on: bool) {
        if let Some(&slot) = self.model_slots.get(&(group, part)) {
            self.poses.write().unwrap().query_poses[slot].enabled = on;
            if let Some(id) = self.models[slot].native_proxy {
                self.contacts
                    .as_ref()
                    .expect("registered native world")
                    .set_shape_enabled(id, on)
                    .expect("a model query proxy belongs to its native world");
            }
        }
    }

    /// Publish an actual world frame: component 1's complete affine root
    /// for `None`, or a node's world frame after composing its rest frame.
    /// These are not the bone-delta frames used by model intersections.
    pub(crate) fn pose_frame(&self, entity: u32, node: Option<u32>, actual: EntityTransform) {
        self.poses
            .write()
            .unwrap()
            .entity_frames
            .insert((entity, node.filter(|node| *node != 0)), actual);
    }

    /// Native node zero denotes the component-1 root (`0x7FF789B71FD0`).
    pub fn entity_frame(&self, entity: u32, node: Option<u32>) -> Option<EntityTransform> {
        self.poses
            .read()
            .unwrap()
            .entity_frames
            .get(&(entity, node.filter(|node| *node != 0)))
            .copied()
    }

    pub(crate) fn remove_entity_frames(&self, entity: u32) {
        self.poses
            .write()
            .unwrap()
            .entity_frames
            .retain(|&(owner, _), _| owner != entity);
    }

    /// Register the raw model node of each global physics proxy shape.
    pub(crate) fn set_part_nodes(&self, nodes: impl IntoIterator<Item = (u32, u32)>) {
        self.poses.write().unwrap().part_nodes.extend(nodes);
    }

    pub fn part_node(&self, shape: u32) -> Option<u32> {
        if shape & 0x8000_0000 != 0 {
            return self
                .models
                .get((shape & 0x7fff_ffff) as usize)
                .map(|part| part.node);
        }
        self.poses.read().unwrap().part_nodes.get(&shape).copied()
    }

    /// Visit enabled native geometry under one shared pose read lock.
    /// IDs are `0x8000_0000 | ordinal`, stable for this registry's lifetime.
    /// The frame is the query delta, not the actual world-node frame.
    /// Callers apply their own profile policy and must not publish poses
    /// from inside the callback.
    pub fn for_each_model_part(
        &self,
        caster: Option<u32>,
        visit: impl FnMut(u32, u32, u32, u32, u16, ContactFrame, &StaticGeometry, Option<u16>),
    ) {
        self.visit_model_parts(None, caster, visit);
    }

    /// Visit enabled parts whose cached posed bounds overlap `bounds`.
    /// Bounds are computed only at registration or when a query pose changes,
    /// never by scanning geometry or running a narrow-phase query here.
    pub fn for_each_model_part_in(
        &self,
        bounds: ContactBounds,
        caster: Option<u32>,
        visit: impl FnMut(u32, u32, u32, u32, u16, ContactFrame, &StaticGeometry, Option<u16>),
    ) {
        self.visit_model_parts(Some(bounds), caster, visit);
    }

    fn visit_model_parts(
        &self,
        bounds: Option<ContactBounds>,
        caster: Option<u32>,
        mut visit: impl FnMut(u32, u32, u32, u32, u16, ContactFrame, &StaticGeometry, Option<u16>),
    ) {
        let Some(contacts) = &self.contacts else {
            return;
        };
        let poses = self.poses.read().unwrap();
        for (slot, (part, pose)) in self.models.iter().zip(poses.query_poses.iter()).enumerate() {
            if !pose.enabled || !contacts.is_on(part.group) || caster == Some(part.entity) {
                continue;
            }
            if let Some(bounds) = bounds {
                let Some(posed) = pose.bounds else {
                    continue;
                };
                if !(0..3).all(|axis| {
                    posed.low[axis] <= bounds.high[axis] && posed.high[axis] >= bounds.low[axis]
                }) {
                    continue;
                }
            }
            visit(
                0x8000_0000 | slot as u32,
                part.entity,
                part.part,
                part.node,
                part.category,
                pose.frame,
                &part.native,
                part.surface_flags,
            );
        }
    }

    /// The model node of a cast's hit: a contact-world proxy's or a model
    /// part's. None: a proxy without a model part (a team wall).
    pub(crate) fn shape_node(&self, shape: u32) -> Option<u32> {
        if shape & 0x8000_0000 != 0 {
            return self.with_model_part(shape, |_, _, _, node, _, _, _, _| node);
        }
        self.models
            .iter()
            .find(|part| part.native_proxy == Some(shape))
            .map(|part| part.node)
    }

    /// Revisit one enabled native part under the same pose-lock contract
    /// as `for_each_model_part`. Static-world IDs occupy the lower half.
    pub fn with_model_part<R>(
        &self,
        id: u32,
        visit: impl FnOnce(u32, u32, u32, u32, u16, ContactFrame, &StaticGeometry, Option<u16>) -> R,
    ) -> Option<R> {
        if id & 0x8000_0000 == 0 {
            return None;
        }
        let contacts = self.contacts.as_ref()?;
        let slot = (id & 0x7fff_ffff) as usize;
        let part = self.models.get(slot)?;
        if !contacts.is_on(part.group) {
            return None;
        }
        let poses = self.poses.read().unwrap();
        if !poses.query_poses[slot].enabled {
            return None;
        }
        Some(visit(
            id,
            part.entity,
            part.part,
            part.node,
            part.category,
            poses.query_poses[slot].frame,
            &part.native,
            part.surface_flags,
        ))
    }

    /// The map's first hit along a unit direction (`scene`), or a standing
    /// placeable model's nearer one, but not `caster`'s own model. The
    /// profile's body mask selects physics-shape categories; moving shapes
    /// meet it where they stand now, including their animated pose.
    #[allow(clippy::too_many_arguments)]
    pub fn cast_ray(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        mask: u16,
        body_mask: u16,
        hit_shapes: bool,
    ) -> Result<Option<RayHit>, IndexError> {
        self.cast_ray_contact(
            scene, caster, origin, direction, length, mask, body_mask, hit_shapes,
        )
        .map(|contact| contact.map(|contact| contact.hit))
    }

    /// The first ray contact, retaining its model owner and authored part.
    #[allow(clippy::too_many_arguments)]
    pub fn cast_ray_contact(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        mask: u16,
        body_mask: u16,
        hit_shapes: bool,
    ) -> Result<Option<MapContact<RayHit>>, IndexError> {
        self.cast_ray_with_policy::<false>(
            scene, caster, origin, direction, length, mask, body_mask, hit_shapes,
        )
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
        body_mask: u16,
        hit_shapes: bool,
    ) -> Result<Option<RayHit>, IndexError> {
        self.cast_ray_including_origin_contact(
            scene, caster, origin, direction, length, mask, body_mask, hit_shapes,
        )
        .map(|contact| contact.map(|contact| contact.hit))
    }

    /// The native point query, retaining provenance even at distance zero.
    #[allow(clippy::too_many_arguments)]
    pub fn cast_ray_including_origin_contact(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        mask: u16,
        body_mask: u16,
        hit_shapes: bool,
    ) -> Result<Option<MapContact<RayHit>>, IndexError> {
        self.cast_ray_with_policy::<true>(
            scene, caster, origin, direction, length, mask, body_mask, hit_shapes,
        )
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
        body_mask: u16,
        hit_shapes: bool,
    ) -> Result<Option<MapContact<RayHit>>, IndexError> {
        let cast = |model: &CollisionScene, origin, direction, length, mask| {
            if INCLUDING_ORIGIN {
                model.cast_ray_including_origin(origin, direction, length, mask)
            } else {
                model.cast_ray(origin, direction, length, mask)
            }
        };
        let mut hit = if scene_category_admitted(None, body_mask) {
            cast(scene, origin, direction, length, mask)?.map(|hit| MapContact {
                hit,
                entity: 0,
                part: None,
                node: 0,
            })
        } else {
            None
        };
        let Some(contacts) = &self.contacts else {
            return Ok(hit);
        };
        for (group, entity, category, model) in &self.scenes {
            if !scene_category_admitted(Some(*category), body_mask)
                || !contacts.is_on(*group)
                || caster == Some(*entity)
            {
                continue;
            }
            let reach = hit.as_ref().map_or(length, |contact| contact.hit.distance);
            if let Some(found) = cast(model, origin, direction, reach, mask)? {
                if found.distance < reach || (INCLUDING_ORIGIN && hit.is_none()) {
                    hit = Some(MapContact {
                        hit: found,
                        entity: *entity,
                        part: None,
                        node: 0,
                    });
                }
            }
        }
        let moving = self
            .moving
            .iter()
            .filter(|(.., category, _)| scene_category_admitted(Some(*category), body_mask));
        for (group, entity, shape, _, part) in moving {
            if !contacts.is_on(*group) || !contacts.shape_enabled(*shape) || caster == Some(*entity)
            {
                continue;
            }
            let Some(frame) = contacts.shapes()[*shape as usize].frame() else {
                continue;
            };
            let turn = frame.rotation.map(f64::from);
            let back = [-turn[0], -turn[1], -turn[2], turn[3]];
            let offset = std::array::from_fn(|k| origin[k] - f64::from(frame.translation[k]));
            let reach = hit.as_ref().map_or(length, |contact| contact.hit.distance);
            let local = cast(
                part,
                rotate(back, offset),
                rotate(back, direction),
                reach,
                mask,
            )?;
            if let Some(found) =
                local.filter(|found| found.distance < reach || (INCLUDING_ORIGIN && hit.is_none()))
            {
                let point = rotate(turn, found.point);
                hit = Some(MapContact {
                    hit: RayHit {
                        point: std::array::from_fn(|k| point[k] + f64::from(frame.translation[k])),
                        normal: rotate(turn, found.normal),
                        ..found
                    },
                    entity: *entity,
                    part: Some(*shape),
                    node: self.part_node(*shape).unwrap_or(0),
                });
            }
        }
        if !self.models.is_empty() {
            let poses = self.poses.read().unwrap();
            let end: Vec3 = std::array::from_fn(|k| origin[k] + direction[k] * length);
            let low = std::array::from_fn(|k| origin[k].min(end[k]));
            let high = std::array::from_fn(|k| origin[k].max(end[k]));
            for (part, pose) in self.models.iter().zip(poses.query_poses.iter()) {
                if !pose.enabled || !contacts.is_on(part.group) || caster == Some(part.entity) {
                    continue;
                }
                let query_mask = if part.category == 0 {
                    if !hit_shapes {
                        continue;
                    }
                    u16::MAX
                } else {
                    if !scene_category_admitted(Some(part.category), body_mask) {
                        continue;
                    }
                    mask
                };
                if pose.outside(low, high) {
                    continue;
                }
                let frame = &pose.frame;
                let turn = frame.rotation.map(f64::from);
                let back = [-turn[0], -turn[1], -turn[2], turn[3]];
                let offset = std::array::from_fn(|k| origin[k] - f64::from(frame.translation[k]));
                let reach = hit.as_ref().map_or(length, |contact| contact.hit.distance);
                let local = cast(
                    &part.scene,
                    rotate(back, offset),
                    rotate(back, direction),
                    reach,
                    query_mask,
                )?;
                if let Some(found) = local
                    .filter(|found| found.distance < reach || (INCLUDING_ORIGIN && hit.is_none()))
                {
                    let point = rotate(turn, found.point);
                    hit = Some(MapContact {
                        hit: RayHit {
                            point: std::array::from_fn(|k| {
                                point[k] + f64::from(frame.translation[k])
                            }),
                            normal: rotate(turn, found.normal),
                            ..found
                        },
                        entity: part.entity,
                        part: Some(part.part),
                        node: part.node,
                    });
                }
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
        body_mask: u16,
        hit_shapes: bool,
    ) -> Result<Option<SphereHit>, IndexError> {
        self.sweep_sphere_contact(
            scene, caster, start, end, radius, mask, body_mask, hit_shapes,
        )
        .map(|contact| contact.map(|contact| contact.hit))
    }

    /// The first sphere contact, retaining provenance from the same sweep.
    #[allow(clippy::too_many_arguments)]
    pub fn sweep_sphere_contact(
        &self,
        scene: &CollisionScene,
        caster: Option<u32>,
        start: [f32; 3],
        end: [f32; 3],
        radius: f32,
        mask: u16,
        body_mask: u16,
        hit_shapes: bool,
    ) -> Result<Option<MapContact<SphereHit>>, IndexError> {
        let mut hit = if scene_category_admitted(None, body_mask) {
            scene
                .sweep_sphere(start, end, radius, mask)?
                .map(|hit| MapContact {
                    hit,
                    entity: 0,
                    part: None,
                    node: 0,
                })
        } else {
            None
        };
        let Some(contacts) = &self.contacts else {
            return Ok(hit);
        };
        for (group, entity, category, model) in &self.scenes {
            if !scene_category_admitted(Some(*category), body_mask)
                || !contacts.is_on(*group)
                || caster == Some(*entity)
            {
                continue;
            }
            let fraction = hit.as_ref().map_or(1.0, |contact| contact.hit.fraction);
            if let Some(found) = model
                .sweep_sphere(start, end, radius, mask)?
                .filter(|found| found.fraction < fraction)
            {
                hit = Some(MapContact {
                    hit: found,
                    entity: *entity,
                    part: None,
                    node: 0,
                });
            }
        }
        let moving = self
            .moving
            .iter()
            .filter(|(.., category, _)| scene_category_admitted(Some(*category), body_mask));
        for (group, entity, shape, _, part) in moving {
            if !contacts.is_on(*group) || !contacts.shape_enabled(*shape) || caster == Some(*entity)
            {
                continue;
            }
            let Some(frame) = contacts.shapes()[*shape as usize].frame() else {
                continue;
            };
            let start = frame.local(start);
            let end = frame.local(end);
            let fraction = hit.as_ref().map_or(1.0, |contact| contact.hit.fraction);
            if let Some(found) = part
                .sweep_sphere(start, end, radius, mask)?
                .filter(|found| found.fraction < fraction)
            {
                hit = Some(MapContact {
                    hit: SphereHit {
                        point: frame.place(found.point),
                        normal: rotate_contact(frame.rotation, found.normal),
                        ..found
                    },
                    entity: *entity,
                    part: Some(*shape),
                    node: self.part_node(*shape).unwrap_or(0),
                });
            }
        }
        if !self.models.is_empty() {
            let poses = self.poses.read().unwrap();
            let low = std::array::from_fn(|k| f64::from(start[k].min(end[k]) - radius));
            let high = std::array::from_fn(|k| f64::from(start[k].max(end[k]) + radius));
            for (part, pose) in self.models.iter().zip(poses.query_poses.iter()) {
                if !pose.enabled || !contacts.is_on(part.group) || caster == Some(part.entity) {
                    continue;
                }
                let query_mask = if part.category == 0 {
                    if !hit_shapes {
                        continue;
                    }
                    u16::MAX
                } else {
                    if !scene_category_admitted(Some(part.category), body_mask) {
                        continue;
                    }
                    mask
                };
                if pose.outside(low, high) {
                    continue;
                }
                let frame = &pose.frame;
                let fraction = hit.as_ref().map_or(1.0, |contact| contact.hit.fraction);
                if let Some(found) = part
                    .scene
                    .sweep_sphere(frame.local(start), frame.local(end), radius, query_mask)?
                    .filter(|found| found.fraction < fraction)
                {
                    hit = Some(MapContact {
                        hit: SphereHit {
                            point: frame.place(found.point),
                            normal: rotate_contact(frame.rotation, found.normal),
                            ..found
                        },
                        entity: part.entity,
                        part: Some(part.part),
                        node: part.node,
                    });
                }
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
    /// Where the map allows no placement; none: not known for this map.
    pub(crate) regions: Option<Arc<PlacementRegions>>,
    /// The models of the entities the match makes.
    pub(crate) actors: Arc<SpawnGeometry>,
}

impl SceneRays {
    /// The map for every script world of a match.
    pub(crate) fn shared(
        scene: &Arc<CollisionScene>,
        placeables: &Arc<PlaceableRays>,
        profiles: &Arc<RayProfiles>,
        regions: Option<Arc<PlacementRegions>>,
        actors: &Arc<SpawnGeometry>,
    ) -> Arc<dyn MapRays> {
        Arc::new(Self {
            scene: Arc::clone(scene),
            placeables: Arc::clone(placeables),
            profiles: Arc::clone(profiles),
            regions,
            actors: Arc::clone(actors),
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

    fn hull_cast(
        &self,
        query: &lucy_script::vm::HullCast<'_>,
    ) -> Option<Option<lucy_script::vm::placement::PlacementHit>> {
        crate::placement::hull_cast(self, query)
    }

    fn entity_top(&self, entity: u32) -> Option<f32> {
        crate::placement::entity_top(self, entity)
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

    fn placement_prompt_cast(
        &self,
        query: &PlacementPromptCast<'_>,
    ) -> Option<Option<PlacementHit>> {
        crate::placement::prompt_cast(self, query)
    }

    fn placement_prompt_ground(
        &self,
        hit: &PlacementHit,
        radius: f32,
        allow_no_ground: bool,
        map_mask: u16,
    ) -> Option<bool> {
        crate::placement::prompt_ground(self, hit, radius, allow_no_ground, map_mask)
    }

    fn placement_prompt_region(&self, start: [f32; 3], end: [f32; 3]) -> Option<Option<[f32; 3]>> {
        Some(self.regions.as_ref()?.intersect(start, end))
    }

    fn placement_prompt_attachment(&self, hit: &PlacementHit) -> Option<PlacementPromptAttachment> {
        crate::placement::prompt_attachment(self, hit)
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
                self.profiles.body_mask(profile),
                self.profiles.meets_bodies(profile),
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

    fn body_mask(&self, profile: Option<u64>) -> u16 {
        self.profiles.body_mask(profile)
    }

    /// Entity-owned proxies are admitted as the static world is, as the
    /// terrain cast does (loose end: their owners' include words).
    fn scene_point(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        filter: lucy_physics::contact::world::SceneFilter,
    ) -> Option<Option<[f32; 3]>> {
        let hit = self
            .placeables
            .contacts
            .as_ref()?
            .scene_cast(lucy_physics::contact::world::SceneCast {
                start,
                end,
                radius: 0.0,
                filter,
                hit_initial_overlap: false,
            })
            .ok()?;
        Some(hit.map(|hit| hit.point))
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
    pub shapes: Option<HitShapes>,
}

impl PartialEq for HitShapes {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

/// A body's hit shapes in its frame at one time.
#[derive(Clone, Debug)]
pub enum HitShapes {
    Placed(Arc<[HitShape]>),
    /// A hero's at a view between two command frames, `share` of the way
    /// from the first to the second. The client blends the two ticks' bones
    /// (`0x7FF789AE04B0`) and this the shapes on them; over one tick that is
    /// the same to a fraction of a millimetre.
    Posed {
        ticks: [Arc<HitPose>; 2],
        share: f64,
    },
}

impl HitShapes {
    /// A hero's shapes at a command frame.
    pub fn posed(pose: &Arc<HitPose>) -> Self {
        Self::Posed {
            ticks: [Arc::clone(pose), Arc::clone(pose)],
            share: 0.0,
        }
    }

    /// The shapes `share` of the way from `earlier` to `later`: a hero's
    /// blended, any other body's those of the nearer one.
    fn between(earlier: &Self, later: &Self, share: f64) -> Self {
        match (earlier, later) {
            (Self::Posed { ticks: [a, _], .. }, Self::Posed { ticks: [b, _], .. }) => Self::Posed {
                ticks: [Arc::clone(a), Arc::clone(b)],
                share,
            },
            _ if share < 0.5 => earlier.clone(),
            _ => later.clone(),
        }
    }

    /// How far from the feet the shapes can be, where that is known without
    /// posing them.
    fn reach(&self) -> Option<f64> {
        match self {
            Self::Placed(_) => None,
            Self::Posed { ticks, .. } => Some(ticks[0].reach().max(ticks[1].reach())),
        }
    }

    /// Whether the body has a hit list here; without one it is its capsule
    /// ([`HitPose::shapes`]).
    fn listed(&self) -> bool {
        match self {
            Self::Placed(_) => true,
            Self::Posed { ticks, .. } => ticks.iter().all(|tick| tick.shapes().is_some()),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = HitShape> + '_ {
        let (from, to, share): (&[HitShape], &[HitShape], f64) = match self {
            Self::Placed(shapes) => (shapes, shapes, 0.0),
            Self::Posed { ticks, share } => {
                let [from, to] = ticks.each_ref().map(|tick| tick.shapes().unwrap_or(&[]));
                (from, to, *share)
            }
        };
        let mix = move |a: f64, b: f64| a + (b - a) * share;
        from.iter().zip(to).map(move |(from, to)| HitShape {
            a: std::array::from_fn(|axis| mix(from.a[axis], to.a[axis])),
            b: std::array::from_fn(|axis| mix(from.b[axis], to.b[axis])),
            radius: mix(from.radius, to.radius),
            ..*from
        })
    }
}

impl TargetPose {
    /// Whether the body is hit as its capsule, for want of shapes.
    fn is_capsule(&self) -> bool {
        !self.shapes.as_ref().is_some_and(HitShapes::listed)
    }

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
        self.shapes.iter().flat_map(HitShapes::iter).map(|shape| {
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
        // Only a hero the ray can touch is posed.
        if let Some(reach) = self.shapes.as_ref().and_then(HitShapes::reach) {
            let end = std::array::from_fn(|k| origin[k] + direction[k] * length);
            if segment_distance(self.feet, origin, end) > reach + size {
                return None;
            }
        }
        if self.is_capsule() {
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
        if self.is_capsule() {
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

    /// A retained body moved discontinuously into its next life. Keep the
    /// history storage, but never interpolate or hit across that boundary.
    pub fn discontinue(&mut self, tick: u32) {
        self.replacement = Some(tick);
    }

    /// The body as a view saw it: its feet and facing between the two
    /// retained poses around the view's time, a hero's hit shapes too
    /// ([`HitShapes::Posed`]: each retained tick keeps its pose's inputs, so
    /// a rewound shot meets the pose of its own time), the posture (height,
    /// eye) of the nearer one and a bot's shapes (posed each tick,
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
                    shapes: match (&earlier.shapes, &later.shapes) {
                        (Some(earlier), Some(later)) => {
                            Some(HitShapes::between(earlier, later, share))
                        }
                        _ => posture.shapes.clone(),
                    },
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

    /// Where the feet were [`TRAIL_STEP_MS`] and more before the newest
    /// pose, as the client reads a mover's record (`0x7FF789B6BD30`):
    /// between the two poses around the time, the oldest it keeps for an
    /// older one.
    pub(crate) fn trail(&self) -> [Option<Vec3>; TRAIL] {
        let Some(&(now, _)) = self.poses.back() else {
            return [None; TRAIL];
        };
        let age = |tick: u32| f64::from(now.wrapping_sub(tick));
        let mut newer = self.poses.len() - 1;
        std::array::from_fn(|step| {
            let back = (step + 1) as f64 * TRAIL_STEP_MS / FRAME_MS as f64;
            loop {
                let (tick, pose) = &self.poses[newer];
                let Some(older) = newer.checked_sub(1) else {
                    return Some(pose.feet);
                };
                let (before, earlier) = &self.poses[older];
                // Not across the start of a new life.
                if self
                    .replacement
                    .is_some_and(|start| age(*before) > age(start))
                {
                    return Some(pose.feet);
                }
                if age(*before) >= back {
                    let share = (age(*before) - back) / (age(*before) - age(*tick));
                    return Some(std::array::from_fn(|axis| {
                        earlier.feet[axis] + (pose.feet[axis] - earlier.feet[axis]) * share
                    }));
                }
                newer = older;
            }
        })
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
    point_actor: Option<(f64, u32)>,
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
    if let Some((distance, entity)) = point_actor {
        if selected.is_none_or(|(best, _)| distance < best) {
            selected = Some((
                distance,
                Contact::Body {
                    entity,
                    critical: false,
                },
            ));
        }
    }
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

#[derive(Clone, Debug, PartialEq)]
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
    /// The pools a heal fills.
    pub pools: PoolKinds,
    /// The direct ModifyHealth force, not an explosion's separately handled push.
    pub knockback: Option<std::sync::Arc<lucy_script::weapons::DirectHitForce>>,
}

/// What a shot met first.
#[derive(Clone, Debug, PartialEq)]
pub enum ShotContact {
    Body(Impact),
    Map(crate::projectile_flight::WallHit),
}

#[cfg(test)]
impl ShotContact {
    /// The struck body, for the tests that don't look at the map.
    pub(crate) fn body(self) -> Option<Impact> {
        match self {
            Self::Body(impact) => Some(impact),
            Self::Map(_) => None,
        }
    }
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
    /// `point_actor` is the nearest eligible model hit (distance, entity);
    /// ordinary body point hits retain exact ties.
    pub fn resolve(
        &self,
        targets: &[ActorTarget],
        point_actor: Option<(f64, u32)>,
        accepts: impl FnMut(u32) -> bool,
        mut wall: impl FnMut(
            Vec3,
            Vec3,
            f64,
            f64,
        ) -> Result<Option<crate::projectile_flight::WallHit>, IndexError>,
    ) -> Result<Option<ShotContact>, IndexError> {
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
            point_actor,
            &[],
            accepts,
            |radius| wall(self.origin, self.direction, self.reach, radius),
        )?;
        Ok(result.map(|(distance, contact)| match contact {
            Contact::Body {
                entity,
                critical: head,
            } => ShotContact::Body(Impact {
                entity,
                distance,
                damage: self.hit.damage_at(distance, head),
                critical: head && self.hit.critical > 1.0,
                loadout: self.hit.loadout,
                tags: self.hit.tags,
                heal: self.hit.ally_heal(),
                pools: PoolKinds::ALL,
                knockback: self.hit.knockback.clone(),
            }),
            Contact::Map { hit, .. } => ShotContact::Map(hit),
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
    use crate::model_pose::hit::HitRig;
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
            entity: 0,
            node: 0,
        }
    }

    const MOVER: u16 = 0x18;
    const RIFLE: HitDefinition = HitDefinition {
        physical: lucy_script::weapons::PhysicalImpact::NONE,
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
        knockback: None,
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
                    None,
                    |_| true,
                    |origin, direction, distance, _| {
                        world
                            .cast_ray(origin, direction, distance, MOVER)
                            .map(|hit| {
                                hit.map(|hit| crate::projectile_flight::WallHit {
                                    distance: hit.distance,
                                    point: hit.point,
                                    normal: hit.normal,
                                    entity: 7,
                                    node: 21,
                                })
                            })
                    },
                )
                .unwrap()
        };
        let Some(ShotContact::Map(hit)) = resolve(&blocked) else {
            panic!("the wall comes first")
        };
        assert_eq!((hit.distance, hit.entity, hit.node), (4.0, 7, 21));
        let hit = resolve(&behind).and_then(ShotContact::body).unwrap();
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
                pools: PoolKinds::ALL,
                knockback: None,
            }
        );
        assert_eq!(resolve(&coincident), Some(ShotContact::Body(hit)));
        let headshot = HitscanShot {
            origin: [0.0, 1.4, 0.0],
            ..direct
        };
        let hit = headshot
            .resolve(
                &enemies(targets.clone()),
                None,
                |_| true,
                |_, _, _, _| Ok(None),
            )
            .unwrap()
            .and_then(ShotContact::body)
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
                .resolve(
                    &enemies(targets.clone()),
                    None,
                    |_| true,
                    |_, _, _, _| Ok(None)
                )
                .unwrap()
                .and_then(ShotContact::body)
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
                .resolve(&enemies(targets), None, |_| true, |_, _, _, _| Ok(None))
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
            None,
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
            None,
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
            None,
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
            None,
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
        // A model point joins this same initial actor pass. It wins before
        // either fat-radius pass; ordinary bodies retain exact point ties.
        for (model_distance, distance, entity) in [(7.0, 7.0, 90), (7.5, 7.5, 3), (8.0, 7.5, 3)] {
            let mut queries = 0;
            let selected = contact(
                origin,
                direction,
                20.0,
                radii,
                0.75,
                &targets,
                Some((model_distance, 90)),
                &[],
                |_| true,
                |radius| {
                    queries += 1;
                    assert_eq!(radius, 0.0);
                    Ok(Some(wall(20.0)))
                },
            )
            .unwrap()
            .unwrap();
            assert_eq!(queries, 1);
            assert!(matches!(
                selected,
                (found, Contact::Body { entity: found_entity, .. })
                    if found == distance && found_entity == entity
            ));
        }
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
                    None,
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
                    None,
                    |_| true,
                    |_, _, _, _| Ok(None)
                )
                .unwrap()
                .and_then(ShotContact::body)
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
            shot.resolve(&enemies([(7, pose)]), None, |_| true, |_, _, _, _| Ok(None))
                .unwrap()
                .and_then(ShotContact::body)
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

    fn listed(target: &TargetPose) -> Vec<HitShape> {
        target.shapes.as_ref().unwrap().iter().collect()
    }

    fn shaped(feet: Vec3, yaw: f64, shapes: &[HitShape]) -> TargetPose {
        TargetPose {
            feet,
            yaw,
            shapes: Some(HitShapes::Placed(shapes.into())),
            ..standing(0.0, 0.0)
        }
    }

    fn level(origin: Vec3, direction: Vec3) -> HitscanShot {
        HitscanShot::along(origin, direction, 180.0, RIFLE, ActorRadii::default(), 0.0)
    }

    fn first(shot: &HitscanShot, targets: &[(u32, TargetPose)]) -> Option<Impact> {
        shot.resolve(
            &enemies(targets.iter().cloned()),
            None,
            |_| true,
            |_, _, _, _| Ok(None),
        )
        .unwrap()
        .and_then(ShotContact::body)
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
        assert_eq!(listed(&middle), body);
        assert_eq!(seen(10).yaw, 3.0);
        assert_eq!(seen(20).yaw, -3.0);
    }

    /// Two bursts of a 104319 client's Soldier: 76 at a Roadhog standing 9 m
    /// off, as his hit test recorded them (refs evidence
    /// `SoldierSpread/sync1`): command, rewind to the view in ticks,
    /// direction, and where the round met Roadhog, on his head (part 61 of the
    /// client's record) or not; None: it passed over him
    /// to the wall. The recoil's climb carries the later rounds
    /// over his head. The pose follows from the clock alone:
    /// he has stood since before his first command.
    #[test]
    #[ignore = "requires derived 104319 game data"]
    fn a_clients_burst_meets_roadhog_where_it_did_for_him() {
        use crate::model_pose::body::{NATIVE_SWITCHES, PACK, PoseCatalog, PoseSource, PoseTick};

        type Shot = (u32, f64, Vec3, Option<(Vec3, bool)>);
        const SHOTS: [Shot; 19] = [
            (
                2538,
                6.375,
                [0.3137727975845337, 0.0, 0.9494981169700623],
                Some((
                    [8.348848342895508, 1.5500304698944092, 5.542686939239502],
                    true,
                )),
            ),
            (
                2544,
                6.375,
                [
                    0.31413647532463074,
                    0.0016298539703711867,
                    0.9493764638900757,
                ],
                Some((
                    [8.347381591796875, 1.5648034811019897, 5.527169704437256],
                    true,
                )),
            ),
            (
                2551,
                6.375,
                [0.31449905037879944, 0.00345145002938807, 0.9492515325546265],
                Some((
                    [8.34882640838623, 1.581294298171997, 5.520476341247559],
                    true,
                )),
            ),
            (
                2558,
                6.375,
                [0.3132084906101227, 0.01073765940964222, 0.949623703956604],
                Some((
                    [8.367328643798828, 1.6483302116394043, 5.615390300750732],
                    true,
                )),
            ),
            (
                2565,
                6.375,
                [0.3113325536251068, 0.021569931879639626, 0.9500561952590942],
                None,
            ),
            (
                2572,
                6.4375,
                [
                    0.31028982996940613,
                    0.036232367157936096,
                    0.9499512910842896,
                ],
                None,
            ),
            (
                2579,
                6.4375,
                [0.3129313290119171, 0.04964222013950348, 0.948477566242218],
                None,
            ),
            (
                2586,
                6.5,
                [0.31223616003990173, 0.06323449313640594, 0.9478976726531982],
                None,
            ),
            (
                2593,
                6.5,
                [0.3096511662006378, 0.07748416066169739, 0.9476879239082336],
                None,
            ),
            (
                2664,
                6.375,
                [0.3137727975845337, 0.0, 0.9494981169700623],
                Some((
                    [8.341754913330078, 1.5500304698944092, 5.521224021911621],
                    true,
                )),
            ),
            (
                2670,
                6.375,
                [
                    0.3136812746524811,
                    0.0016298539703711867,
                    0.9495269656181335,
                ],
                Some((
                    [8.344367980957031, 1.5648093223571777, 5.531902313232422],
                    true,
                )),
            ),
            (
                2677,
                6.375,
                [0.31358882784843445, 0.00345145002938807, 0.949552595615387],
                Some((
                    [8.351330757141113, 1.5814123153686523, 5.555755615234375],
                    true,
                )),
            ),
            (
                2684,
                6.3125,
                [0.3132064938545227, 0.011312867514789104, 0.9496176242828369],
                Some((
                    [8.429783821105957, 1.655852198600769, 5.804750442504883],
                    false,
                )),
            ),
            (
                2691,
                6.3125,
                [0.31342869997024536, 0.02128237672150135, 0.949373185634613],
                None,
            ),
            (
                2698,
                6.3125,
                [0.3135775327682495, 0.035274237394332886, 0.948907196521759],
                None,
            ),
            (
                2705,
                6.3125,
                [0.3107539415359497, 0.04925919324159622, 0.9492130875587463],
                None,
            ),
            (
                2712,
                6.375,
                [0.31178367137908936, 0.06313880532979965, 0.9480529427528381],
                None,
            ),
            (
                2719,
                6.375,
                [0.3127409815788269, 0.07738857716321945, 0.9466805458068848],
                None,
            ),
            (
                2726,
                6.375,
                [0.3152838945388794, 0.09085876494646072, 0.9446378946304321],
                None,
            ),
        ];
        const ROADHOG: u64 = 0x0400_0000_0000_028F;
        const ORIGIN: Vec3 = [5.5, 1.550_030_469_894_409_2, -3.078_125];
        // His feet and facing in the server's log: turned to the shooter.
        let feet = [8.5, -0.162_109_375, 6.0];
        let yaw = (ORIGIN[0] - feet[0]).atan2(ORIGIN[2] - feet[2]);

        let data = lucy_testkit::runtime_dir().join("data");
        let catalog = Arc::new(PoseCatalog::load(data.join(PACK)).unwrap());
        let hitboxes =
            crate::hitboxes::HitboxCatalog::load(data.join("game_hitboxes_174.json")).unwrap();
        let pose = catalog.body(ROADHOG).unwrap();
        let rig = HitRig::new(
            "Roadhog",
            Arc::clone(&pose),
            Arc::clone(&catalog),
            NATIVE_SWITCHES,
            hitboxes.on_bones(ROADHOG).unwrap(),
            hitboxes.for_body(ROADHOG).unwrap(),
        )
        .unwrap();
        let mut body = PoseSource {
            catalog,
            pose,
            rest: hitboxes.model_frames(ROADHOG).unwrap(),
            switches: NATIVE_SWITCHES,
            hit: Some(Arc::new(rig)),
        }
        .start()
        .unwrap();

        let mut history = TargetHistory::new(None);
        let mut shots = SHOTS.iter().peekable();
        let mut moved = 0.0_f64;
        for frame in SHOTS[0].0 - 40..=SHOTS[SHOTS.len() - 1].0 {
            let (mut movement, terrain) = crate::model_pose::tests::standing(frame);
            movement.last_input_frame = 0;
            body.tick(PoseTick {
                frame,
                movement,
                terrain,
                scene: None,
                events: &[],
                categories: [0; 3],
            });
            let now = TargetPose {
                feet,
                yaw,
                shapes: Some(HitShapes::posed(body.hit_pose().unwrap())),
                ..standing(0.0, 0.0)
            };
            history.record(frame, now.clone());
            while let Some((_, rewind, direction, met)) = shots.next_if(|shot| shot.0 == frame) {
                let view = ViewFrame {
                    command: frame,
                    rewind: *rewind,
                };
                let seen = history.at(view, now.clone()).unwrap();
                let entered = seen.entry(ORIGIN, *direction, 12.0, 0.0);
                let Some((met, head)) = met else {
                    assert_eq!(entered, None, "{frame}: the client's round passed him");
                    continue;
                };
                let along = (0..3)
                    .map(|k| (met[k] - ORIGIN[k]) * direction[k])
                    .sum::<f64>();
                let (distance, critical) = entered.expect("the client's round met him");
                // The shape his point lies on, and how squarely he met it.
                let (off, square) = seen
                    .placed()
                    .map(|(a, b, radius, ..)| {
                        let axis: Vec3 = std::array::from_fn(|k| b[k] - a[k]);
                        let from_a: Vec3 = std::array::from_fn(|k| met[k] - a[k]);
                        let dot = |u: Vec3, v: Vec3| (0..3).map(|k| u[k] * v[k]).sum::<f64>();
                        let share = if dot(axis, axis) > 0.0 {
                            (dot(from_a, axis) / dot(axis, axis)).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let out: Vec3 = std::array::from_fn(|k| from_a[k] - axis[k] * share);
                        let length = dot(out, out).sqrt();
                        ((length - radius).abs(), dot(out, *direction).abs() / length)
                    })
                    .min_by(|one, other| one.0.total_cmp(&other.0))
                    .unwrap();
                assert!(off < 0.002, "{frame}: {off} m off the shape");
                // A surface moved by e is met e / cos(angle to its normal)
                // sooner or later along the ray.
                assert!(
                    (distance - along).abs() < 0.002 / square,
                    "{frame}: {distance} m, the client's {along} m, met at {square}"
                );
                assert_eq!(critical, Some(*head), "{frame}");
                let present = now.entry(ORIGIN, *direction, 12.0, 0.0);
                moved = moved.max(present.map_or(1.0, |(now, _)| (now - along).abs()));
            }
        }
        assert!(shots.next().is_none());
        // The rewound pose is what agrees, not the pose of the command.
        assert!(moved > 0.01, "{moved}");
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
        assert_eq!(listed(&seen(10)), low);
        assert_eq!(listed(&seen(12)), high);
        assert_eq!(listed(&seen(20)), high);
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
                None,
                |_| true,
                |origin, direction, length, _| {
                    scene
                        .hitscan_wall(origin, direction, length, None)
                        .map(|hit| hit.map(wall))
                },
            )
            .unwrap()
            .and_then(ShotContact::body)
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
        let shapes = listed(&target);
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
                    None,
                    |_| true,
                    |_, _, _, _| Ok(None),
                )
                .unwrap()
                .and_then(ShotContact::body)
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
    /// never wins. The profile's body mask also selects animated parts,
    /// where the movers' world has moved them.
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
                        material: 0,
                    }],
                    nodes: Vec::new(),
                    body: 1,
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
            vec![
                (0, 0x8000_0001, 1, wall(5.0)),
                (1, 0x8000_0002, 0x80, wall(15.0)),
            ],
            vec![(2, 0x8000_0003, 0, 0x1000, wall(0.0))],
            Vec::new(),
            vec![(0, 0x8000_0003, 0x1000)],
            Vec::new(),
        );
        let cast = |caster: Option<u32>, mask, body_mask| {
            rays.cast_ray(
                &map,
                caster,
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                50.0,
                mask,
                body_mask,
                true,
            )
            .unwrap()
        };
        let sweep = |caster: Option<u32>, mask, body_mask| {
            rays.sweep_sphere(
                &map,
                caster,
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 50.0],
                0.25,
                mask,
                body_mask,
                true,
            )
            .unwrap()
        };
        let point_cast = |origin, length, caster, body_mask, including_origin| {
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
                body_mask,
                true,
            )
            .unwrap()
        };
        // Native point queries retain exact and sub-micrometre contacts;
        // hitscan and script rays keep their existing positive-distance cutoff.
        let near = f64::from(f32::EPSILON) * 2.0;
        for distance in [0.0, near] {
            let origin = [0.0, 1.0, 10.0 - distance];
            assert!(point_cast(origin, 1.0, None, 0x81, false).is_none());
            let hit = point_cast(origin, 1.0, None, 0x81, true).unwrap();
            assert_eq!((hit.distance, hit.point), (distance, [0.0, 1.0, 10.0]));
        }
        let swept_distance = |caster| sweep(caster, 0x1FDF, 0x81).unwrap().fraction * 50.0;
        let distance =
            |caster: Option<u32>| cast(caster, 0x1FDF, DEFAULT_BODY_MASK).unwrap().distance;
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
            assert!(point_cast(origin, 1.0, None, 0x81, false).is_none());
            let hit = point_cast(origin, 1.0, None, 0x81, true).unwrap();
            assert_eq!((hit.distance, hit.point), (distance, [0.0, 1.0, 5.0]));
            assert!(point_cast(origin, 1.0, Some(0x8000_0001), 0x81, true).is_none());
        }
        let origin = [0.0, 1.0, 5.0 - near];
        assert_eq!(
            point_cast(origin, near, None, 0x81, true).unwrap().distance,
            near
        );
        assert!(point_cast(origin, near * 0.5, None, 0x81, true).is_none());
        contacts.switch(0, false);
        assert!(point_cast(origin, 1.0, None, 0x81, true).is_none());
        contacts.switch(0, true);
        // A mask the model doesn't stop passes it.
        assert!(cast(None, 0x2000, DEFAULT_BODY_MASK).is_none());
        assert!(sweep(None, 0x2000, DEFAULT_BODY_MASK).is_none());
        // A profile without static categories meets neither map nor fixed
        // placeables, while a category-0x80-only profile passes category 1.
        assert!(cast(None, 0x1FDF, 0x1000).is_none());
        assert_eq!(cast(None, 0x1FDF, 0x80).unwrap().distance, 10.0);
        // The animated part, moved 3 m along z, is met through the full
        // entity-query body mask, not the world-only 0x81 subset.
        contacts.switch(0, false);
        contacts.switch(2, true);
        let frame = ContactFrame {
            translation: [0.0, 0.0, 3.0],
            ..ContactFrame::IDENTITY
        };
        contacts.place([(0, frame)]).unwrap();
        let hit = cast(None, 0x1FDF, DEFAULT_BODY_MASK).unwrap();
        assert_eq!((hit.distance, hit.point), (3.0, [0.0, 1.0, 3.0]));
        assert_eq!(cast(None, 0x1FDF, 0x81).unwrap().distance, 10.0);
        assert_eq!(
            cast(Some(0x8000_0003), 0x1FDF, DEFAULT_BODY_MASK)
                .unwrap()
                .distance,
            10.0
        );
        assert_eq!(cast(None, 0x1FDF, 0x1000).unwrap().distance, 3.0);
        let sphere = sweep(None, 0x1FDF, DEFAULT_BODY_MASK).unwrap();
        assert!((sphere.fraction * 50.0 - 2.75).abs() < 0.0001);
        assert!((sphere.point[2] - 2.99).abs() < 0.0001);
        assert!(sphere.normal[2] < -0.9999);
        assert_eq!(sphere.mask, 0x1FDF);
        assert!((swept_distance(None) - 9.75).abs() < 0.0001);
        let own = sweep(Some(0x8000_0003), 0x1FDF, DEFAULT_BODY_MASK).unwrap();
        assert!((own.fraction * 50.0 - 9.75).abs() < 0.0001);
        assert!(sweep(None, 0x2000, DEFAULT_BODY_MASK).is_none());
        for distance in [0.0, near] {
            let origin = [0.0, 1.0, 3.0 - distance];
            assert!(point_cast(origin, 1.0, None, DEFAULT_BODY_MASK, false).is_none());
            let hit = point_cast(origin, 1.0, None, DEFAULT_BODY_MASK, true).unwrap();
            assert_eq!((hit.distance, hit.point), (distance, [0.0, 1.0, 3.0]));
            assert!(point_cast(origin, 1.0, None, 0x81, true).is_none());
            assert!(point_cast(origin, 1.0, Some(0x8000_0003), DEFAULT_BODY_MASK, true).is_none());
        }
        let origin = [0.0, 1.0, 3.0 - near];
        assert_eq!(
            point_cast(origin, near, None, DEFAULT_BODY_MASK, true)
                .unwrap()
                .distance,
            near
        );
        assert!(point_cast(origin, near * 0.5, None, DEFAULT_BODY_MASK, true).is_none());
        contacts.switch(2, false);
        assert!(point_cast(origin, 1.0, None, DEFAULT_BODY_MASK, true).is_none());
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
                DEFAULT_BODY_MASK,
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
                DEFAULT_BODY_MASK,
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
                DEFAULT_BODY_MASK,
                true,
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn posed_door_model_queries_are_independent_of_physics_masks() {
        use lucy_physics::collision::cache::{Mesh, Placement, Shape, Triangle};
        use lucy_physics::contact::{
            mesh::ContactMesh,
            round::{RoundShape, Sphere},
            world::{StaticGeometry, StaticShape},
        };

        let mesh = |z: f32, mask| Mesh {
            vertices: vec![[-5.0, 0.0, z], [5.0, 0.0, z], [0.0, 5.0, z]],
            triangles: vec![Triangle {
                corners: [0, 1, 2],
                wings: [-1; 3],
                mask,
                surface: 0x6021,
                material: 0,
            }],
            nodes: Vec::new(),
            body: 1,
        };
        let wall = |z: f32, mask| {
            CollisionScene::placed_model(
                &[Shape::Mesh {
                    mask,
                    mesh: mesh(z, mask),
                }],
                Placement {
                    model: 0,
                    group: 0,
                    translation: [0.0; 3],
                    scale: [1.0; 3],
                    rotation: ContactFrame::IDENTITY.rotation,
                },
            )
            .unwrap()
        };
        let native_wall = |mask| {
            Arc::new(StaticGeometry::Mesh(Arc::new(
                ContactMesh::new(mesh(0.0, mask), [1.0; 3], mask).unwrap(),
            )))
        };
        let frame = ContactFrame {
            translation: [0.0, 0.0, 3.0],
            ..ContactFrame::IDENTITY
        };
        let physical = StaticShape::new(
            StaticGeometry::Round {
                shape: RoundShape::Sphere(Sphere {
                    center: [0.0; 3],
                    radius: 0.5,
                }),
                mask: 0x98,
            },
            Some(frame),
            0,
        )
        .unwrap()
        .moving();
        let contacts = Arc::new(
            ContactWorld::new(Vec::new())
                .unwrap()
                .with_switched(vec![vec![physical]])
                .unwrap(),
        );
        let entity = 0x8000_0378;
        let map = wall(10.0, DEFAULT_MAP_MASK);
        let native_model = native_wall(u16::MAX);
        let native_physics = native_wall(0x98);
        let rays = PlaceableRays::new(
            Arc::clone(&contacts),
            Vec::new(),
            Vec::new(),
            vec![
                ModelQueryPart {
                    group: 0,
                    entity,
                    part: 7,
                    node: 23,
                    category: 0,
                    frame,
                    scene: wall(0.0, u16::MAX),
                    native: Arc::clone(&native_model),
                    properties: None,
                },
                ModelQueryPart {
                    group: 0,
                    entity,
                    part: 8,
                    node: 24,
                    category: 0x1000,
                    frame,
                    scene: wall(0.0, 0x98),
                    native: Arc::clone(&native_physics),
                    properties: None,
                },
            ],
            Vec::new(),
            Vec::new(),
        );
        // Query frames are bone deltas, not component-1 or world-node
        // transforms. The shared registry exposes only explicitly published
        // actual frames, preserving nonuniform scale in the root.
        assert_eq!(rays.entity_frame(entity, None), None);
        assert_eq!(rays.entity_frame(entity, Some(23)), None);
        let root =
            EntityTransform::from_srt([0.0, 0.0, 0.0, 1.0], [2.0, 3.0, 4.0], [11.0, 12.0, 13.0]);
        let node = root.then(&EntityTransform {
            translation: [1.0, 2.0, 3.0],
            ..EntityTransform::IDENTITY
        });
        rays.pose_frame(entity, None, root);
        rays.pose_frame(entity, Some(23), node);
        assert_eq!(rays.entity_frame(entity, None), Some(root));
        assert_eq!(rays.entity_frame(entity, Some(23)), Some(node));
        assert_eq!(rays.entity_frame(entity, Some(0)), Some(root));
        assert_eq!(rays.part_node(0x8000_0000), Some(23));
        assert_eq!(rays.entity_frame(entity, Some(99)), None);
        assert_eq!(rays.entity_frame(entity + 1, None), None);
        assert_eq!(rays.part_node(0), None);
        rays.set_part_nodes([(0, 23)]);
        assert_eq!(rays.part_node(0), Some(23));
        assert_eq!(rays.part_node(1), None);
        let cast = |caster, body_mask, hit_shapes| {
            rays.cast_ray(
                &map,
                caster,
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                50.0,
                DEFAULT_MAP_MASK,
                body_mask,
                hit_shapes,
            )
            .unwrap()
        };
        let sweep = |caster, body_mask, hit_shapes| {
            rays.sweep_sphere(
                &map,
                caster,
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 50.0],
                0.25,
                DEFAULT_MAP_MASK,
                body_mask,
                hit_shapes,
            )
            .unwrap()
        };
        // An off group is excluded from every native query.
        assert_eq!(cast(None, DEFAULT_BODY_MASK, true).unwrap().distance, 10.0);
        assert!((sweep(None, 0x81, true).unwrap().fraction * 50.0 - 9.75).abs() < 0.0001);
        contacts.switch(0, true);
        // Category 0x1000 is enabled, but its physical mask 0x98 omits
        // the shot bit 0x40. The independent model query still meets it.
        assert_eq!(cast(None, DEFAULT_BODY_MASK, false).unwrap().distance, 10.0);
        assert_eq!(cast(None, DEFAULT_BODY_MASK, true).unwrap().distance, 3.0);
        assert_eq!(cast(None, 0x81, true).unwrap().distance, 3.0);
        assert_eq!(cast(None, 0, true).unwrap().distance, 3.0);
        assert!(cast(None, 0, false).is_none());
        assert_eq!(cast(Some(entity), 0x81, true).unwrap().distance, 10.0);
        assert!(cast(Some(entity), 0, true).is_none());
        let sphere = sweep(None, 0, true).unwrap();
        assert!((sphere.fraction * 50.0 - 2.75).abs() < 0.0001);
        assert!((sphere.point[2] - 2.99).abs() < 0.0001);
        assert!(sphere.normal[2] < -0.9999);
        assert_eq!(sphere.mask, u16::MAX);
        assert!(sweep(None, 0, false).is_none());
        assert!(sweep(Some(entity), 0, true).is_none());
        assert!(
            (sweep(None, DEFAULT_BODY_MASK, false).unwrap().fraction * 50.0 - 9.75).abs() < 0.0001
        );

        let point_cast = |origin, length, including_origin, hit_shapes| {
            let cast = if including_origin {
                PlaceableRays::cast_ray_including_origin
            } else {
                PlaceableRays::cast_ray
            };
            cast(
                &rays,
                &map,
                None,
                origin,
                [0.0, 0.0, 1.0],
                length,
                DEFAULT_MAP_MASK,
                0,
                hit_shapes,
            )
            .unwrap()
        };
        let near = f64::from(f32::EPSILON) * 2.0;
        for distance in [0.0, near] {
            let origin = [0.0, 1.0, 3.0 - distance];
            assert!(point_cast(origin, 1.0, false, true).is_none());
            let hit = point_cast(origin, 1.0, true, true).unwrap();
            assert_eq!((hit.distance, hit.point), (distance, [0.0, 1.0, 3.0]));
            assert!(point_cast(origin, 1.0, true, false).is_none());
        }
        let origin = [0.0, 1.0, 3.0 - near];
        assert_eq!(point_cast(origin, near, true, true).unwrap().distance, near);
        assert!(point_cast(origin, near * 0.5, true, true).is_none());
        contacts.switch(0, false);
        assert!(point_cast(origin, 1.0, true, true).is_none());
        assert!(cast(None, 0, true).is_none());
        assert!(sweep(None, 0, true).is_none());
        contacts.switch(0, true);

        let nearby = |center: [f32; 3]| ContactBounds {
            low: center.map(|lane| lane - 0.05),
            high: center.map(|lane| lane + 0.05),
        };
        let ids_in = |center| {
            let mut ids = Vec::new();
            rays.for_each_model_part_in(nearby(center), None, |id, _, _, _, _, _, _, _| {
                ids.push(id)
            });
            ids
        };
        // Registration caches both parts at their initial translated pose.
        assert_eq!(ids_in([0.0, 1.0, 3.0]), [0x8000_0000, 0x8000_0001]);
        assert!(ids_in([0.0, 1.0, 6.0]).is_empty());

        let contact = |mask, body_mask, hit_shapes| {
            rays.cast_ray_contact(
                &map,
                None,
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                50.0,
                mask,
                body_mask,
                hit_shapes,
            )
            .unwrap()
        };
        let selected = contact(DEFAULT_MAP_MASK, DEFAULT_BODY_MASK, true).unwrap();
        assert_eq!(
            (
                selected.hit.distance,
                selected.entity,
                selected.part,
                selected.node
            ),
            (3.0, entity, Some(7), 23)
        );
        let world = contact(DEFAULT_MAP_MASK, DEFAULT_BODY_MASK, false).unwrap();
        assert_eq!(
            (world.hit.distance, world.entity, world.part, world.node),
            (10.0, 0, None, 0)
        );
        let sphere_contact = rays
            .sweep_sphere_contact(
                &map,
                None,
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 50.0],
                0.25,
                DEFAULT_MAP_MASK,
                0,
                true,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                sphere_contact.entity,
                sphere_contact.part,
                sphere_contact.node
            ),
            (entity, Some(7), 23)
        );
        assert!((sphere_contact.hit.fraction * 50.0 - 2.75).abs() < 0.0001);
        let point_contact = rays
            .cast_ray_including_origin_contact(
                &map,
                None,
                [0.0, 1.0, 3.0],
                [0.0, 0.0, 1.0],
                1.0,
                DEFAULT_MAP_MASK,
                0,
                true,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                point_contact.hit.distance,
                point_contact.entity,
                point_contact.part,
                point_contact.node
            ),
            (0.0, entity, Some(7), 23)
        );

        // Breaking one part leaves its sibling intact and its native ID
        // reserved. Disabled parts are absent from every query family.
        rays.set_model_part_enabled(0, 7, false);
        rays.set_model_part_enabled(0, 99, false);
        assert_eq!(ids_in([0.0, 1.0, 3.0]), [0x8000_0001]);
        assert!(cast(None, 0, true).is_none());
        assert!(sweep(None, 0, true).is_none());
        assert!(point_cast([0.0, 1.0, 3.0], 1.0, true, true).is_none());
        assert!(
            rays.with_model_part(0x8000_0000, |_, _, _, _, _, _, _, _| ())
                .is_none()
        );
        let mut intact = 0;
        rays.for_each_model_part(None, |id, _, part, _, _, _, _, _| {
            intact += 1;
            assert_eq!((id, part), (0x8000_0001, 8));
        });
        assert_eq!(intact, 1);
        let sibling = contact(0x8, 0x1000, false).unwrap();
        assert_eq!(
            (
                sibling.hit.distance,
                sibling.entity,
                sibling.part,
                sibling.node
            ),
            (3.0, entity, Some(8), 24)
        );
        let world = contact(DEFAULT_MAP_MASK, DEFAULT_BODY_MASK, true).unwrap();
        assert_eq!((world.entity, world.part, world.node), (0, None, 0));
        assert_eq!(rays.entity_frame(entity, None), Some(root));
        assert_eq!(rays.entity_frame(entity, Some(23)), Some(node));

        // Unknown part/group keys do not replace registered geometry.
        rays.pose_models([
            (0, 99, ContactFrame::IDENTITY),
            (99, 7, ContactFrame::IDENTITY),
            (
                0,
                7,
                ContactFrame {
                    translation: [0.0, 0.0, 6.0],
                    ..frame
                },
            ),
        ]);
        // Pose publication must not silently re-enable a broken part.
        assert!(ids_in([0.0, 1.0, 6.0]).is_empty());
        assert!(contact(DEFAULT_MAP_MASK, 0, true).is_none());
        assert!(
            rays.with_model_part(0x8000_0000, |_, _, _, _, _, _, _, _| ())
                .is_none()
        );
        rays.set_model_part_enabled(0, 7, true);
        let restored = rays
            .with_model_part(0x8000_0000, |id, _, part, _, _, frame, _, _| {
                (id, part, frame.translation)
            })
            .unwrap();
        assert_eq!(restored, (0x8000_0000, 7, [0.0, 0.0, 6.0]));
        // The farther model-only hit is considered first, then the nearer
        // physics sibling replaces both its geometry and its provenance.
        let nearest = contact(0x8, 0x1000, true).unwrap();
        assert_eq!(
            (
                nearest.hit.distance,
                nearest.entity,
                nearest.part,
                nearest.node
            ),
            (3.0, entity, Some(8), 24)
        );
        let nearest_sphere = rays
            .sweep_sphere_contact(
                &map,
                None,
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 50.0],
                0.25,
                0x8,
                0x1000,
                true,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                nearest_sphere.entity,
                nearest_sphere.part,
                nearest_sphere.node
            ),
            (entity, Some(8), 24)
        );
        assert!((nearest_sphere.hit.fraction * 50.0 - 2.75).abs() < 0.0001);
        assert_eq!(cast(None, 0, true).unwrap().distance, 6.0);
        assert!((sweep(None, 0, true).unwrap().fraction * 50.0 - 5.75).abs() < 0.0001);
        assert!(point_cast([0.0, 1.0, 3.0], 1.0, true, true).is_none());
        let hit = point_cast([0.0, 1.0, 6.0], 1.0, true, true).unwrap();
        assert_eq!((hit.distance, hit.point), (0.0, [0.0, 1.0, 6.0]));
        // Filtering out the first part must not renumber the second.
        assert_eq!(ids_in([0.0, 1.0, 3.0]), [0x8000_0001]);
        assert_eq!(ids_in([0.0, 1.0, 6.0]), [0x8000_0000]);

        // Rotate the query frame as well: hit points and normals are
        // returned in world space, with the original segment fraction.
        let half_turn = std::f32::consts::FRAC_1_SQRT_2;
        rays.pose_models([(
            0,
            7,
            ContactFrame {
                translation: [0.0, 3.0, 0.0],
                rotation: [half_turn, 0.0, 0.0, half_turn],
            },
        )]);
        // A rotation refreshes cached world bounds as well as translation.
        assert_eq!(ids_in([0.0, 3.0, 1.0]), [0x8000_0000]);
        assert!(ids_in([0.0, 1.0, 6.0]).is_empty());
        assert_eq!(ids_in([0.0, 1.0, 3.0]), [0x8000_0001]);
        rays.for_each_model_part_in(
            nearby([0.0, 3.0, 1.0]),
            Some(entity),
            |_, _, _, _, _, _, _, _| panic!("a caster must not visit its own bounded model"),
        );
        let floor = rays
            .sweep_sphere(
                &map,
                None,
                [0.0, 4.0, 1.0],
                [0.0, 3.1, 1.0],
                0.25,
                DEFAULT_MAP_MASK,
                0,
                true,
            )
            .unwrap()
            .unwrap();
        assert!((4.0 - 0.9 * floor.fraction - 3.25).abs() < 0.0001);
        assert!((floor.point[1] - 3.01).abs() < 0.0001);
        assert!((floor.point[2] - 1.0).abs() < 0.0001);
        assert!(floor.normal[1] > 0.9999);
        let floor_ray = rays
            .cast_ray(
                &map,
                None,
                [0.0, 4.0, 1.0],
                [0.0, -1.0, 0.0],
                2.0,
                DEFAULT_MAP_MASK,
                0,
                true,
            )
            .unwrap()
            .unwrap();
        assert!((floor_ray.distance - 1.0).abs() < 0.0001);
        assert!((floor_ray.point[1] - 3.0).abs() < 0.0001);
        assert!(floor_ray.normal[1].abs() > 0.9999);
        assert_eq!(rays.entity_frame(entity, None), Some(root));
        assert_eq!(rays.entity_frame(entity, Some(23)), Some(node));
        // Physics parts in the canonical registry keep the native category
        // and map-mask policy even when model hit shapes are disabled.
        let physical_cast = |caster, body_mask| {
            rays.cast_ray(
                &map,
                caster,
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                50.0,
                0x8,
                body_mask,
                false,
            )
            .unwrap()
        };
        assert_eq!(physical_cast(None, 0x1000).unwrap().distance, 3.0);
        assert!(physical_cast(None, 0x81).is_none());
        assert!(physical_cast(Some(entity), 0x1000).is_none());
        let physical_sphere = rays
            .sweep_sphere(
                &map,
                None,
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 50.0],
                0.25,
                0x8,
                0x1000,
                false,
            )
            .unwrap()
            .unwrap();
        assert!((physical_sphere.fraction * 50.0 - 2.75).abs() < 0.0001);
        assert_eq!(physical_sphere.mask, 0x98);
        let mut visited = 0;
        rays.for_each_model_part(
            None,
            |id, owner, part, node, category, current, geometry, flags| {
                visited += 1;
                assert_eq!(owner, entity);
                assert_eq!(flags, None);
                let StaticGeometry::Mesh(mesh) = geometry else {
                    panic!("registered native mesh");
                };
                assert_eq!(mesh.surface_flags(0), Some(0x6021));
                if category == 0 {
                    assert_eq!((part, node), (7, 23));
                    assert_eq!(id, 0x8000_0000);
                    assert!(std::ptr::eq(geometry, native_model.as_ref()));
                    assert_eq!(current.translation, [0.0, 3.0, 0.0]);
                    assert_eq!(current.rotation, [half_turn, 0.0, 0.0, half_turn]);
                } else {
                    assert_eq!((part, node, category), (8, 24, 0x1000));
                    assert_eq!(id, 0x8000_0001);
                    assert!(std::ptr::eq(geometry, native_physics.as_ref()));
                    assert_eq!(current, frame);
                }
            },
        );
        assert_eq!(visited, 2);
        rays.for_each_model_part(Some(entity), |_, _, _, _, _, _, _, _| {
            panic!("a caster must not visit its own model");
        });
        let revisited = rays.with_model_part(
            0x8000_0000,
            |id, owner, part, node, category, current, geometry, flags| {
                assert!(std::ptr::eq(geometry, native_model.as_ref()));
                assert_eq!(flags, None);
                (id, owner, part, node, category, current.translation)
            },
        );
        assert_eq!(
            revisited,
            Some((0x8000_0000, entity, 7, 23, 0, [0.0, 3.0, 0.0]))
        );
        assert!(
            rays.with_model_part(0, |_, _, _, _, _, _, _, _| ())
                .is_none()
        );
        assert!(
            rays.with_model_part(0x8000_0002, |_, _, _, _, _, _, _, _| ())
                .is_none()
        );
        contacts.switch(0, false);
        rays.set_model_part_enabled(0, 7, true);
        let world = contact(DEFAULT_MAP_MASK, DEFAULT_BODY_MASK, true).unwrap();
        assert_eq!((world.entity, world.part, world.node), (0, None, 0));
        rays.for_each_model_part(None, |_, _, _, _, _, _, _, _| {
            panic!("a disabled group must not expose model geometry");
        });
        rays.for_each_model_part_in(nearby([0.0, 3.0, 1.0]), None, |_, _, _, _, _, _, _, _| {
            panic!("a disabled group must not pass bounded visitation")
        });
        assert!(
            rays.with_model_part(0x8000_0000, |_, _, _, _, _, _, _, _| ())
                .is_none()
        );
        // Collision disablement does not destroy the entity's frame.
        assert_eq!(rays.entity_frame(entity, None), Some(root));
        rays.remove_entity_frames(entity);
        assert_eq!(rays.entity_frame(entity, None), None);
        assert_eq!(rays.entity_frame(entity, Some(23)), None);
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
                    None,
                    |entity| {
                        queried.push(entity);
                        entity == 2
                    },
                    |_, _, _, _| Ok(None),
                )
                .unwrap()
                .and_then(ShotContact::body)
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
                .resolve(&[ally], None, |_| true, |_, _, _, _| Ok(None))
                .unwrap()
                .and_then(ShotContact::body)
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
        let scene = || {
            CollisionScene::placed_model(
                &[],
                Placement {
                    model: 0,
                    group: 0,
                    translation: [0.0; 3],
                    scale: [1.0; 3],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                },
            )
            .unwrap()
        };
        const ENTITY: u32 = 0x8000_0001;
        const PROFILE: u64 = 0x0690_0000_0000_012F;
        const STATIC_PROFILE: u64 = 0x0690_0000_0000_012E;
        let map = SceneRays {
            scene: Arc::new(scene()),
            regions: None,
            actors: Arc::default(),
            placeables: Arc::new(PlaceableRays::new(
                Arc::clone(&contacts),
                Vec::new(),
                Vec::new(),
                // A hit shape of the same model: no proxy of the contact world.
                vec![ModelQueryPart {
                    group: 0,
                    entity: ENTITY,
                    part: 1,
                    node: 23,
                    category: 0,
                    frame: ContactFrame::IDENTITY,
                    scene: scene(),
                    native: Arc::new(StaticGeometry::Round {
                        shape: RoundShape::Sphere(Sphere {
                            center: [0.0, 0.0, 2.0],
                            radius: 1.0,
                        }),
                        mask: u16::MAX,
                    }),
                    properties: Some(0),
                }],
                vec![(shape_id, ENTITY, 0x1000)],
                vec![(ENTITY, 0x0E90_0000_0000_002A)],
            )),
            profiles: Arc::new(RayProfiles {
                profiles: HashMap::from([
                    (
                        PROFILE,
                        RayProfile {
                            map: 0x40,
                            body: 0x1081,
                            hit_shapes: false,
                            deny: 0,
                        },
                    ),
                    (
                        STATIC_PROFILE,
                        RayProfile {
                            map: 0x40,
                            body: 0x81,
                            hit_shapes: false,
                            deny: 0,
                        },
                    ),
                ]),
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
        // Authored profile 0001 includes animated category 0x1000.
        query.profile = None;
        assert_eq!(map.placement_cast(&query).unwrap().unwrap().entity, ENTITY);
        query.profile = Some(STATIC_PROFILE);
        assert_eq!(map.placement_cast(&query).unwrap().unwrap().entity, 0);
        // The prompt selector names its masks itself; the profile is unread.
        let mut prompt = PlacementPromptCast {
            cast: query,
            segment: [0.0; 3],
            map_mask: 0x40,
            body_mask: 0x1081,
            hit_shapes: false,
            deny: 5,
        };
        let hit = map.placement_prompt_cast(&prompt).unwrap().unwrap();
        assert_eq!((hit.entity, hit.point), (ENTITY, [0.0, 0.0, 3.0]));
        assert_eq!((hit.shape, hit.fraction), (shape_id, 0.25));
        // It met the sphere's side, which is no ground.
        assert_eq!(
            map.placement_prompt_ground(&hit, 0.1, true, 0x40),
            Some(false)
        );
        prompt.hit_shapes = true;
        let hit = map.placement_prompt_cast(&prompt).unwrap().unwrap();
        assert_eq!((hit.entity, hit.point), (ENTITY, [0.0, 0.0, 1.0]));
        assert_eq!(map.placeables.shape_node(hit.shape), Some(23));
        prompt.cast.ignore = &ignore;
        let hit = map.placement_prompt_cast(&prompt).unwrap().unwrap();
        assert_eq!((hit.entity, hit.point), (0, [0.0, 0.0, 7.0]));
        // Regions this map doesn't have are unknown, not free.
        assert_eq!(map.placement_prompt_region([0.0; 3], [0.0; 3]), None);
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
