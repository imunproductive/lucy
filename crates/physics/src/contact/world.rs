//! Ordered static proxies and scene sweeps for retail movement collision.
//!
//! Ports `engine_world`, `StaticWorld`, and `scene_sweep` from the Python
//! reference. The character body and its per-shape contact state live above
//! this immutable geometry.
//!
//! Client functions: fat AABB overlap 0x7FF789D110E0 (no sign bit in
//! `(a.high - b.low) | (b.high - a.low)`); shape AABB 0x7FF789D057B0
//! (polytope 0x7FF789CE94B0, capsule 0x7FF789CEBA90, sphere 0x7FF789CEBB20).
//! The probe's scene sweep 0x7FF789D25900 -> 0x7FF789D1D7E0 ->
//! 0x7FF789D22360 -> 0x7FF789D05490, with GJK ray casts per shape (polytope
//! 0x7FF789CE9A00, capsule 0x7FF789CEBEB0, sphere 0x7FF789CEC7F0; no shrink).
//! The broadphase hands the best fraction on as the next shape's limit, so a
//! later shape counts only when strictly closer. Unverified: the world's
//! shape order (chunk polytopes, meshes, then props in placeable order).
//!
//! Switched shapes ([`ContactWorld::with_switched`]): the spawn rooms' team
//! walls (graph `0FA8`, definitions `1C90`/`1C91`) are the models of
//! server-owned placeables that stand in every PvP doorway in pairs, one
//! stopping each team (their meshes' masks 0x88 and 0x90: team proxy 0x08
//! or 0x10, `lucy_assets` `map_areas`). The client turns a wall on for
//! the team it stops only while its graph's state 3 runs (after game
//! message `0845`); the match does the same through
//! [`ContactWorld::switch`]. A switched-off shape is out of every query;
//! a body drops its pairs with it at its next pair update.
//!
//! Individual shapes ([`ContactWorld::set_shape_enabled`]) can also leave
//! every query without changing their geometry, masks, ids or poses. A
//! shape participates only while both it and its switched group are on.
//! Re-enabling it is independent of switching its group.
//!
//! Moving shapes ([`StaticShape::moving`], [`ContactWorld::place`]): the
//! parts of an idle-animated server placeable's model that its animation
//! moves (Hanamura's cars `03B6`/`03B7`, whose bodies bob on their
//! springs). They stay out of the column grid: each query looks at where
//! each stands now. A move counts as a switch change, so a body rebuilds
//! its contacts with the moved shapes at its next pair update.

use std::collections::{BTreeSet, HashMap, hash_map::Entry};
use std::error::Error;
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use crate::collision::cache::{
    CacheError, CollisionCache, Hull, Mesh, Placement, RayCacheIdentity, Shape,
};
use crate::collision::grid::{ColumnGrid, ColumnRange, GridBuilder};
use crate::collision::index::{GroundHit, SceneTriangle, TriangleIndex};
use crate::collision::scene::placed_triangles;
use crate::contact::cache::CapsulePose;
use crate::contact::gjk::PointSetSize;
use crate::contact::gjk::sweep::{
    CastFrame, CastOptions, CastShape, MeshProbe, ShapeHit, mesh_sweep, shape_cast,
};
use crate::contact::math::{
    ContactFrame, TINY, Vec3, add, dot, maxps, minps, mul, native_normalize, scale, sub,
};
use crate::contact::mesh::{ContactBounds, ContactMesh, ContactMeshError};
use crate::contact::round::{RoundObstacle, RoundShape};
use crate::contact::triangle::SKIN;
use crate::nav::FastSet;

pub(crate) mod cast;

const STATIC_COLUMN_WIDTH: f64 = 4.0;
const HUGE_PROXY_COLUMNS: u64 = 1024;
pub(crate) const PROXY_MARGIN: f32 = 0.1;
const SWEEP_REACH: f64 = 0.05;

#[derive(Debug)]
pub enum ContactWorldError {
    Cache(CacheError),
    Mesh(ContactMeshError),
    InvalidGeometry,
    IndexLimit,
}

impl fmt::Display for ContactWorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cache(error) => fmt::Display::fmt(error, f),
            Self::Mesh(error) => fmt::Display::fmt(error, f),
            Self::InvalidGeometry => f.write_str("invalid static contact geometry or frame"),
            Self::IndexLimit => {
                f.write_str("static contact proxies exceed the collision grid limit")
            }
        }
    }
}

impl Error for ContactWorldError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Cache(error) => Some(error),
            Self::Mesh(error) => Some(error),
            _ => None,
        }
    }
}

impl From<CacheError> for ContactWorldError {
    fn from(value: CacheError) -> Self {
        Self::Cache(value)
    }
}

impl From<ContactMeshError> for ContactWorldError {
    fn from(value: ContactMeshError) -> Self {
        Self::Mesh(value)
    }
}

#[derive(Clone)]
pub enum StaticGeometry {
    Mesh(Arc<ContactMesh>),
    Hull(Arc<Hull>),
    Round { shape: RoundShape, mask: u16 },
}

impl StaticGeometry {
    pub fn mask(&self) -> u16 {
        match self {
            Self::Mesh(mesh) => mesh.mask,
            Self::Hull(hull) => hull.mask,
            Self::Round { mask, .. } => *mask,
        }
    }

    /// The native admission mask (proxy `+146`): a mesh with its BVH takes
    /// the root's (`0x7FF789D044F0`), other shapes their holder's.
    pub fn admission(&self) -> u16 {
        match self {
            Self::Mesh(mesh) => mesh.admission(),
            _ => self.mask(),
        }
    }

    /// Canonical native bounds for a query part at its current rigid pose.
    pub fn bounds(&self, frame: Option<ContactFrame>) -> Option<ContactBounds> {
        shape_bounds(self, frame, frame.map(Into::into))
    }
}

/// The shots' f64 ray view's scene admission (`crate::collision::scene`):
/// static-world geometry counts as category 0x81 there. Model-only category
/// zero belongs to the separate hit-shapes pass and is never physics-world
/// geometry. The canonical world's own queries use [`SceneFilter`].
pub fn scene_category_admitted(category: Option<u16>, scene_flags: u16) -> bool {
    scene_flags & category.unwrap_or(0x81) != 0
}

/// The bodies the character mover admits (`0x7FF789B463F0`'s include word;
/// the ground probe's `0x1091/0x1089` admit the same static bodies).
pub const MOVER_BODIES: u16 = 0x1481;

/// A shape's native filter words (proxy `+144/+146/+148`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShapeFilter {
    /// Body category: 1 static, 0x80/0x1000 static model parts, 0x100
    /// dynamic, 0x800 sensor.
    pub body: u16,
    /// Admission mask: the query categories it stops.
    pub mask: u16,
    /// Signed collision group.
    pub group: i16,
}

/// A query's native filter words, as `0x7FF789D077A0` reads them: `+0`
/// the categories it is (tested against a shape's admission mask), `+2` the
/// bodies it admits, `+4` its signed group, `+7` a mode that skips the mask
/// test.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneFilter {
    pub mask: u16,
    pub bodies: u16,
    pub group: i16,
    pub skip_mask: bool,
}

impl SceneFilter {
    /// The terrain packet's filter, header `0x000F000010810018`: categories
    /// 0x18, bodies 0x1081, group 0, the mask tested. Its point branch is a
    /// zero-radius [`SceneCast`] (margin 0.005, inclusive `0 <= f <= max`);
    /// its owner include word `0x0001000000000000` is
    /// [`ContactWorld::scene_query`]'s `admit` (refs `QueryWorldNative.md`).
    pub const TERRAIN: Self = Self {
        mask: 0x18,
        bodies: 0x1081,
        group: 0,
        skip_mask: false,
    };

    /// The character mover's filter for its team proxy category.
    pub fn mover(category: u16) -> Self {
        Self {
            mask: category,
            bodies: MOVER_BODIES,
            group: 0,
            skip_mask: false,
        }
    }

    /// `0x7FF789D077A0`: the bodies, then (unless skipped) the mask, then
    /// the signed groups: both 0 admit; equal magnitudes admit only when
    /// both are positive; unequal magnitudes admit only when neither is.
    pub fn admits(self, shape: ShapeFilter) -> bool {
        if self.bodies & shape.body == 0 || !self.skip_mask && shape.mask & self.mask == 0 {
            return false;
        }
        let (query, shape) = (self.group, shape.group);
        if query == 0 && shape == 0 {
            return true;
        }
        if query.unsigned_abs() == shape.unsigned_abs() {
            query > 0 && shape > 0
        } else {
            query <= 0 && shape <= 0
        }
    }
}

pub struct StaticShape {
    geometry: StaticGeometry,
    placed: Placed,
    /// A solid's native property dword (proxy `+162/+164`: low material,
    /// high surface flags); a mesh hit takes its triangle's instead.
    properties: u32,
    /// The native filter words (proxy `+144/+146/+148`).
    filter: ShapeFilter,
    /// Authored model-part ordinal for scene queries; mover IDs stay unchanged.
    scene_order: Option<u32>,
    /// A moving shape's place now ([`ContactWorld::place`]); `placed` is
    /// where it started.
    moving: Option<RwLock<Placed>>,
    /// Independent eligibility; switched groups never change this bit.
    enabled: AtomicBool,
    /// The group that switches it ([`ContactWorld::with_switched`]).
    switch: Option<usize>,
    /// The platform a mover standing on it rides ([`Platform`]).
    platform: Option<Platform>,
    /// Its triangles where the mover's ground rays meet them
    /// ([`ContactWorld::ground`]).
    ground: Option<Ground>,
}

/// The entity and node of a server placeable's model that a mover
/// standing on one of its shapes rides (`crate::mover::platform`): the
/// client gives the ground shape's owner as the mover's parent when it has
/// component 77 and any of components 28, 39, 27 or 98, with the shape's
/// node (`0x7FF789B4A250`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Platform {
    pub entity: u32,
    /// The skeleton node's id, 0 for the entity's own frame.
    pub node: u32,
    /// The node's frame in the shape's: its rest place in the model (the
    /// shape's frame moves it with its bone), the translation times the
    /// placeable's scale; the identity for node 0.
    pub node_place: ContactFrame,
    /// The share of the platform's velocity the mover takes (component 77
    /// `m_2F528438`).
    pub factor: f32,
}

/// A shape's triangles in its own frame (`collision::scene::probe_triangles`)
/// and where it stands now, indexed for the mover's ground rays.
struct Ground {
    local: Box<[SceneTriangle]>,
    placed: RwLock<Arc<TriangleIndex>>,
}

impl Ground {
    fn index(
        local: &[SceneTriangle],
        frame: Option<ContactFrame>,
    ) -> Result<Arc<TriangleIndex>, ContactWorldError> {
        let frame = frame.unwrap_or(ContactFrame::IDENTITY);
        TriangleIndex::new(placed_triangles(local, frame.translation, frame.rotation))
            .map(Arc::new)
            .map_err(|_| ContactWorldError::InvalidGeometry)
    }
}

/// Where a shape stands: its frame, the matrix the casts take, its fat
/// AABB.
#[derive(Clone, Copy)]
struct Placed {
    frame: Option<ContactFrame>,
    matrix: Option<CastFrame>,
    fat: Option<ContactBounds>,
}

impl Placed {
    fn new(
        geometry: &StaticGeometry,
        frame: Option<ContactFrame>,
    ) -> Result<Self, ContactWorldError> {
        if frame.is_some_and(|frame| {
            !frame
                .translation
                .into_iter()
                .chain(frame.rotation)
                .all(f32::is_finite)
        }) {
            return Err(ContactWorldError::InvalidGeometry);
        }
        let matrix = frame.map(CastFrame::from);
        let fat = shape_bounds(geometry, frame, matrix).map(|bounds| ContactBounds {
            low: sub(bounds.low, [PROXY_MARGIN; 3]),
            high: add(bounds.high, [PROXY_MARGIN; 3]),
        });
        if fat
            .is_some_and(|bounds| !valid_box(bounds.low.map(f64::from), bounds.high.map(f64::from)))
        {
            return Err(ContactWorldError::InvalidGeometry);
        }
        Ok(Self { frame, matrix, fat })
    }
}

impl StaticShape {
    /// A shape with the native defaults of a static solid: body category 1
    /// (`0x7FF78AA51DA0`, `0x7FF78A9CA720`), its geometry's mask as the
    /// admission mask, signed group 0, and material 0 under `surface_flags`.
    pub fn new(
        geometry: StaticGeometry,
        frame: Option<ContactFrame>,
        surface_flags: u16,
    ) -> Result<Self, ContactWorldError> {
        let placed = Placed::new(&geometry, frame)?;
        let filter = ShapeFilter {
            body: 1,
            mask: geometry.admission(),
            group: 0,
        };
        Ok(Self {
            geometry,
            placed,
            properties: u32::from(surface_flags) << 16,
            filter,
            scene_order: None,
            moving: None,
            enabled: AtomicBool::new(true),
            switch: None,
            platform: None,
            ground: None,
        })
    }

    /// This shape with a solid's native property dword (low material, high
    /// surface flags), replacing `surface_flags` given to [`Self::new`].
    pub fn with_properties(self, properties: u32) -> Self {
        Self { properties, ..self }
    }

    /// This shape, whose triangles `local` (in its frame,
    /// `collision::scene::probe_triangles`) the mover's ground rays meet
    /// too ([`ContactWorld::ground`]): a server placeable's, which the
    /// movement cache's triangle index leaves out.
    pub fn with_ground(self, local: Vec<SceneTriangle>) -> Result<Self, ContactWorldError> {
        let placed = Ground::index(&local, self.frame())?;
        Ok(Self {
            ground: Some(Ground {
                local: local.into(),
                placed: RwLock::new(placed),
            }),
            ..self
        })
    }

    /// This shape, which the match moves ([`ContactWorld::place`]): the
    /// animated parts of an idle-animated model.
    pub fn moving(self) -> Self {
        Self {
            moving: Some(RwLock::new(self.placed)),
            ..self
        }
    }

    /// This shape, part of a platform a mover rides ([`Platform`]).
    pub fn on_platform(self, platform: Platform) -> Self {
        Self {
            platform: Some(platform),
            ..self
        }
    }

    pub fn platform(&self) -> Option<Platform> {
        self.platform
    }

    pub fn is_moving(&self) -> bool {
        self.moving.is_some()
    }

    fn placed(&self) -> Placed {
        self.moving.as_ref().map_or(self.placed, |moving| {
            *moving.read().unwrap_or_else(PoisonError::into_inner)
        })
    }

    pub fn geometry(&self) -> &StaticGeometry {
        &self.geometry
    }

    /// Native query highword; meshes supply the word of the hit triangle.
    pub fn surface_flags(&self) -> u16 {
        (self.properties >> 16) as u16
    }

    /// A solid's native property dword (low material, high surface flags);
    /// meshes supply the dword of the hit triangle.
    pub fn properties(&self) -> u32 {
        self.properties
    }

    /// The native filter words D077A0 tests.
    pub fn filter(&self) -> ShapeFilter {
        self.filter
    }

    /// Native body category (proxy `+144`), independent of the geometry's
    /// admission mask.
    pub fn body_category(&self) -> u16 {
        self.filter.body
    }

    pub fn with_body_category(self, category: u16) -> Self {
        Self {
            filter: ShapeFilter {
                body: category,
                ..self.filter
            },
            ..self
        }
    }

    /// Keep an authored model's native part order independently of mover IDs.
    pub fn with_scene_order(self, part: u32) -> Self {
        Self {
            scene_order: Some(part),
            ..self
        }
    }

    /// The authored part used by native scene ordering, when registered.
    pub fn model_part(&self) -> Option<u32> {
        self.scene_order
    }

    pub fn frame(&self) -> Option<ContactFrame> {
        self.placed().frame
    }

    pub fn fat_bounds(&self) -> Option<ContactBounds> {
        self.placed().fat
    }
}

fn shape_bounds(
    geometry: &StaticGeometry,
    frame: Option<ContactFrame>,
    matrix: Option<CastFrame>,
) -> Option<ContactBounds> {
    let transform = matrix.unwrap_or_else(|| ContactFrame::IDENTITY.into());
    match geometry {
        StaticGeometry::Hull(hull) => {
            if hull.vertices.is_empty() {
                return None;
            }
            let mut low = [f32::MAX; 3];
            let mut high = [-f32::MAX; 3];
            for &point in &hull.vertices {
                let turned = transform.rotate_only(point);
                low = std::array::from_fn(|k| minps(low[k], turned[k]));
                high = std::array::from_fn(|k| maxps(high[k], turned[k]));
            }
            let translation = frame.map_or([0.0; 3], |frame| frame.translation);
            Some(ContactBounds {
                low: add(sub(low, [SKIN; 3]), translation),
                high: add(add([SKIN; 3], high), translation),
            })
        }
        StaticGeometry::Round {
            shape: RoundShape::Sphere(sphere),
            ..
        } => {
            let center = transform.transform(sphere.center);
            Some(ContactBounds {
                low: sub(center, [sphere.radius; 3]),
                high: add(center, [sphere.radius; 3]),
            })
        }
        StaticGeometry::Round {
            shape: RoundShape::Capsule(capsule),
            ..
        } => {
            let a = transform.transform(capsule.a);
            let b = transform.transform(capsule.b);
            Some(ContactBounds {
                low: std::array::from_fn(|k| minps(a[k], b[k]) - capsule.radius),
                high: std::array::from_fn(|k| maxps(a[k], b[k]) + capsule.radius),
            })
        }
        StaticGeometry::Mesh(mesh) => {
            let bounds = mesh.bounds()?;
            let low = sub(bounds.low, [SKIN; 3]);
            let high = add(bounds.high, [SKIN; 3]);
            let Some(frame) = frame else {
                return Some(ContactBounds { low, high });
            };
            Some(oriented_box(
                ContactBounds { low, high },
                frame,
                absolute_columns(transform),
            ))
        }
    }
}

pub(crate) fn absolute_columns(matrix: CastFrame) -> [Vec3; 3] {
    matrix
        .columns()
        .map(|column| column.map(|x| maxps(0.0 - x, x)))
}

pub(crate) fn oriented_box(
    bounds: ContactBounds,
    frame: ContactFrame,
    [c0, c1, c2]: [Vec3; 3],
) -> ContactBounds {
    let ContactBounds { low, high } = bounds;
    let center = frame.place(scale(add(low, high), 0.5));
    let [hx, hy, hz] = scale(sub(high, low), 0.5);
    let extent = add(add(scale(c1, hy), scale(c0, hx)), scale(c2, hz));
    ContactBounds {
        low: sub(center, extent),
        high: add(extent, center),
    }
}

fn valid_box(low: [f64; 3], high: [f64; 3]) -> bool {
    (0..3).all(|k| low[k].is_finite() && high[k].is_finite() && low[k] <= high[k])
}

fn columns(low: [f64; 3], high: [f64; 3]) -> Option<ColumnRange> {
    ColumnRange::for_width([low[0], low[2]], [high[0], high[2]], STATIC_COLUMN_WIDTH)
}

pub(crate) fn overlaps(low: [f64; 3], high: [f64; 3], bounds: ContactBounds) -> bool {
    (0..3).all(|k| {
        !(high[k] - f64::from(bounds.low[k])).is_sign_negative()
            && !(f64::from(bounds.high[k]) - low[k]).is_sign_negative()
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldHit {
    pub hit: ShapeHit,
    pub shape: u32,
    pub triangle: Option<u32>,
}

/// A single-point scene ray or sphere query (`0x7FF789D25900` ->
/// `0x7FF789D1D7E0`), as submitted by the native mover's `B575C0` /
/// `B57730` and other scene queries. This is distinct from a movement
/// capsule sweep: zero-radius rays do not acquire the GJK proxy's skin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCast {
    pub start: Vec3,
    pub end: Vec3,
    pub radius: f32,
    pub filter: SceneFilter,
    /// B57730 enables this; B575C0 leaves it disabled.
    pub hit_initial_overlap: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCastHit {
    pub point: Vec3,
    pub normal: Vec3,
    pub fraction: f32,
    /// The native result's property dword at `+60/+62`: low material, high
    /// surface flags (a mesh's from the hit triangle, `0x7FF789CF3B20`; a
    /// solid's from its proxy, `0x7FF789D22360`).
    pub properties: u32,
    pub shape: u32,
    pub triangle: Option<u32>,
}

impl SceneCastHit {
    /// The upper word of [`Self::properties`] (surface bit 0 is the air
    /// rejection bit `0x10000`).
    pub fn surface_flags(&self) -> u16 {
        (self.properties >> 16) as u16
    }
}

/// A command's contact-world view. The caller has admitted only living,
/// visible opposing mover proxies (native categories 0x08/0x10), never the
/// owned 0x2000 body/shot capsule. Borrowing keeps peer poses command-local:
/// another player's command cannot replace this view's delayed geometry.
#[derive(Clone, Copy)]
pub(crate) struct ContactQuery<'a> {
    pub world: &'a ContactWorld,
    pub peers: &'a [CapsulePose],
}

#[derive(Clone, Copy)]
pub(crate) struct QueryHit {
    pub hit: ShapeHit,
    /// Ownerless mover proxies have no static shape/platform identity.
    pub shape: Option<u32>,
}

impl ContactQuery<'_> {
    pub fn ground(
        self,
        x: f64,
        z: f64,
        top: f64,
        bottom: f64,
        category: u16,
    ) -> Option<(GroundHit, Option<u32>)> {
        let mut best = self
            .world
            .ground(x, z, top, bottom, category)
            .map(|(hit, shape)| (hit, Some(shape)));
        // B48990's 0x1091/0x1089 admits the opposing mover category;
        // D077A0 also requires its 0x1498 mask to admit the query category.
        if category & 0x1498 == 0 {
            return best;
        }
        for &capsule in self.peers {
            let Some(hit) = peer_ground(capsule, x as f32, z as f32, top as f32, bottom as f32)
            else {
                continue;
            };
            if best.is_none_or(|(best, _)| hit.y > best.y) {
                best = Some((hit, None));
            }
        }
        best
    }

    pub fn scene_sweep(self, probe: MeshProbe<'_>) -> Result<Option<QueryHit>, PointSetSize> {
        let mut nearest = self.world.scene_sweep(probe)?.map(|hit| QueryHit {
            hit: hit.hit,
            shape: Some(hit.shape),
        });
        if self.peers.is_empty() || probe.category & 0x1498 == 0 {
            return Ok(nearest);
        }
        let moving = CastShape {
            points: probe.points,
            radius: maxps(SKIN, probe.radius),
            frame: Some(
                ContactFrame {
                    translation: probe.start,
                    ..ContactFrame::IDENTITY
                }
                .into(),
            ),
        };
        let translation = sub(probe.end, probe.start);
        let extent = probe
            .points
            .iter()
            .flatten()
            .map(|lane| lane.abs())
            .fold(0.0, f32::max);
        let reach = (f64::from(extent) + f64::from(probe.radius)) + SWEEP_REACH;
        let low = std::array::from_fn(|k| f64::from(probe.start[k].min(probe.end[k])) - reach);
        let high = std::array::from_fn(|k| f64::from(probe.start[k].max(probe.end[k])) + reach);
        for capsule in self.peers {
            let bounds = capsule.bounds();
            let fat = ContactBounds {
                low: sub(bounds.low, [PROXY_MARGIN; 3]),
                high: add(bounds.high, [PROXY_MARGIN; 3]),
            };
            if !overlaps(low, high, fat) {
                continue;
            }
            let local = capsule.local_capsule();
            if let Some(hit) = shape_cast(
                CastShape {
                    points: &[local.a, local.b],
                    radius: local.radius,
                    frame: Some(
                        ContactFrame {
                            translation: capsule.position,
                            ..ContactFrame::IDENTITY
                        }
                        .into(),
                    ),
                },
                moving,
                CastOptions {
                    translation,
                    max_fraction: nearest.map_or(1.0, |hit| hit.hit.fraction),
                    hit_touching: false,
                    shrink: false,
                },
            )? {
                nearest = Some(QueryHit { hit, shape: None });
            }
        }
        Ok(nearest)
    }
}

/// CEBEB0's upright-capsule/vertical-point-ray path reduces to the upper
/// sphere (CEC7F0). Keep its float32 ray/normal normalization and return the
/// sphere's surface witness, not a prism or a padded contact plane.
fn peer_ground(capsule: CapsulePose, x: f32, z: f32, top: f32, bottom: f32) -> Option<GroundHit> {
    // CEC7F0 first subtracts the frame, then the local cap. Flattening the
    // capsule into world endpoints changes both this and the witness's
    // final addition order.
    let start = sub([x, top, z], capsule.position);
    let cap = [0.0, capsule.top, 0.0];
    let delta = [0.0, bottom - top, 0.0];
    let length2 = dot(delta, delta);
    if length2 <= TINY || start[1] < cap[1] {
        return None;
    }
    let offset = sub(start, cap);
    let radius2 = capsule.radius * capsule.radius;
    if offset[0] * offset[0] + offset[2] * offset[2] > radius2 {
        return None;
    }
    if dot(offset, offset) < radius2 {
        return None;
    }
    let unit = native_normalize(delta);
    let along = -dot(unit, offset);
    let closest = add(offset, scale(unit, along));
    let across2 = dot(closest, closest);
    if radius2 < across2 {
        return None;
    }
    let distance = along - (radius2 - across2).sqrt();
    if distance < 0.0 || length2.sqrt() < distance {
        return None;
    }
    let radial = add(offset, scale(unit, distance));
    let normal = if dot(radial, radial) > TINY {
        native_normalize(radial)
    } else {
        scale(unit, -1.0)
    };
    let point = add(add(cap, scale(normal, capsule.radius)), capsule.position);
    let [nx, ny, nz] = normal.map(f64::from);
    let [px, py, pz] = point.map(f64::from);
    Some(GroundHit {
        y: py,
        normal: [nx, ny, nz],
        plane_offset: (nx * px + ny * py) + nz * pz,
        mask: 0x1498,
        surface: 0,
    })
}

pub struct ContactWorld {
    shapes: Vec<StaticShape>,
    grid: ColumnGrid,
    /// The moving shapes ([`StaticShape::moving`]), out of the grid: every
    /// query looks at each where it stands now.
    moving: Vec<u32>,
    /// The moving shapes with ground triangles ([`StaticShape::with_ground`]);
    /// the fixed ones are in the grid.
    grounded: Vec<u32>,
    /// Whether each switched group is on.
    switches: Box<[AtomicBool]>,
    /// Each switched group's shapes.
    groups: Box<[Range<u32>]>,
    /// Moved on by every group or individual enable change and every move,
    /// so bodies redo their pairs.
    epoch: AtomicU64,
}

impl ContactWorld {
    /// Keep the supplied proxy order. It also determines equal-fraction ties.
    pub fn new(shapes: Vec<StaticShape>) -> Result<Self, ContactWorldError> {
        Self::build(shapes, 0)
    }

    fn build(shapes: Vec<StaticShape>, groups: usize) -> Result<Self, ContactWorldError> {
        let mut grid = GridBuilder::with_large_limit(HUGE_PROXY_COLUMNS);
        let mut moving = Vec::new();
        let mut grounded = Vec::new();
        let mut ranges = vec![0..0; groups];
        for (index, shape) in shapes.iter().enumerate() {
            let id = u32::try_from(index).map_err(|_| ContactWorldError::IndexLimit)?;
            if let Some(group) = shape.switch {
                let range = &mut ranges[group];
                if range.start == range.end {
                    *range = id..id;
                }
                range.end = id + 1;
            }
            if shape.is_moving() {
                moving.push(id);
                if shape.ground.is_some() {
                    grounded.push(id);
                }
                continue;
            }
            let Some(bounds) = shape.placed.fat else {
                continue;
            };
            let range = columns(bounds.low.map(f64::from), bounds.high.map(f64::from))
                .ok_or(ContactWorldError::InvalidGeometry)?;
            grid.insert(id, range)
                .map_err(|_| ContactWorldError::IndexLimit)?;
        }
        Ok(Self {
            shapes,
            grid: grid.build(),
            moving,
            grounded,
            switches: (0..groups).map(|_| AtomicBool::new(false)).collect(),
            groups: ranges.into(),
            epoch: AtomicU64::new(0),
        })
    }

    /// This world with groups of shapes the match switches on and off,
    /// after its own shapes in group order: group `n` is `groups[n]`, off
    /// at first (see the module notes).
    pub fn with_switched(self, groups: Vec<Vec<StaticShape>>) -> Result<Self, ContactWorldError> {
        let count = groups.len();
        let mut shapes = self.shapes;
        for (group, members) in groups.into_iter().enumerate() {
            shapes.extend(members.into_iter().map(|shape| StaticShape {
                switch: Some(group),
                ..shape
            }));
        }
        Self::build(shapes, count)
    }

    /// The ids of a switched group's shapes, in its order.
    pub fn group_shapes(&self, group: usize) -> Range<u32> {
        self.groups[group].clone()
    }

    /// Put moving shapes ([`StaticShape::moving`]) at new frames; whether
    /// any moved. Bodies take the new places at their next pair update.
    pub fn place(
        &self,
        moves: impl IntoIterator<Item = (u32, ContactFrame)>,
    ) -> Result<bool, ContactWorldError> {
        let mut moved = false;
        for (id, frame) in moves {
            let shape = self
                .shapes
                .get(id as usize)
                .ok_or(ContactWorldError::InvalidGeometry)?;
            let cell = shape
                .moving
                .as_ref()
                .ok_or(ContactWorldError::InvalidGeometry)?;
            if shape.frame() == Some(frame) {
                continue;
            }
            let placed = Placed::new(&shape.geometry, Some(frame))?;
            if let Some(ground) = &shape.ground {
                let index = Ground::index(&ground.local, Some(frame))?;
                *ground
                    .placed
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) = index;
            }
            *cell.write().unwrap_or_else(PoisonError::into_inner) = placed;
            moved = true;
        }
        if moved {
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }
        Ok(moved)
    }

    /// Turn a switched group on or off; whether that changed it.
    pub fn switch(&self, group: usize, on: bool) -> bool {
        let changed = self.switches[group].swap(on, Ordering::AcqRel) != on;
        if changed {
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Enable or disable one shape independently of its switched group;
    /// whether its individual enabled state changed. All shapes start enabled.
    /// A disabled shape keeps its id, geometry and current pose, and moving
    /// shapes can still be placed while disabled. Group switches do not
    /// overwrite this state.
    ///
    /// Returns [`ContactWorldError::InvalidGeometry`] for an unknown shape id.
    pub fn set_shape_enabled(&self, shape: u32, on: bool) -> Result<bool, ContactWorldError> {
        let shape = self
            .shapes
            .get(shape as usize)
            .ok_or(ContactWorldError::InvalidGeometry)?;
        let changed = shape.enabled.swap(on, Ordering::AcqRel) != on;
        if changed {
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }
        Ok(changed)
    }

    /// Whether a switched group is on.
    pub fn is_on(&self, group: usize) -> bool {
        self.switches[group].load(Ordering::Acquire)
    }

    /// Counts group and individual enable changes and moving-shape moves.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Whether both the shape and its optional switched group are enabled.
    ///
    /// # Panics
    /// Panics if `shape` is not an id in this world.
    pub fn shape_enabled(&self, shape: u32) -> bool {
        let shape = &self.shapes[shape as usize];
        shape.enabled.load(Ordering::Acquire) && shape.switch.is_none_or(|group| self.is_on(group))
    }

    /// The highest of its shapes' ground triangles ([`StaticShape::with_ground`],
    /// the server placeables' models, standing now) under `(x, z)` between
    /// `bottom` and `top`, as `TriangleIndex::ground` finds the map's, with
    /// the shape's id: the client's ground ray meets every shape of its
    /// physics world that stops the mover (refs `MapEntities.md`
    /// "RangeConsole").
    pub fn ground(
        &self,
        x: f64,
        z: f64,
        top: f64,
        bottom: f64,
        category: u16,
    ) -> Option<(GroundHit, u32)> {
        let mut best = None;
        let mut consider = |id| self.higher_ground(&mut best, id, (x, z), (top, bottom), category);
        if let Some(column) = columns([x, 0.0, z], [x, 0.0, z]) {
            self.grid.visit(column, &mut consider);
        }
        self.grounded.iter().copied().for_each(consider);
        best
    }

    /// [`Self::ground`] by asking every shape, for the tests of its lookup.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn ground_by_scan(
        &self,
        x: f64,
        z: f64,
        top: f64,
        bottom: f64,
        category: u16,
    ) -> Option<(GroundHit, u32)> {
        let mut best = None;
        for id in 0..self.shapes.len() as u32 {
            self.higher_ground(&mut best, id, (x, z), (top, bottom), category);
        }
        best
    }

    /// Takes shape `id`'s ground when it is higher than `best`; of equal
    /// heights, the first shape's.
    fn higher_ground(
        &self,
        best: &mut Option<(GroundHit, u32)>,
        id: u32,
        (x, z): (f64, f64),
        (top, bottom): (f64, f64),
        category: u16,
    ) {
        let shape = &self.shapes[id as usize];
        let Some(ground) = shape
            .ground
            .as_ref()
            .filter(|_| self.shape_enabled(id) && shape.filter.body & MOVER_BODIES != 0)
        else {
            return;
        };
        let index = Arc::clone(&ground.placed.read().unwrap_or_else(PoisonError::into_inner));
        let Some(hit) = index.ground(x, z, top, bottom, category) else {
            return;
        };
        if best.is_none_or(|(best, first)| hit.y > best.y || hit.y == best.y && id < first) {
            *best = Some((hit, id));
        }
    }

    /// Consume the movement cache and retain only the selected placement groups.
    pub fn from_movement_cache(
        cache: CollisionCache,
        identifiers: &BTreeSet<u64>,
    ) -> Result<Self, ContactWorldError> {
        cache.header.check_movement()?;
        Self::from_cache(cache, identifiers)
    }

    /// Consume the complete native ray geometry after checking its map and
    /// prop identity. Movement still selects only its owner's 8/16 masks;
    /// other native queries can select the categories the movement cache omits.
    pub fn from_full_ray_cache(
        cache: CollisionCache,
        identifiers: &BTreeSet<u64>,
        identity: RayCacheIdentity<'_>,
    ) -> Result<Self, ContactWorldError> {
        cache.header.check_ray(identity)?;
        Self::from_cache(cache, identifiers)
    }

    fn from_cache(
        cache: CollisionCache,
        identifiers: &BTreeSet<u64>,
    ) -> Result<Self, ContactWorldError> {
        let groups = cache.header.placement_groups(identifiers);
        let mut shapes = Vec::new();
        // `0x7FF78AA51DA0` makes the chunk's spheres, capsules, polytopes,
        // then meshes.
        for round in &cache.rounds {
            let geometry = scaled_solid(round, [1.0; 3]).expect("a chunk round is a solid");
            let properties = round.properties().expect("a round has solid words");
            shapes.push(native_shape(geometry, None, round.body(), properties)?);
        }
        for hull in cache.hulls {
            let properties = u32::from(hull.material) | u32::from(hull.surface_flags) << 16;
            let body = hull.body;
            let geometry = StaticGeometry::Hull(Arc::new(hull));
            shapes.push(native_shape(geometry, None, body, properties)?);
        }
        for mesh in cache.meshes {
            let body = mesh.body;
            let mesh = Arc::new(ContactMesh::new(mesh, [1.0; 3], u16::MAX)?);
            // A mesh hit keeps its triangle's words (`0x7FF789D22360`).
            shapes.push(native_shape(StaticGeometry::Mesh(mesh), None, body, 0)?);
        }
        // Move each model mesh into shared ownership once, before any scale
        // variants are constructed. No native query needs a second raw copy.
        let models: Vec<Vec<CachedShape>> = cache
            .models
            .into_iter()
            .map(|model| model.into_iter().map(CachedShape::from).collect())
            .collect();
        let mut scaled = HashMap::new();
        for placement in cache.placements {
            if !groups.contains(&placement.group) {
                continue;
            }
            let model = models
                .get(placement.model as usize)
                .ok_or(ContactWorldError::InvalidGeometry)?;
            let frame = ContactFrame {
                translation: placement.translation,
                rotation: placement.rotation,
            };
            for (slot, shape) in model.iter().enumerate() {
                let key = (placement.model, slot, placement.scale.map(f32::to_bits));
                let geometry = match scaled.entry(key) {
                    Entry::Occupied(found) => found.into_mut(),
                    Entry::Vacant(slot_entry) => {
                        slot_entry.insert(placed_geometry(shape, placement)?)
                    }
                };
                let (body, properties) = match shape {
                    CachedShape::Solid(shape) => (shape.body(), shape.properties()),
                    CachedShape::Mesh { mesh, .. } => (mesh.body, None),
                };
                shapes.push(native_shape(
                    geometry.clone(),
                    Some(frame),
                    body,
                    properties.unwrap_or(0),
                )?);
            }
        }
        Self::new(shapes)
    }

    pub fn shapes(&self) -> &[StaticShape] {
        &self.shapes
    }

    /// Find shapes whose fat bounds overlap the box, in proxy order.
    pub fn query(&self, bounds: ContactBounds) -> Vec<u32> {
        self.query_precise(bounds.low.map(f64::from), bounds.high.map(f64::from))
    }

    /// Native scene candidates, in this world's scene order: the cache's
    /// proxies in cache order (the chunk's spheres, capsules, polytopes,
    /// meshes, then the props by placement), then the switched groups in
    /// group order, each in its model's authored part order. The client's
    /// broadphase order is its live dynamic trees' (`0x7FF789D04880` ->
    /// `0x7FF789CD63F0` insertion), which the assets do not hold; it decides
    /// only equal-fraction winners between proxies. Admission is
    /// `0x7FF789D077A0` ([`SceneFilter::admits`]).
    pub fn scene_candidates(
        &self,
        low: [f64; 3],
        high: [f64; 3],
        filter: SceneFilter,
    ) -> impl Iterator<Item = u32> {
        let mut found = self.query_candidates(low, high);
        found.retain(|&id| filter.admits(self.shapes[id as usize].filter));
        found.sort_unstable_by_key(|&id| {
            let shape = &self.shapes[id as usize];
            match shape.switch {
                None => (0, id, 0, id),
                Some(group) => (1, group as u32, shape.scene_order.unwrap_or(id), id),
            }
        });
        found.into_iter()
    }

    fn query_precise(&self, low: [f64; 3], high: [f64; 3]) -> Vec<u32> {
        let mut found = self.query_candidates(low, high);
        found.sort_unstable();
        found
    }

    fn query_candidates(&self, low: [f64; 3], high: [f64; 3]) -> Vec<u32> {
        if !valid_box(low, high) {
            return Vec::new();
        }
        let Some(range) = columns(low, high) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut seen = FastSet::default();
        self.grid.visit(range.expanded(1), |id| {
            let shape = &self.shapes[id as usize];
            if self.shape_enabled(id)
                && shape
                    .placed
                    .fat
                    .is_some_and(|bounds| overlaps(low, high, bounds))
                && seen.insert(id)
            {
                found.push(id);
            }
        });
        for &id in &self.moving {
            let shape = &self.shapes[id as usize];
            if self.shape_enabled(id)
                && shape
                    .fat_bounds()
                    .is_some_and(|bounds| overlaps(low, high, bounds))
            {
                found.push(id);
            }
        }
        found
    }

    /// Sweep the probe through all applicable static shapes, in proxy order.
    pub fn scene_sweep(&self, probe: MeshProbe<'_>) -> Result<Option<WorldHit>, PointSetSize> {
        if probe.points.is_empty() || probe.points.len() > usize::from(u8::MAX) {
            return Err(PointSetSize);
        }
        let translation = sub(probe.end, probe.start);
        let extent = probe
            .points
            .iter()
            .flatten()
            .map(|lane| lane.abs())
            .fold(0.0, f32::max);
        let reach = (f64::from(extent) + f64::from(probe.radius)) + SWEEP_REACH;
        let low = std::array::from_fn(|k| f64::from(probe.start[k].min(probe.end[k])) - reach);
        let high = std::array::from_fn(|k| f64::from(probe.start[k].max(probe.end[k])) + reach);
        let b = CastShape {
            points: probe.points,
            radius: maxps(SKIN, probe.radius),
            frame: Some(
                ContactFrame {
                    translation: probe.start,
                    ..ContactFrame::IDENTITY
                }
                .into(),
            ),
        };
        let mut nearest = None;
        let mut max_fraction = 1.0;
        for id in self.query_precise(low, high) {
            let shape = &self.shapes[id as usize];
            if !SceneFilter::mover(probe.category).admits(shape.filter) {
                continue;
            }
            let placed = shape.placed();
            let options = CastOptions {
                translation,
                max_fraction,
                hit_touching: false,
                shrink: false,
            };
            let cast = |points, radius| {
                shape_cast(
                    CastShape {
                        points,
                        radius,
                        frame: placed.matrix,
                    },
                    b,
                    options,
                )
            };
            let result = match &shape.geometry {
                StaticGeometry::Mesh(mesh) => mesh_sweep(
                    mesh,
                    placed.frame.unwrap_or(ContactFrame::IDENTITY),
                    probe,
                    max_fraction,
                )?
                .map(|hit| (hit.hit, Some(hit.triangle))),
                StaticGeometry::Hull(hull) => cast(&hull.vertices, SKIN)?.map(|hit| (hit, None)),
                StaticGeometry::Round {
                    shape: RoundShape::Capsule(capsule),
                    ..
                } => cast(&[capsule.a, capsule.b], capsule.radius)?.map(|hit| (hit, None)),
                StaticGeometry::Round {
                    shape: RoundShape::Sphere(sphere),
                    ..
                } => cast(&[sphere.center], sphere.radius)?.map(|hit| (hit, None)),
            };
            if let Some((hit, triangle)) = result {
                max_fraction = hit.fraction;
                nearest = Some(WorldHit {
                    hit,
                    shape: id,
                    triangle,
                });
            }
        }
        Ok(nearest)
    }

    /// Native scene-query primitive dispatch (`D05490`), including its
    /// analytic ray branches (`CECE40`, `CE9A00`, a mesh's own BVH walk
    /// `CF3B20`) and round-shape casts (`CEC7F0`, `CEBEB0`). Unlike
    /// `scene_sweep`, a zero-radius ray is tested at its exact location, not
    /// expanded by a contact skin. Every proxy is offered the best fraction
    /// so far, and an accepted hit replaces the closest, so a later proxy at
    /// an equal fraction wins where its kernel admits equality (CECE40's
    /// inclusive bound).
    pub fn scene_cast(&self, query: SceneCast) -> Result<Option<SceneCastHit>, PointSetSize> {
        self.scene_query(query, |_| true)
    }

    /// [`Self::scene_cast`] with the owner admission `0x7FF78AA60950` asks
    /// of a proxy's owning entity (its include/exclude words and ignore
    /// lists): `admit` answers it for a shape id; ownerless baked geometry
    /// is the caller's to admit.
    pub fn scene_query(
        &self,
        query: SceneCast,
        mut admit: impl FnMut(u32) -> bool,
    ) -> Result<Option<SceneCastHit>, PointSetSize> {
        let reach = f64::from(query.radius) + SWEEP_REACH;
        let low = std::array::from_fn(|k| f64::from(minps(query.start[k], query.end[k])) - reach);
        let high = std::array::from_fn(|k| f64::from(maxps(query.start[k], query.end[k])) + reach);
        let mut nearest = None;
        let mut max_fraction = 1.0;
        for id in self.scene_candidates(low, high, query.filter) {
            let shape = &self.shapes[id as usize];
            let Some((hit, triangle)) =
                cast::cast_shape(&shape.geometry, shape.placed().frame, query, max_fraction)?
            else {
                continue;
            };
            if !admit(id) {
                continue;
            }
            let properties = match (&shape.geometry, triangle) {
                (StaticGeometry::Mesh(mesh), Some(triangle)) => mesh
                    .properties(triangle)
                    .expect("mesh cast returned a valid triangle"),
                _ => shape.properties,
            };
            max_fraction = hit.fraction;
            nearest = Some(SceneCastHit {
                point: hit.point,
                normal: hit.normal,
                fraction: hit.fraction,
                properties,
                shape: id,
                triangle,
            });
        }
        Ok(nearest)
    }

    /// B61660: a fixed three-support-point convex scene query, with a
    /// genuinely zero authored radius. This is not the legacy movement
    /// sweep: only CDBA70's own proxy margins apply. Do not expand this
    /// triangle into a capsule or add the mover's skin to its support set.
    /// Its scene-admission flags are0x1001, not the sphere wrapper's0x1081.
    pub fn scene_triangle_cast(
        &self,
        points: &[Vec3; 3],
        start: Vec3,
        end: Vec3,
        filter: SceneFilter,
    ) -> Result<Option<SceneCastHit>, PointSetSize> {
        use crate::contact::gjk::sweep::{mesh_sweep_with_initial, scene_shape_cast};
        let extent = points.iter().flatten().map(|v| v.abs()).fold(0.0, f32::max);
        let reach = f64::from(extent) + SWEEP_REACH;
        let low = std::array::from_fn(|k| f64::from(minps(start[k], end[k])) - reach);
        let high = std::array::from_fn(|k| f64::from(maxps(start[k], end[k])) + reach);
        let probe = CastShape {
            points,
            radius: 0.0,
            frame: Some(
                ContactFrame {
                    translation: start,
                    ..ContactFrame::IDENTITY
                }
                .into(),
            ),
        };
        let mut nearest = None;
        let mut limit = 1.0;
        for id in self.scene_candidates(low, high, filter) {
            let shape = &self.shapes[id as usize];
            let placed = shape.placed();
            let options = CastOptions {
                translation: sub(end, start),
                max_fraction: limit,
                hit_touching: false,
                shrink: false,
            };
            let cast = |vertices, radius| {
                scene_shape_cast(
                    CastShape {
                        points: vertices,
                        radius,
                        frame: placed.matrix,
                    },
                    probe,
                    options,
                )
            };
            let result = match &shape.geometry {
                StaticGeometry::Mesh(mesh) => mesh_sweep_with_initial(
                    mesh,
                    placed.frame.unwrap_or(ContactFrame::IDENTITY),
                    MeshProbe {
                        points,
                        radius: 0.0,
                        start,
                        end,
                        category: filter.mask,
                    },
                    limit,
                    false,
                )?
                .map(|hit| (hit.hit, Some(hit.triangle))),
                StaticGeometry::Hull(hull) => cast(&hull.vertices, SKIN)?.map(|hit| (hit, None)),
                StaticGeometry::Round {
                    shape: RoundShape::Capsule(capsule),
                    ..
                } => cast(&[capsule.a, capsule.b], capsule.radius)?.map(|hit| (hit, None)),
                StaticGeometry::Round {
                    shape: RoundShape::Sphere(sphere),
                    ..
                } => cast(&[sphere.center], sphere.radius)?.map(|hit| (hit, None)),
            };
            if let Some((hit, triangle)) = result {
                let properties = match (&shape.geometry, triangle) {
                    (StaticGeometry::Mesh(mesh), Some(triangle)) => mesh
                        .properties(triangle)
                        .expect("mesh cast returned a valid triangle"),
                    _ => shape.properties,
                };
                limit = hit.fraction;
                nearest = Some(SceneCastHit {
                    point: hit.point,
                    normal: hit.normal,
                    fraction: hit.fraction,
                    properties,
                    shape: id,
                    triangle,
                });
            }
        }
        Ok(nearest)
    }

    /// The frame of the platform a shape belongs to as it stands now: the
    /// shape's frame after its node's place ([`Platform::node_place`]).
    pub fn platform_frame(&self, shape: u32) -> Option<ContactFrame> {
        let shape = self.shapes.get(shape as usize)?;
        let platform = shape.platform?;
        let frame = shape.frame().unwrap_or(ContactFrame::IDENTITY);
        Some(compose(frame, platform.node_place))
    }

    /// The standing shape of a platform (`entity`, `node`), if any.
    pub fn platform_shape(&self, entity: u32, node: u32) -> Option<u32> {
        (0..self.shapes.len() as u32).find(|&id| {
            self.shape_enabled(id)
                && self.shapes[id as usize]
                    .platform
                    .is_some_and(|platform| platform.entity == entity && platform.node == node)
        })
    }
}

/// `outer` after `inner`: `inner`'s place carried by `outer`.
pub fn compose(outer: ContactFrame, inner: ContactFrame) -> ContactFrame {
    let [ax, ay, az, aw] = outer.rotation;
    let [bx, by, bz, bw] = inner.rotation;
    ContactFrame {
        translation: outer.place(inner.translation),
        rotation: [
            aw * bx + ax * bw + ay * bz - az * by,
            aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw,
            aw * bw - ax * bx - ay * by - az * bz,
        ],
    }
}

enum CachedShape {
    Solid(Shape),
    Mesh { mask: u16, mesh: Arc<Mesh> },
}

impl From<Shape> for CachedShape {
    fn from(shape: Shape) -> Self {
        match shape {
            Shape::Mesh { mask, mesh } => Self::Mesh {
                mask,
                mesh: Arc::new(mesh),
            },
            solid => Self::Solid(solid),
        }
    }
}

/// A cached shape with its native body category and property dword; its
/// admission mask is its geometry's ([`StaticGeometry::admission`]) and its
/// signed group the default 0 (refs `QueryWorldNative.md`).
fn native_shape(
    geometry: StaticGeometry,
    frame: Option<ContactFrame>,
    body: u16,
    properties: u32,
) -> Result<StaticShape, ContactWorldError> {
    Ok(StaticShape::new(geometry, frame, 0)?
        .with_body_category(body)
        .with_properties(properties))
}

fn placed_geometry(
    shape: &CachedShape,
    placement: Placement,
) -> Result<StaticGeometry, ContactWorldError> {
    match shape {
        CachedShape::Mesh { mask, mesh } => Ok(StaticGeometry::Mesh(Arc::new(ContactMesh::new(
            Arc::clone(mesh),
            placement.scale,
            *mask,
        )?))),
        CachedShape::Solid(shape) => {
            Ok(scaled_solid(shape, placement.scale).expect("only solid shapes remain"))
        }
    }
}

/// A model's polytope, capsule or sphere scaled as the movement cache
/// scales a placed prop's ([`ContactWorld::from_movement_cache`]), for a
/// [`StaticShape`] in the prop's frame; `None` for a mesh (a
/// [`ContactMesh`] scales it).
pub fn scaled_solid(shape: &Shape, scale: [f32; 3]) -> Option<StaticGeometry> {
    match shape {
        Shape::Mesh { .. } => None,
        Shape::Hull(hull) => {
            let mut hull = hull.clone();
            if scale != [1.0; 3] {
                hull.centroid = mul(hull.centroid, scale);
                for vertex in &mut hull.vertices {
                    *vertex = mul(*vertex, scale);
                }
                for plane in &mut hull.planes {
                    plane[3] *= scale[0];
                }
            }
            Some(StaticGeometry::Hull(Arc::new(hull)))
        }
        Shape::Capsule { .. } | Shape::Sphere { .. } => {
            let placement = Placement {
                model: 0,
                group: 0,
                translation: [0.0; 3],
                scale,
                rotation: [0.0, 0.0, 0.0, 1.0],
            };
            let obstacle = RoundObstacle::from_placement(shape, placement)?;
            Some(StaticGeometry::Round {
                shape: obstacle.shape,
                mask: obstacle.mask,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::cache::{BvhNode, Triangle};
    use crate::contact::round::{Capsule, Sphere};
    use serde_json::json;

    const DISC: [Vec3; 5] = [
        [0.4, 0.015, 0.0],
        [0.0, 0.015, 0.4],
        [-0.4, 0.015, 0.0],
        [0.0, 0.015, -0.4],
        [0.0; 3],
    ];

    fn cube() -> Hull {
        Hull {
            body: 1,
            material: 0,
            mask: 1,
            surface_flags: 0,
            centroid: [-2.0, 0.6, 0.0],
            vertices: vec![
                [-2.3, 0.4, -0.3],
                [-2.3, 0.4, 0.3],
                [-2.3, 0.8, -0.3],
                [-2.3, 0.8, 0.3],
                [-1.7, 0.4, -0.3],
                [-1.7, 0.4, 0.3],
                [-1.7, 0.8, -0.3],
                [-1.7, 0.8, 0.3],
            ],
            planes: vec![],
            faces: vec![],
            half_edges: vec![],
        }
    }

    fn sphere(center: Vec3, radius: f32, mask: u16) -> StaticGeometry {
        StaticGeometry::Round {
            shape: RoundShape::Sphere(Sphere { center, radius }),
            mask,
        }
    }

    #[test]
    fn scene_cast_dispatches_round_and_hull_shapes_and_preserves_first_tie() {
        let geometry = [
            sphere([0.0, 1.0, 0.0], 0.4, 1),
            sphere([0.0, 1.0, 0.0], 0.4, 1),
            StaticGeometry::Round {
                shape: RoundShape::Capsule(Capsule {
                    a: [2.0, 0.5, 0.0],
                    b: [2.0, 1.0, 0.0],
                    radius: 0.3,
                }),
                mask: 2,
            },
            StaticGeometry::Hull(Arc::new(cube())),
        ];
        let world = ContactWorld::new(
            geometry
                .into_iter()
                .map(|geometry| StaticShape::new(geometry, None, 0).unwrap())
                .collect(),
        )
        .unwrap();
        let sweep = |x, category| {
            world
                .scene_sweep(MeshProbe {
                    points: &DISC,
                    radius: 0.015,
                    start: [x, 2.0, 0.0],
                    end: [x, -1.0, 0.0],
                    category,
                })
                .unwrap()
        };
        for (x, category, shape, expected) in [
            (
                0.0,
                1,
                0,
                [0x3e4b_17e5, 0, 0x3fb3_3333, 0, 0, 0x3f80_0000, 0],
            ),
            (
                2.0,
                2,
                2,
                [0x3e6d_3a06, 0x4000_0000, 0x3fa6_6666, 0, 0, 0x3f80_0000, 0],
            ),
            (
                -2.0,
                1,
                3,
                [
                    0x3eca_3d71,
                    0xc000_0000,
                    0x3f4f_5c28,
                    0,
                    0,
                    0x3f7f_ffff,
                    0x8000_0000,
                ],
            ),
        ] {
            let result = sweep(x, category).unwrap();
            assert_eq!((result.shape, result.triangle), (shape, None));
            assert_eq!(result.hit.fraction.to_bits(), expected[0]);
            assert_eq!(result.hit.point.map(f32::to_bits), expected[1..4]);
            assert_eq!(result.hit.normal.map(f32::to_bits), expected[4..7]);
        }
        assert!(sweep(0.0, 2).is_none());
    }

    #[test]
    fn scene_point_cast_keeps_zero_radius_faces_and_native_upper_flags() {
        let mesh = Mesh {
            vertices: vec![[-1.0, -1.0, 2.0], [-1.0, 1.0, 2.0], [1.0, -1.0, 2.0]],
            triangles: vec![Triangle {
                corners: [0, 1, 2],
                wings: [-1; 3],
                mask: 0x1081,
                surface: 0x0001,
                material: 0x0002,
            }],
            nodes: Vec::new(),
            body: 1,
        };
        let mesh = ContactMesh::new(mesh, [1.0; 3], 0x1081).unwrap();
        let world = ContactWorld::new(vec![
            StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None, 0).unwrap(),
        ])
        .unwrap();
        let ray = SceneCast {
            start: [0.0; 3],
            end: [0.0, 0.0, 4.0],
            radius: 0.0,
            filter: SceneFilter::mover(0x1081),
            hit_initial_overlap: false,
        };
        for radius in [0.0, 0.004, 0.005] {
            let hit = world
                .scene_cast(SceneCast { radius, ..ray })
                .unwrap()
                .unwrap();
            assert_eq!(hit.point, [0.0, 0.0, 2.0]);
            let seed = lucy_simd::reciprocal_sqrt_estimate(16.0);
            let gain = (0.5 - (seed * seed) * 8.0) * seed + seed;
            assert_eq!(hit.normal, [0.0, 0.0, -4.0 * gain]);
            assert_eq!(hit.fraction, 0.5);
            assert_eq!((hit.surface_flags(), hit.properties), (1, 0x0001_0002));
            assert_eq!((hit.shape, hit.triangle), (0, Some(0)));
        }
        let sphere_hit = world
            .scene_cast(SceneCast {
                radius: 0.25,
                ..ray
            })
            .unwrap()
            .unwrap();
        assert_eq!(sphere_hit.fraction, 0.4375);
        // The ray meets the edge between (-1,1,2) and (1,-1,2).
        // CD9A70's edge weights are 4 * refine_rcp(8), whose sum
        // need not be exactly one. CDBA70 then returns that weighted
        // witness plus normal * SKIN, rather than the ideal 2 - 0.01.
        let seed = lucy_simd::reciprocal_estimate(8.0);
        let inverse = (2.0 - seed * 8.0) * seed;
        let weight = 4.0 * inverse;
        let witness = (2.0 * weight) + (2.0 * weight);
        // The edge search is (0,0,-4), normalized by RSQRTPS/Newton.
        let seed = lucy_simd::reciprocal_sqrt_estimate(16.0);
        let gain = (0.5 - (seed * seed) * 8.0) * seed + seed;
        let normal = -4.0 * gain;
        assert_eq!(sphere_hit.point, [0.0, 0.0, witness + normal * SKIN]);
        assert_eq!(sphere_hit.properties, 0x0001_0002);
        assert!(
            world
                .scene_cast(SceneCast {
                    filter: SceneFilter::mover(0x2),
                    ..ray
                })
                .unwrap()
                .is_none()
        );
        assert!(
            world
                .scene_cast(SceneCast {
                    start: ray.end,
                    end: ray.start,
                    ..ray
                })
                .unwrap()
                .is_none()
        );
        let solid = ContactWorld::new(vec![
            StaticShape::new(sphere([0.0, 0.0, 2.0], 0.5, 0x2), None, 0)
                .unwrap()
                .with_properties(0x8123_0042),
        ])
        .unwrap();
        let hit = solid
            .scene_cast(SceneCast {
                filter: SceneFilter::mover(0x2),
                ..ray
            })
            .unwrap()
            .unwrap();
        assert_eq!(hit.point, [0.0, 0.0, 1.5]);
        assert_eq!(hit.properties, 0x8123_0042);
        // A sensor body is outside the mover's bodies (`0x7FF789D077A0`).
        let sensor = ContactWorld::new(vec![
            StaticShape::new(sphere([0.0, 0.0, 2.0], 0.5, 0x2), None, 0)
                .unwrap()
                .with_body_category(0x800),
        ])
        .unwrap();
        let ray = SceneCast {
            filter: SceneFilter::mover(0x2),
            ..ray
        };
        assert_eq!(sensor.scene_cast(ray).unwrap(), None);
        let sensors = SceneFilter {
            bodies: 0x800,
            ..ray.filter
        };
        let hit = sensor
            .scene_cast(SceneCast {
                filter: sensors,
                ..ray
            })
            .unwrap()
            .unwrap();
        assert_eq!(hit.point, [0.0, 0.0, 1.5]);
    }

    /// Blink's clearance cast (`0x7FF789B61660`) asks for category 0x40 on
    /// bodies 0x1001: it passes the 0x80 model parts and 0x400 bodies the
    /// sphere casts' 0x1081 or the mover would meet.
    #[test]
    fn a_triangle_cast_meets_only_the_bodies_and_masks_its_filter_admits() {
        let points = [[-0.1, -0.1, 0.0], [0.1, -0.1, 0.0], [0.0, 0.1, 0.0]];
        for (body, mask, met) in [
            (0x1, 0x40, true),
            (0x1000, 0x40, true),
            (0x80, 0x40, false),
            (0x400, 0x40, false),
            (0x1, 0x10, false),
        ] {
            let shape = StaticShape::new(sphere([0.0, 0.0, 2.0], 0.5, 0x40), None, 0)
                .unwrap()
                .with_body_category(body);
            let world = ContactWorld::new(vec![shape]).unwrap();
            let filter = SceneFilter {
                mask,
                bodies: 0x1001,
                group: 0,
                skip_mask: false,
            };
            let hit = world
                .scene_triangle_cast(&points, [0.0; 3], [0.0, 0.0, 4.0], filter)
                .unwrap();
            assert_eq!(hit.is_some(), met, "body {body:#x}, mask {mask:#x}");
        }
    }

    #[test]
    fn broadphase_keeps_oversized_proxies_and_signed_zero_overlap_rule() {
        let world = ContactWorld::new(vec![
            StaticShape::new(sphere([0.0; 3], 150.0, 1), None, 0).unwrap(),
            StaticShape::new(sphere([100.0, 0.0, 0.0], 0.2, 1), None, 0).unwrap(),
        ])
        .unwrap();
        let q = ContactBounds {
            low: [99.0, -1.0, -1.0],
            high: [101.0, 1.0, 1.0],
        };
        assert_eq!(world.query(q), [0, 1]);
        assert_eq!(
            world.query(ContactBounds {
                low: [-180.0; 3],
                high: [180.0; 3]
            }),
            [0, 1]
        );
        assert!(
            world
                .query(ContactBounds {
                    low: [200.0; 3],
                    high: [201.0; 3]
                })
                .is_empty()
        );
        let zero = ContactBounds {
            low: [-1.0; 3],
            high: [-0.0, 1.0, 1.0],
        };
        assert!(!overlaps([0.0; 3], [1.0; 3], zero));
        assert!(overlaps([-0.0, 0.0, 0.0], [1.0; 3], zero));
    }

    #[test]
    fn a_moving_shape_is_found_where_it_was_last_placed() {
        use crate::contact::{body::CharacterBody, cache::CapsulePose};
        let world = ContactWorld::new(vec![
            StaticShape::new(sphere([0.0; 3], 0.5, 1), None, 0).unwrap(),
        ])
        .unwrap()
        .with_switched(vec![vec![
            StaticShape::new(sphere([0.0; 3], 0.5, 1), Some(ContactFrame::IDENTITY), 0)
                .unwrap()
                .moving(),
            StaticShape::new(sphere([0.0; 3], 0.5, 1), None, 0).unwrap(),
        ]])
        .unwrap();
        world.switch(0, true);
        let at = |x: f32| ContactBounds {
            low: [x - 0.1, -0.1, -0.1],
            high: [x + 0.1, 0.1, 0.1],
        };
        // All query families share eligibility, including the selector's
        // native sweep and overlap (which take their own category callback).
        let assert_at = |x, expected: &[u32]| {
            assert_eq!(world.query(at(x)), expected);
            let start = [x, 2.0, 0.0];
            let end = [x, -2.0, 0.0];
            let first = expected.first().copied();
            assert_eq!(
                world
                    .scene_sweep(MeshProbe {
                        points: &DISC,
                        radius: 0.015,
                        start,
                        end,
                        category: 1,
                    })
                    .unwrap()
                    .map(|hit| hit.shape),
                first
            );
            for radius in [0.0, 0.1] {
                assert_eq!(
                    world
                        .scene_cast(SceneCast {
                            start,
                            end,
                            radius,
                            filter: SceneFilter::mover(1),
                            hit_initial_overlap: false,
                        })
                        .unwrap()
                        .map(|hit| hit.shape),
                    first
                );
            }
            assert_eq!(
                world
                    .placement_sweep(start, end, 0.1, |_| 1)
                    .unwrap()
                    .map(|hit| hit.shape),
                first
            );
            assert_eq!(
                world.placement_overlap(start, end, 0.1, |_| 1).unwrap(),
                first
            );
        };
        assert_eq!(world.group_shapes(0), 1..3);
        assert_at(0.0, &[0, 1, 2]);
        assert!((0..3).all(|id| world.shape_enabled(id)));
        let epoch = world.epoch();
        assert!(matches!(
            world.set_shape_enabled(3, false),
            Err(ContactWorldError::InvalidGeometry)
        ));
        assert_eq!(world.epoch(), epoch);
        // Static and moving shapes can each be removed, leaving siblings.
        assert!(world.set_shape_enabled(0, false).unwrap());
        assert!(world.set_shape_enabled(1, false).unwrap());
        assert_at(0.0, &[2]);
        assert!(!world.shape_enabled(0) && !world.shape_enabled(1));
        assert!(world.shape_enabled(2));
        assert_eq!(world.epoch(), epoch + 2);
        assert!(!world.set_shape_enabled(1, false).unwrap());
        assert_eq!(world.epoch(), epoch + 2);
        let epoch = world.epoch();
        let frame = ContactFrame {
            translation: [30.0, 0.0, 0.0],
            ..ContactFrame::IDENTITY
        };
        assert!(world.place([(1, frame)]).unwrap());
        assert_eq!(world.epoch(), epoch + 1);
        assert_eq!(world.shapes()[1].frame(), Some(frame));
        assert_eq!(world.shapes()[1].geometry().mask(), 1);
        assert_at(0.0, &[2]);
        assert_at(30.0, &[]);
        // The same place again moves nothing; a fixed shape can't be moved.
        assert!(!world.place([(1, frame)]).unwrap());
        assert_eq!(world.epoch(), epoch + 1);
        assert!(world.place([(0, frame)]).is_err());
        // A group cycle cannot resurrect explicitly disabled members.
        assert!(world.switch(0, false));
        assert_at(0.0, &[]);
        assert!(!world.shape_enabled(2));
        assert!(world.switch(0, true));
        assert_at(0.0, &[2]);
        assert_at(30.0, &[]);
        // Individual re-enable also cannot override a disabled group.
        assert!(world.switch(0, false));
        assert!(world.set_shape_enabled(1, true).unwrap());
        assert_at(30.0, &[]);
        assert!(!world.shape_enabled(1));
        assert!(world.switch(0, true));
        assert_at(30.0, &[1]);
        assert_at(0.0, &[2]);
        assert!(world.set_shape_enabled(0, true).unwrap());
        assert_at(0.0, &[0, 2]);

        // A body already stopped against a moving shape must discard its
        // blocking cached pair at the next pair update.
        let world = Arc::new(world);
        let mut body = CharacterBody::new(
            Arc::clone(&world),
            CapsulePose {
                position: [28.0, -0.5, 0.0],
                radius: 0.2,
                top: 0.5,
            },
            1,
        );
        let stopped = body.move_fixed([4.0, 0.0, 0.0], 20).unwrap()[0];
        assert!(stopped > 28.0 && stopped < 30.0, "stopped at {stopped}");
        assert!(world.set_shape_enabled(1, false).unwrap());
        assert!(body.move_fixed([0.5, 0.0, 0.0], 20).unwrap()[0] > stopped + 0.4);
    }

    #[test]
    fn a_placed_shapes_ground_is_a_props_while_it_stands_where_it_stands() {
        use crate::collision::scene::{CollisionScene, probe_triangles};

        let mesh = Mesh {
            vertices: vec![[0.0, 0.5, 0.0], [0.0, 0.5, 2.0], [2.0, 1.0, 0.0]],
            triangles: vec![Triangle {
                corners: [0, 1, 2],
                wings: [-1; 3],
                mask: 0x18,
                surface: 0,
                material: 0,
            }],
            nodes: Vec::new(),
            body: 1,
        };
        let shape = Shape::Mesh {
            mesh: mesh.clone(),
            mask: 0x18,
        };
        let scale = [1.25, 0.75, 1.5];
        let frame = ContactFrame {
            translation: [5.0, 1.0, 3.0],
            rotation: [0.0, 0.382_683_43, 0.0, 0.923_879_5],
        };
        let shape_at = |frame: ContactFrame| {
            let geometry = StaticGeometry::Mesh(Arc::new(
                ContactMesh::new(Arc::new(mesh.clone()), scale, 0x18).unwrap(),
            ));
            StaticShape::new(geometry, Some(frame), 0)
                .unwrap()
                .with_ground(probe_triangles(&shape, scale).unwrap())
                .unwrap()
        };
        let world = ContactWorld::new(Vec::new())
            .unwrap()
            .with_switched(vec![vec![shape_at(frame)], vec![shape_at(frame).moving()]])
            .unwrap();
        // The same prop in a movement cache's view.
        let prop = CollisionScene::placed_model(
            std::slice::from_ref(&shape),
            Placement {
                model: 0,
                group: 0,
                translation: frame.translation,
                scale,
                rotation: frame.rotation,
            },
        )
        .unwrap();
        let corners = prop.triangles().triangles().next().unwrap().vertices;
        let [x, z] = [0, 2].map(|k| corners.iter().map(|corner| corner[k]).sum::<f64>() / 3.0);
        let hit = prop.triangles().ground(x, z, 5.0, -5.0, 0x08).unwrap();
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), None, "both off");
        world.switch(0, true);
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), Some((hit, 0)));
        assert_eq!(
            world.ground(x, z, 5.0, -5.0, 0x01),
            None,
            "another category"
        );
        // The moving one, moved 10 m along x, on alone.
        world.switch(0, false);
        world.switch(1, true);
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), Some((hit, 1)));
        assert!(world.set_shape_enabled(0, false).unwrap());
        world.switch(0, true);
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), Some((hit, 1)));
        world.switch(1, false);
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), None);
        world.switch(0, false);
        world.switch(0, true);
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), None);
        assert!(world.set_shape_enabled(0, true).unwrap());
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), Some((hit, 0)));
        world.switch(0, false);
        world.switch(1, true);
        assert!(world.set_shape_enabled(1, false).unwrap());
        let moved = ContactFrame {
            translation: [15.0, 1.0, 3.0],
            ..frame
        };
        assert!(world.place([(1, moved)]).unwrap());
        assert_eq!(world.ground(x, z, 5.0, -5.0, 0x08), None);
        let moved_prop = CollisionScene::placed_model(
            &[shape],
            Placement {
                model: 0,
                group: 0,
                translation: moved.translation,
                scale,
                rotation: moved.rotation,
            },
        )
        .unwrap();
        let hit = moved_prop
            .triangles()
            .ground(x + 10.0, z, 5.0, -5.0, 0x08)
            .unwrap();
        assert_eq!(world.ground(x + 10.0, z, 5.0, -5.0, 0x08), None);
        assert!(world.set_shape_enabled(1, true).unwrap());
        assert_eq!(world.ground(x + 10.0, z, 5.0, -5.0, 0x08), Some((hit, 1)));
    }

    #[test]
    fn movement_cache_keeps_shape_order_groups_and_model_scale_reuse() {
        let mesh = Mesh {
            vertices: vec![[0.0; 3], [0.0, 0.0, 2.0], [2.0, 0.0, 0.0]],
            triangles: vec![Triangle {
                corners: [0, 1, 2],
                wings: [-1; 3],
                mask: 1,
                surface: 0,
                material: 0,
            }],
            nodes: Vec::new(),
            body: 1,
        };
        let placement = |group, x| Placement {
            model: 0,
            group,
            translation: [x, 0.0, 0.0],
            scale: [1.25, 0.75, 1.5],
            rotation: ContactFrame::IDENTITY.rotation,
        };
        let cache = CollisionCache {
            header: serde_json::from_value(json!({
                "meshes": [[3, 1, 0]], "hulls": 1, "spheres": 0, "capsules": 0,
                "models": 1, "placements": 2,
                "identifiers": ["AB"],
            }))
            .unwrap(),
            meshes: vec![mesh.clone()],
            hulls: vec![cube()],
            rounds: vec![],
            models: vec![vec![Shape::Mesh { mesh, mask: 1 }]],
            placements: vec![placement(0, 5.0), placement(1, 10.0)],
        };
        let core = ContactWorld::from_movement_cache(cache.clone(), &BTreeSet::new()).unwrap();
        let mode = ContactWorld::from_movement_cache(cache, &BTreeSet::from([0xab])).unwrap();
        assert_eq!((core.shapes().len(), mode.shapes().len()), (3, 4));
        let [hull, map, prop_a, prop_b] = mode.shapes() else {
            panic!("expected all four shapes");
        };
        assert!(matches!(hull.geometry(), StaticGeometry::Hull(_)));
        assert!(matches!(map.geometry(), StaticGeometry::Mesh(_)));
        assert!(hull.frame().is_none() && map.frame().is_none());
        let (StaticGeometry::Mesh(a), StaticGeometry::Mesh(b)) =
            (prop_a.geometry(), prop_b.geometry())
        else {
            panic!("expected both mesh props");
        };
        assert!(Arc::ptr_eq(a, b));
        assert_eq!(prop_b.frame().unwrap().translation, [10.0, 0.0, 0.0]);
    }

    #[test]
    fn full_ray_cache_validates_identity_and_builds_the_native_scene_world() {
        let map = 0x0800_0000_0000_0688;
        let identity = RayCacheIdentity {
            map_guid: map,
            collision_ckey: "native-chunk",
            placement_ckey: None,
            prop_records_sha256: None,
        };
        let mesh = Mesh {
            vertices: vec![
                [-1.0, -1.0, 2.0],
                [-1.0, 1.0, 2.0],
                [1.0, -1.0, 2.0],
                [1.0, 1.0, 2.0],
            ],
            triangles: vec![
                Triangle {
                    corners: [0, 1, 2],
                    wings: [-1, 3, -1],
                    mask: 0x40,
                    surface: 0x6021,
                    material: 0x0003,
                },
                Triangle {
                    corners: [2, 1, 3],
                    wings: [0, -1, -1],
                    mask: 0x18,
                    surface: 0x8000,
                    material: 0x0004,
                },
            ],
            nodes: vec![
                // The root splits on x; its first child (the next node) holds
                // triangle 0, its second (two nodes on) triangle 1.
                BvhNode {
                    low: [-1.0, -1.0, 2.0],
                    high: [1.0, 1.0, 2.0],
                    index: 2,
                    mask: 0x58,
                    axis: 0,
                    count: 0,
                },
                BvhNode {
                    low: [-1.0, -1.0, 2.0],
                    high: [1.0, 1.0, 2.0],
                    index: 0,
                    mask: 0x40,
                    axis: 0,
                    count: 1,
                },
                BvhNode {
                    low: [-1.0, -1.0, 2.0],
                    high: [1.0, 1.0, 2.0],
                    index: 1,
                    mask: 0x18,
                    axis: 0,
                    count: 1,
                },
            ],
            body: 1,
        };
        let cache = CollisionCache {
            header: serde_json::from_value(json!({
                "meshes": [[4, 2, 3]], "hulls": 1, "spheres": 1, "capsules": 1,
                "models": 1, "placements": 2,
                "identifiers": ["AB"],
                "geometry": "expanded-static-rays", "category_mask": 65535,
                "prop_scope": "indexed-static-models",
                "map": format!("0x{map:016X}"),
                "chunk": format!("0x{:016X}", crate::collision::cache::chunk_guid(map)),
                "ckey": "native-chunk",
            }))
            .unwrap(),
            meshes: vec![mesh.clone()],
            hulls: vec![cube()],
            rounds: vec![
                Shape::Sphere {
                    body: 0x800,
                    mask: 0x18,
                    material: 0x0007,
                    surface_flags: 0x0021,
                    center: [20.0, 0.0, 0.0],
                    radius: 1.0,
                },
                Shape::Capsule {
                    body: 1,
                    mask: 0x18,
                    material: 0x0009,
                    surface_flags: 0x0040,
                    a: [30.0, 0.0, 0.0],
                    b: [30.0, 2.0, 0.0],
                    radius: 0.5,
                },
            ],
            models: vec![vec![Shape::Mesh { mask: 0x58, mesh }]],
            placements: [0, 1]
                .map(|group| Placement {
                    model: 0,
                    group,
                    translation: [f32::from(group) * 5.0, 0.0, 0.0],
                    scale: [1.25, 0.75, 1.5],
                    rotation: ContactFrame::IDENTITY.rotation,
                })
                .to_vec(),
        };
        assert!(matches!(
            ContactWorld::from_movement_cache(cache.clone(), &BTreeSet::new()),
            Err(ContactWorldError::Cache(CacheError::RayUsedForMovement))
        ));
        assert!(matches!(
            ContactWorld::from_full_ray_cache(
                cache.clone(),
                &BTreeSet::new(),
                RayCacheIdentity {
                    map_guid: map + 1,
                    ..identity
                },
            ),
            Err(ContactWorldError::Cache(CacheError::RayIdentity(_)))
        ));
        let mut unauthenticated = cache.clone();
        unauthenticated.header.source.remove("prop_scope");
        assert!(
            ContactWorld::from_full_ray_cache(unauthenticated, &BTreeSet::new(), identity,)
                .is_err()
        );
        let core =
            ContactWorld::from_full_ray_cache(cache.clone(), &BTreeSet::new(), identity).unwrap();
        let mode =
            ContactWorld::from_full_ray_cache(cache.clone(), &BTreeSet::from([0xab]), identity)
                .unwrap();
        assert_eq!((core.shapes().len(), mode.shapes().len()), (5, 6));
        // `0x7FF78AA51DA0`'s order: spheres, capsules, polytopes, meshes;
        // then the props.
        assert!(matches!(
            mode.shapes()[0].geometry(),
            StaticGeometry::Round {
                shape: RoundShape::Sphere(_),
                ..
            }
        ));
        assert!(matches!(
            mode.shapes()[1].geometry(),
            StaticGeometry::Round {
                shape: RoundShape::Capsule(_),
                ..
            }
        ));
        assert!(matches!(
            mode.shapes()[2].geometry(),
            StaticGeometry::Hull(_)
        ));
        let filter = |body, mask| ShapeFilter {
            body,
            mask,
            group: 0,
        };
        // A mesh admits by its BVH root's mask, not its holder's.
        assert_eq!(
            mode.shapes()
                .iter()
                .map(StaticShape::filter)
                .collect::<Vec<_>>(),
            [
                filter(0x800, 0x18),
                filter(1, 0x18),
                filter(1, 1),
                filter(1, 0x58),
                filter(1, 0x58),
                filter(1, 0x58),
            ]
        );
        assert_eq!(
            mode.shapes()
                .iter()
                .map(StaticShape::properties)
                .collect::<Vec<_>>(),
            [0x0021_0007, 0x0040_0009, 0, 0, 0, 0]
        );
        let mover = SceneFilter::mover(0x18);
        assert!(!mover.admits(mode.shapes()[0].filter()));
        assert!(mover.admits(mode.shapes()[1].filter()));
        let StaticGeometry::Mesh(map_mesh) = mode.shapes()[3].geometry() else {
            panic!("map mesh follows chunk hulls");
        };
        assert_eq!(map_mesh.query([-2.0; 3], [3.0; 3], 0x40), [0],);
        for category in [8, 16] {
            assert_eq!(map_mesh.query([-2.0; 3], [3.0; 3], category), [1]);
        }
        assert_eq!(map_mesh.triangle(0).unwrap().surface, 0x6021);
        assert_eq!(map_mesh.surface_flags(1), Some(0x8000));
        assert_eq!(map_mesh.properties(1), Some(0x8000_0004));
        assert_eq!(map_mesh.raw_corners(1).unwrap()[2], [1.0, 1.0, 2.0]);
        let (StaticGeometry::Mesh(a), StaticGeometry::Mesh(b)) =
            (mode.shapes()[4].geometry(), mode.shapes()[5].geometry())
        else {
            panic!("placed models remain meshes");
        };
        assert!(Arc::ptr_eq(a, b));
        assert_eq!(a.scale(), [1.25, 0.75, 1.5]);
        assert_eq!(
            mode.shapes()[5].frame().unwrap().translation,
            [5.0, 0.0, 0.0]
        );

        // The terrain packet's point query.
        let terrain = SceneFilter::TERRAIN;
        let ray = |filter, x, y| SceneCast {
            start: [x, y, -4.0],
            end: [x, y, 4.0],
            radius: 0.0,
            filter,
            hit_initial_overlap: false,
        };
        let hit = |world: &ContactWorld, query| {
            world
                .scene_cast(query)
                .unwrap()
                .map(|hit| (hit.shape, hit.triangle, hit.properties))
        };
        // The ray meets both triangles on their shared edge at z 2 (fraction
        // 0.75); 0x18 admits only triangle 1.
        assert_eq!(
            hit(&mode, ray(terrain, 0.0, 0.0)),
            Some((3, Some(1), 0x8000_0004))
        );
        // Both admitted: the walk visits the root's second child first,
        // since the ray does not run up x, and CECE40's inclusive bound lets
        // triangle 0 replace triangle 1 at the equal fraction.
        let both = SceneFilter {
            mask: 0x58,
            ..terrain
        };
        assert_eq!(
            hit(&mode, ray(both, 0.0, 0.0)),
            Some((3, Some(0), 0x6021_0003))
        );
        // Split on z, which the ray runs up: the first child comes first, so
        // triangle 1 has the last word.
        let mut on_z = cache;
        on_z.meshes[0].nodes[0].axis = 2;
        let on_z = ContactWorld::from_full_ray_cache(on_z, &BTreeSet::new(), identity).unwrap();
        assert_eq!(
            hit(&on_z, ray(both, 0.0, 0.0)),
            Some((3, Some(1), 0x8000_0004))
        );
        // The chunk sensor sphere answers only a query that admits sensors.
        assert_eq!(hit(&mode, ray(terrain, 20.0, 0.0)), None);
        let sensors = SceneFilter {
            bodies: 0x800,
            ..terrain
        };
        assert_eq!(
            hit(&mode, ray(sensors, 20.0, 0.0)),
            Some((0, None, 0x0021_0007))
        );
        // The chunk capsule stops the mover and the terrain packet.
        assert_eq!(
            hit(&mode, ray(mover, 30.0, 1.0)),
            Some((1, None, 0x0040_0009))
        );
        assert_eq!(
            hit(&mode, ray(terrain, 30.0, 1.0)),
            Some((1, None, 0x0040_0009))
        );
    }
}
