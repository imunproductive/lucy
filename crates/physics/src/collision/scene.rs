//! Placed static probe, ray and sphere-sweep geometry for retail build 104319.
//!
//! Ports `probe_triangles` from `ow174/game/collision.py` and the shape
//! triangulation and placement math from `ow174/game/props.py`. Sphere sweeps
//! reuse native float32 GJK casts without changing the exact point-ray view.

use std::collections::{BTreeSet, HashMap, hash_map::Entry};
use std::error::Error;
use std::fmt;

use crate::collision::cache::{
    CacheError, CollisionCache, Hull, Mesh, Placement, RayCacheIdentity, Shape,
};
use crate::collision::grid::{ColumnGrid, ColumnRange, GridBuilder};
use crate::collision::index::{
    IndexError, RayHit, SceneTriangle, SphereHit, TriangleIndex, sphere_sweep_bounds,
};
use crate::contact::gjk::sweep::{CastOptions, CastShape, shape_cast};
use crate::contact::math::ContactFrame;
use crate::contact::triangle::SKIN;
use crate::contact::world::MOVER_BODIES;
use crate::nav::FastSet;
use crate::static_ray::{MIN_SURFACE_DISTANCE, SurfaceStart, Vec3, round_hit_with_start};

const PRISM_SIDES: usize = 12;
const MAX_SCENE_SHAPES: usize = 2_000_000;

#[derive(Debug)]
pub enum SceneError {
    Cache(CacheError),
    Index(IndexError),
    InvalidGeometry(&'static str),
    ExpansionLimit,
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cache(error) => fmt::Display::fmt(error, f),
            Self::Index(error) => fmt::Display::fmt(error, f),
            Self::InvalidGeometry(reason) => write!(f, "invalid scene geometry: {reason}"),
            Self::ExpansionLimit => {
                f.write_str("collision scene expansion exceeds the shape limit")
            }
        }
    }
}

impl Error for SceneError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Cache(error) => Some(error),
            Self::Index(error) => Some(error),
            _ => None,
        }
    }
}

impl From<CacheError> for SceneError {
    fn from(value: CacheError) -> Self {
        Self::Cache(value)
    }
}

impl From<IndexError> for SceneError {
    fn from(value: IndexError) -> Self {
        Self::Index(value)
    }
}

#[derive(Clone, Copy, Debug)]
struct RoundProp {
    a: Vec3,
    b: Vec3,
    radius: f64,
    mask: u16,
    surface_flags: u16,
}

impl RoundProp {
    fn from_shape(shape: &Shape) -> Option<Self> {
        let (&a, &b, &radius, &mask) = match shape {
            Shape::Sphere {
                center,
                radius,
                mask,
                ..
            } => (center, center, radius, mask),
            Shape::Capsule {
                a, b, radius, mask, ..
            } => (a, b, radius, mask),
            _ => return None,
        };
        Some(Self {
            a: a.map(f64::from),
            b: b.map(f64::from),
            radius: f64::from(radius),
            mask,
            surface_flags: shape.surface_flags().expect("round shape"),
        })
    }

    fn placed(self, transform: Transform) -> Self {
        Self {
            a: transform.place(self.a),
            b: transform.place(self.b),
            radius: self.radius * transform.scale[0],
            mask: self.mask,
            surface_flags: self.surface_flags,
        }
    }

    fn bounds(self) -> [Vec3; 2] {
        let [a, b] =
            [self.a, self.b].map(|point| point.map(|component| f64::from(component as f32)));
        let radius = f64::from((self.radius as f32).max(SKIN));
        [
            std::array::from_fn(|axis| a[axis].min(b[axis]) - radius),
            std::array::from_fn(|axis| a[axis].max(b[axis]) + radius),
        ]
    }
}

#[derive(Debug)]
pub struct CollisionScene {
    triangles: TriangleIndex,
    round_props: Vec<RoundProp>,
    round_grid: ColumnGrid,
}

impl CollisionScene {
    /// Build the legacy triangle view for map probes from a movement cache.
    pub fn movement_probe(
        cache: &CollisionCache,
        identifiers: &BTreeSet<u64>,
    ) -> Result<Self, SceneError> {
        cache.header.check_movement()?;
        Self::build(cache, identifiers, false)
    }

    /// Build the expanded static ray view, checking map and prop provenance first.
    pub fn expanded_rays(
        cache: &CollisionCache,
        identifiers: &BTreeSet<u64>,
        identity: RayCacheIdentity<'_>,
    ) -> Result<Self, SceneError> {
        cache.header.check_ray(identity)?;
        Self::build(cache, identifiers, true)
    }

    /// The expanded static ray view of one model placed in the world, as a
    /// ray cache's prop placement is ([`Self::expanded_rays`]).
    pub fn placed_model(model: &[Shape], placement: Placement) -> Result<Self, SceneError> {
        let mut triangles = Vec::new();
        let mut round_props = Vec::new();
        let analytic = analytic_scale(placement.scale, true);
        let local = model_triangles(model, true, analytic)?;
        append_placed(
            &mut triangles,
            &mut round_props,
            model,
            &local,
            placement,
            analytic,
        )?;
        Self::new(triangles, round_props)
    }

    /// The movement probe (not `expanded`) keeps what the mover's ground
    /// rays admit of the static world: no sensor bodies (outside
    /// [`MOVER_BODIES`]), and the chunk's spheres and capsules as this
    /// view's prop rounds are, prisms, after the props so that every other
    /// triangle keeps its number. The shots' expanded view keeps its
    /// historical scope: every chunk mesh and polytope, no chunk round.
    fn build(
        cache: &CollisionCache,
        identifiers: &BTreeSet<u64>,
        expanded: bool,
    ) -> Result<Self, SceneError> {
        let groups = cache.header.placement_groups(identifiers);
        let admitted = |body: u16| expanded || body & MOVER_BODIES != 0;
        let mut triangles = Vec::new();
        let mut round_props = Vec::new();
        for mesh in cache.meshes.iter().filter(|mesh| admitted(mesh.body)) {
            append_mesh(&mut triangles, mesh, true)?;
        }
        for hull in cache.hulls.iter().filter(|hull| admitted(hull.body)) {
            append_hull(&mut triangles, hull)?;
        }
        let mut local_models = HashMap::new();
        for placement in &cache.placements {
            if !groups.contains(&placement.group) {
                continue;
            }
            let model =
                cache
                    .models
                    .get(placement.model as usize)
                    .ok_or(SceneError::InvalidGeometry(
                        "placement model index out of range",
                    ))?;
            let analytic = analytic_scale(placement.scale, expanded);
            let local = match local_models.entry((placement.model, analytic)) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(model_triangles(model, expanded, analytic)?),
            };
            append_placed(
                &mut triangles,
                &mut round_props,
                model,
                local,
                *placement,
                analytic,
            )?;
        }
        if !expanded {
            for round in cache.rounds.iter().filter(|round| admitted(round.body())) {
                let round = RoundProp::from_shape(round).expect("a chunk round is round");
                append_prism(&mut triangles, round)?;
            }
        }
        Self::new(triangles, round_props)
    }

    fn new(triangles: Vec<SceneTriangle>, round_props: Vec<RoundProp>) -> Result<Self, SceneError> {
        let mut grid = GridBuilder::default();
        for (number, prop) in round_props.iter().enumerate() {
            let [min, max] = prop.bounds();
            let range = ColumnRange::new([min[0], min[2]], [max[0], max[2]]).ok_or(
                SceneError::InvalidGeometry("round prop is outside the collision grid"),
            )?;
            let number = u32::try_from(number).map_err(|_| IndexError::IndexLimit)?;
            grid.insert(number, range)
                .map_err(|_| IndexError::IndexLimit)?;
        }
        Ok(Self {
            triangles: TriangleIndex::new(triangles)?,
            round_props,
            round_grid: grid.build(),
        })
    }

    pub fn triangles(&self) -> &TriangleIndex {
        &self.triangles
    }

    /// First static hit along a unit direction. Triangles win exact ties.
    pub fn cast_ray(
        &self,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        category: u16,
    ) -> Result<Option<RayHit>, IndexError> {
        self.cast_ray_with_start(
            origin,
            direction,
            length,
            category,
            SurfaceStart::After(MIN_SURFACE_DISTANCE),
        )
    }

    /// First static hit in `0..=length`, including a zero-length origin contact.
    /// Direction must be unit. Triangles win exact ties, then prop insertion order.
    pub fn cast_ray_including_origin(
        &self,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        category: u16,
    ) -> Result<Option<RayHit>, IndexError> {
        self.cast_ray_with_start(
            origin,
            direction,
            length,
            category,
            SurfaceStart::IncludingOrigin,
        )
    }

    fn cast_ray_with_start(
        &self,
        origin: Vec3,
        direction: Vec3,
        length: f64,
        category: u16,
        surface_start: SurfaceStart,
    ) -> Result<Option<RayHit>, IndexError> {
        let mut hit = self.triangles.cast_ray_with_start(
            origin,
            direction,
            length,
            category,
            surface_start,
        )?;
        let mut best = hit.map_or(length, |hit| hit.distance);
        for prop in &self.round_props {
            if prop.mask & category == 0 {
                continue;
            }
            let Some(surface) = round_hit_with_start(
                origin,
                direction,
                best,
                [prop.a, prop.b],
                prop.radius,
                surface_start,
            ) else {
                continue;
            };
            if hit.is_none() || surface.distance < best {
                best = surface.distance;
                hit = Some(RayHit {
                    distance: best,
                    point: std::array::from_fn(|axis| origin[axis] + best * direction[axis]),
                    normal: surface.normal,
                    mask: prop.mask,
                    surface: prop.surface_flags,
                });
            }
        }
        Ok(hit)
    }

    /// Native float32 sphere sweep. Triangles win exact ties against analytic
    /// round props, whose insertion order breaks their own ties.
    pub fn sweep_sphere(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        radius: f32,
        category: u16,
    ) -> Result<Option<SphereHit>, IndexError> {
        if category == 0 {
            return Ok(None);
        }
        let Some([min, max]) = sphere_sweep_bounds(start, end, radius) else {
            return Ok(None);
        };
        let Some(range) = ColumnRange::new([min[0], min[2]], [max[0], max[2]]) else {
            return Ok(None);
        };
        let mut seen = FastSet::default();
        let mut candidates = Vec::new();
        self.round_grid.visit(range, |number| {
            let prop = self.round_props[number as usize];
            if prop.mask & category == 0 || !seen.insert(number) {
                return;
            }
            let [low, high] = prop.bounds();
            if (0..3).all(|axis| low[axis] <= max[axis] && high[axis] >= min[axis]) {
                candidates.push(number);
            }
        });
        // Rays visit analytic props in insertion order, not grid-column order.
        candidates.sort_unstable();
        let mut hit = self.triangles.sweep_sphere(start, end, radius, category)?;
        let mut best = hit.map_or(1.0, |hit| hit.fraction);
        let moving = CastShape {
            points: &[[0.0; 3]],
            radius,
            frame: Some(
                ContactFrame {
                    translation: start,
                    ..ContactFrame::IDENTITY
                }
                .into(),
            ),
        };
        let translation = std::array::from_fn(|axis| end[axis] - start[axis]);
        for number in candidates {
            let prop = self.round_props[number as usize];
            let points = [prop.a, prop.b].map(|point| point.map(|component| component as f32));
            let count = if prop.a == prop.b { 1 } else { 2 };
            let contact = shape_cast(
                CastShape {
                    points: &points[..count],
                    radius: prop.radius as f32,
                    frame: None,
                },
                moving,
                CastOptions {
                    translation,
                    max_fraction: best,
                    hit_touching: true,
                    shrink: false,
                },
            )
            .expect("a round prop and a sphere fit the native support point limit");
            if let Some(contact) =
                contact.filter(|contact| hit.is_none() || contact.fraction < best)
            {
                best = contact.fraction;
                hit = Some(SphereHit {
                    fraction: contact.fraction,
                    point: contact.point,
                    normal: contact.normal,
                    mask: prop.mask,
                    surface: 0,
                });
            }
        }
        Ok(hit)
    }
}

/// Whether a placement's capsules and spheres stay analytic in the expanded
/// ray view: a positive, uniform, finite scale.
fn analytic_scale([sx, sy, sz]: [f32; 3], expanded: bool) -> bool {
    let [sx, sy, sz] = [sx, sy, sz].map(f64::from);
    expanded && sx > 0.0 && sx == sy && sx == sz && sx.is_finite()
}

/// A model's local triangles (and its round shapes when `analytic`) placed
/// in the world.
fn append_placed(
    triangles: &mut Vec<SceneTriangle>,
    round_props: &mut Vec<RoundProp>,
    model: &[Shape],
    local: &[SceneTriangle],
    placement: Placement,
    analytic: bool,
) -> Result<(), SceneError> {
    let transform = Transform::from(placement);
    if triangles.len() + local.len() > MAX_SCENE_SHAPES {
        return Err(SceneError::ExpansionLimit);
    }
    triangles.extend(local.iter().map(|triangle| SceneTriangle {
        vertices: triangle.vertices.map(|point| transform.place(point)),
        ..*triangle
    }));
    if analytic {
        for shape in model.iter().filter_map(RoundProp::from_shape) {
            if round_props.len() >= MAX_SCENE_SHAPES {
                return Err(SceneError::ExpansionLimit);
            }
            round_props.push(shape.placed(transform));
        }
    }
    Ok(())
}

/// One shape's triangles as the movement probe's view keeps a prop's
/// ([`CollisionScene::movement_probe`]: round shapes as prisms), scaled by
/// `scale`, in the shape's own frame: the ground the mover's rays meet on
/// a shape the match places itself (`ContactWorld::ground`). Placed by
/// [`placed_triangles`], they equal a movement cache prop's triangles of
/// the same placement, value for value.
pub fn probe_triangles(shape: &Shape, scale: [f32; 3]) -> Result<Vec<SceneTriangle>, SceneError> {
    let scaling = Transform {
        translation: [0.0; 3],
        scale: scale.map(f64::from),
        rotation: [0.0, 0.0, 0.0, 1.0],
    };
    let mut triangles = model_triangles(std::slice::from_ref(shape), true, false)?;
    for triangle in &mut triangles {
        triangle.vertices = triangle.vertices.map(|point| scaling.place(point));
    }
    Ok(triangles)
}

/// [`probe_triangles`] turned by `rotation` and moved by `translation`.
pub fn placed_triangles(
    local: &[SceneTriangle],
    translation: [f32; 3],
    rotation: [f32; 4],
) -> Vec<SceneTriangle> {
    let transform = Transform {
        translation: translation.map(f64::from),
        scale: [1.0; 3],
        rotation: rotation.map(f64::from),
    };
    local
        .iter()
        .map(|triangle| SceneTriangle {
            vertices: triangle.vertices.map(|point| transform.place(point)),
            ..*triangle
        })
        .collect()
}

fn model_triangles(
    model: &[Shape],
    surfaces: bool,
    analytic: bool,
) -> Result<Vec<SceneTriangle>, SceneError> {
    let mut triangles = Vec::new();
    for shape in model {
        match shape {
            Shape::Mesh { mesh, .. } => append_mesh(&mut triangles, mesh, surfaces)?,
            Shape::Hull(hull) => append_hull(&mut triangles, hull)?,
            _ if analytic => {}
            _ => {
                let round = RoundProp::from_shape(shape).expect("only round shapes remain");
                append_prism(&mut triangles, round)?;
            }
        }
    }
    Ok(triangles)
}

fn append_mesh(
    out: &mut Vec<SceneTriangle>,
    mesh: &Mesh,
    surfaces: bool,
) -> Result<(), SceneError> {
    for triangle in &mesh.triangles {
        let mut vertices = [[0.0; 3]; 3];
        for (point, corner) in vertices.iter_mut().zip(triangle.corners) {
            *point = mesh
                .vertices
                .get(corner as usize)
                .ok_or(SceneError::InvalidGeometry(
                    "mesh corner index out of range",
                ))?
                .map(f64::from);
        }
        push(
            out,
            vertices,
            triangle.mask,
            if surfaces { triangle.surface } else { 0 },
        )?;
    }
    Ok(())
}

fn append_hull(out: &mut Vec<SceneTriangle>, hull: &Hull) -> Result<(), SceneError> {
    let edge_at = |number: u8| {
        hull.half_edges
            .get(usize::from(number))
            .ok_or(SceneError::InvalidGeometry("hull edge index out of range"))
    };
    let point_at = |number: u8| {
        hull.vertices
            .get(usize::from(number))
            .map(|point| point.map(f64::from))
            .ok_or(SceneError::InvalidGeometry(
                "hull vertex index out of range",
            ))
    };
    for &first in &hull.faces {
        let start = edge_at(first)?;
        if start.next == first {
            continue;
        }
        let a = point_at(start.origin)?;
        let second = edge_at(start.next)?;
        let mut b = point_at(second.origin)?;
        let mut next = second.next;
        for _ in 2..hull.half_edges.len().min(256) {
            if next == first {
                break;
            }
            let edge = edge_at(next)?;
            let c = point_at(edge.origin)?;
            push(out, [a, b, c], hull.mask, hull.surface_flags)?;
            b = c;
            next = edge.next;
        }
        if next != first {
            return Err(SceneError::InvalidGeometry("hull face loop does not close"));
        }
    }
    Ok(())
}

fn push(
    out: &mut Vec<SceneTriangle>,
    vertices: [Vec3; 3],
    mask: u16,
    surface: u16,
) -> Result<(), SceneError> {
    if out.len() >= MAX_SCENE_SHAPES {
        return Err(SceneError::ExpansionLimit);
    }
    out.push(SceneTriangle {
        vertices,
        mask,
        surface,
    });
    Ok(())
}

#[derive(Clone, Copy)]
struct Transform {
    translation: Vec3,
    scale: Vec3,
    rotation: [f64; 4],
}

impl From<Placement> for Transform {
    fn from(placement: Placement) -> Self {
        Self {
            translation: placement.translation.map(f64::from),
            scale: placement.scale.map(f64::from),
            rotation: placement.rotation.map(f64::from),
        }
    }
}

impl Transform {
    fn place(self, point: Vec3) -> Vec3 {
        let [x, y, z, w] = self.rotation;
        let [vx, vy, vz] = std::array::from_fn(|axis| point[axis] * self.scale[axis]);
        let tx = 2.0 * (y * vz - z * vy);
        let ty = 2.0 * (z * vx - x * vz);
        let tz = 2.0 * (x * vy - y * vx);
        let rotated = [
            vx + w * tx + (y * tz - z * ty),
            vy + w * ty + (z * tx - x * tz),
            vz + w * tz + (x * ty - y * tx),
        ];
        std::array::from_fn(|axis| rotated[axis] + self.translation[axis])
    }
}

// Python 3.12+ compensates these three-term sums in props.prism.
fn sum(terms: Vec3) -> f64 {
    let mut total: f64 = 0.0;
    let mut error = 0.0;
    for term in terms {
        let next = total + term;
        error += if total.abs() >= term.abs() {
            (total - next) + term
        } else {
            (term - next) + total
        };
        total = next;
    }
    total + error
}

fn append_prism(out: &mut Vec<SceneTriangle>, round: RoundProp) -> Result<(), SceneError> {
    let RoundProp {
        a,
        b,
        radius,
        mask,
        surface_flags,
    } = round;
    let axis: Vec3 = std::array::from_fn(|axis| b[axis] - a[axis]);
    let length = sum(axis.map(|axis| axis * axis)).sqrt();
    let axis = if length > 1e-6 {
        axis.map(|value| value / length)
    } else {
        [0.0, 1.0, 0.0]
    };
    let a: Vec3 = std::array::from_fn(|i| a[i] - axis[i] * radius);
    let b: Vec3 = std::array::from_fn(|i| b[i] + axis[i] * radius);
    let u = if axis[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let dot = sum(std::array::from_fn(|i| u[i] * axis[i]));
    let u = std::array::from_fn(|i| u[i] - axis[i] * dot);
    let norm = sum(u.map(|i| i * i)).sqrt();
    let u = u.map(|i| i / norm);
    let v = [
        axis[1] * u[2] - axis[2] * u[1],
        axis[2] * u[0] - axis[0] * u[2],
        axis[0] * u[1] - axis[1] * u[0],
    ];
    let reach = radius / (std::f64::consts::PI / PRISM_SIDES as f64).cos();
    let mut ring_a = [[0.0; 3]; PRISM_SIDES];
    let mut ring_b = [[0.0; 3]; PRISM_SIDES];
    for k in 0..PRISM_SIDES {
        let angle = std::f64::consts::TAU * k as f64 / PRISM_SIDES as f64;
        let (cos, sin) = (angle.cos(), angle.sin());
        let offset: Vec3 = std::array::from_fn(|i| reach * (cos * u[i] + sin * v[i]));
        ring_a[k] = std::array::from_fn(|i| a[i] + offset[i]);
        ring_b[k] = std::array::from_fn(|i| b[i] + offset[i]);
    }
    for k in 0..PRISM_SIDES {
        let j = (k + 1) % PRISM_SIDES;
        push(out, [ring_a[k], ring_a[j], ring_b[j]], mask, surface_flags)?;
        push(out, [ring_a[k], ring_b[j], ring_b[k]], mask, surface_flags)?;
    }
    for k in 1..PRISM_SIDES - 1 {
        push(
            out,
            [ring_a[0], ring_a[k], ring_a[k + 1]],
            mask,
            surface_flags,
        )?;
        push(
            out,
            [ring_b[0], ring_b[k + 1], ring_b[k]],
            mask,
            surface_flags,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod ported_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::cache::{HalfEdge, RAY_GEOMETRY, RAY_PROP_SCOPE, Triangle, chunk_guid};
    use serde_json::json;

    const MAP: u64 = 0x0800_0000_0000_0688;
    const MODE_PROP: u64 = 0x2345;
    const TEAM0: u16 = 0x08;
    const TEAM1: u16 = 0x10;
    const EXTRA: u16 = 0x80;
    const ORIGIN: Vec3 = [0.0; 3];
    const FORWARD: Vec3 = [0.0, 0.0, 1.0];

    fn identity() -> RayCacheIdentity<'static> {
        RayCacheIdentity {
            map_guid: MAP,
            collision_ckey: "synthetic",
            placement_ckey: None,
            prop_records_sha256: None,
        }
    }

    fn wall(x: f32, z: f32, mask: u16, surface: u16) -> Mesh {
        Mesh {
            vertices: vec![[x - 1.0, -1.0, z], [x + 1.0, -1.0, z], [x, 1.0, z]],
            triangles: vec![Triangle {
                corners: [0, 1, 2],
                wings: [-1; 3],
                mask,
                surface,
                material: 0,
            }],
            nodes: Vec::new(),
            body: 1,
        }
    }

    fn placement(group: u16, scale: [f32; 3]) -> Placement {
        Placement {
            model: 0,
            group,
            translation: [0.0, 0.0, 3.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale,
        }
    }

    fn fixture(expanded: bool) -> CollisionCache {
        let mut header = json!({
            "meshes": [[3, 1, 0], [3, 1, 0]], "hulls": 0, "spheres": 0, "capsules": 0,
            "models": 1, "placements": 1,
            "identifiers": [format!("{MODE_PROP:X}")],
        });
        if expanded {
            header["geometry"] = json!(RAY_GEOMETRY);
            header["category_mask"] = json!(0xffff);
            header["prop_scope"] = json!(RAY_PROP_SCOPE);
            header["map"] = json!(format!("0x{MAP:016X}"));
            header["chunk"] = json!(format!("0x{:016X}", chunk_guid(MAP)));
            header["ckey"] = json!("synthetic");
        }
        CollisionCache {
            header: serde_json::from_value(header).unwrap(),
            meshes: vec![wall(0.0, 1.0, TEAM0, 7), wall(0.0, 5.0, TEAM1, 11)],
            hulls: vec![],
            rounds: vec![],
            models: vec![vec![
                Shape::Sphere {
                    body: 1,
                    material: 0,
                    center: [0.0; 3],
                    radius: 1.0,
                    mask: TEAM1,
                    surface_flags: 0,
                },
                Shape::Mesh {
                    mask: TEAM1,
                    mesh: wall(2.0, 0.0, EXTRA, 23),
                },
            ]],
            placements: vec![placement(1, [2.0; 3])],
        }
    }

    #[test]
    fn expanded_scene_checks_provenance_filters_groups_and_prefers_triangle_ties() {
        let cache = fixture(true);
        assert!(matches!(
            CollisionScene::movement_probe(&cache, &BTreeSet::new()),
            Err(SceneError::Cache(_))
        ));
        let mut wrong = identity();
        wrong.collision_ckey = "wrong";
        assert!(matches!(
            CollisionScene::expanded_rays(&cache, &BTreeSet::new(), wrong),
            Err(SceneError::Cache(_))
        ));

        let baseline = CollisionScene::expanded_rays(&cache, &BTreeSet::new(), identity()).unwrap();
        let core = baseline
            .cast_ray(ORIGIN, FORWARD, 8.0, TEAM1)
            .unwrap()
            .unwrap();
        assert_eq!((core.distance, core.surface), (5.0, 11));

        let mode = CollisionScene::expanded_rays(&cache, &BTreeSet::from([MODE_PROP]), identity())
            .unwrap();
        let round = mode.cast_ray(ORIGIN, FORWARD, 8.0, TEAM1).unwrap().unwrap();
        assert_eq!(
            (round.distance, round.point, round.normal, round.surface),
            (1.0, FORWARD, [0.0, 0.0, -1.0], 0)
        );
        let tie = mode
            .cast_ray(ORIGIN, FORWARD, 8.0, TEAM0 | TEAM1)
            .unwrap()
            .unwrap();
        assert_eq!((tie.distance, tie.surface), (1.0, 7));
        assert_eq!(
            mode.cast_ray_including_origin(ORIGIN, FORWARD, 8.0, TEAM0 | TEAM1),
            Ok(Some(tie))
        );
        let mesh = mode
            .cast_ray([4.0, 0.0, 0.0], FORWARD, 8.0, EXTRA)
            .unwrap()
            .unwrap();
        assert_eq!((mesh.distance, mesh.mask, mesh.surface), (3.0, EXTRA, 23));
        let swept = mode
            .sweep_sphere([0.0; 3], [0.0, 0.0, 8.0], 0.25, TEAM1)
            .unwrap()
            .unwrap();
        assert!((swept.fraction - 0.76 / 8.0).abs() < 0.0001);
        assert!((swept.point[2] - 1.0).abs() < 0.0001);
        assert_eq!((swept.mask, swept.surface), (TEAM1, 0));
        // The triangle's skin makes its contact 1 cm earlier than the round
        // surface when their exact point-ray intersections tie.
        let triangle = mode
            .sweep_sphere([0.0; 3], [0.0, 0.0, 8.0], 0.25, TEAM0 | TEAM1)
            .unwrap()
            .unwrap();
        assert_eq!((triangle.mask, triangle.surface), (TEAM0, 7));
        assert!((triangle.fraction - 0.75 / 8.0).abs() < 0.0001);
    }

    #[test]
    fn analytic_sphere_and_capsule_sweeps_keep_round_geometry_and_query_policy() {
        for shape in [
            Shape::Sphere {
                body: 1,
                material: 0,
                center: [0.0; 3],
                radius: 1.0,
                mask: TEAM1,
                surface_flags: 0,
            },
            Shape::Capsule {
                body: 1,
                material: 0,
                a: [0.0, -1.0, 0.0],
                b: [0.0, 1.0, 0.0],
                radius: 1.0,
                mask: TEAM1,
                surface_flags: 0,
            },
        ] {
            let scene = CollisionScene::placed_model(&[shape], placement(0, [1.0; 3])).unwrap();
            let start = [0.0; 3];
            let end = [0.0, 0.0, 4.0];
            let hit = scene
                .sweep_sphere(start, end, 0.25, TEAM1)
                .unwrap()
                .unwrap();
            assert!((hit.fraction - 1.76 / 4.0).abs() < 0.0005);
            assert!((hit.point[2] - 2.0).abs() < 0.00125);
            assert!(hit.normal[2] < -0.999);
            assert_eq!((hit.mask, hit.surface), (TEAM1, 0));
            assert_eq!(scene.sweep_sphere(start, end, 0.25, TEAM0), Ok(None));
            assert_eq!(scene.sweep_sphere(start, end, f32::NAN, TEAM1), Ok(None));
            assert_eq!(
                scene.sweep_sphere([f32::INFINITY; 3], end, 0.25, TEAM1),
                Ok(None)
            );
            let ray = scene
                .cast_ray(ORIGIN, FORWARD, 4.0, TEAM1)
                .unwrap()
                .unwrap();
            assert_eq!((ray.distance, ray.point), (2.0, [0.0, 0.0, 2.0]));
            let gap = 4.0 - f64::from(f32::from_bits(4.0_f32.to_bits() - 1));
            let origin = [0.0, 0.0, 2.0 - gap];
            let expected = RayHit {
                distance: gap,
                point: [0.0, 0.0, 2.0],
                normal: [0.0, 0.0, -1.0],
                mask: TEAM1,
                surface: 0,
            };
            assert_eq!(scene.cast_ray(origin, FORWARD, gap, TEAM1), Ok(None));
            assert_eq!(
                scene.cast_ray_including_origin(origin, FORWARD, gap, TEAM1),
                Ok(Some(expected))
            );
            assert_eq!(
                scene.cast_ray_including_origin(origin, FORWARD, gap, TEAM0),
                Ok(None)
            );
            assert_eq!(
                scene.cast_ray_including_origin(
                    origin,
                    FORWARD,
                    f64::from_bits(gap.to_bits() - 1),
                    TEAM1,
                ),
                Ok(None)
            );
            for length in [0.0, gap] {
                assert_eq!(
                    scene.cast_ray_including_origin(expected.point, FORWARD, length, TEAM1),
                    Ok(Some(RayHit {
                        distance: 0.0,
                        ..expected
                    }))
                );
                assert_eq!(
                    scene.cast_ray(expected.point, FORWARD, length, TEAM1),
                    Ok(None)
                );
            }
            let mut props = scene.round_props.clone();
            props.push(RoundProp {
                mask: TEAM0,
                ..props[0]
            });
            let ordered = CollisionScene::new(vec![], props.clone()).unwrap();
            assert_eq!(
                ordered
                    .cast_ray_including_origin(origin, FORWARD, gap, TEAM0 | TEAM1)
                    .unwrap(),
                Some(expected)
            );
            let triangles = vec![SceneTriangle {
                vertices: [[-1.0, -1.0, 2.0], [1.0, -1.0, 2.0], [0.0, 1.0, 2.0]],
                mask: TEAM0,
                surface: 7,
            }];
            let tied = CollisionScene::new(triangles, props).unwrap();
            for (origin, length, distance) in [(origin, gap, gap), (expected.point, 0.0, 0.0)] {
                assert_eq!(
                    tied.cast_ray_including_origin(origin, FORWARD, length, TEAM0 | TEAM1),
                    Ok(Some(RayHit {
                        distance,
                        mask: TEAM0,
                        surface: 7,
                        ..expected
                    }))
                );
            }
        }
    }

    #[test]
    fn movement_and_nonuniform_placement_keep_prisms_and_movement_strips_prop_surfaces() {
        let mode = BTreeSet::from([MODE_PROP]);
        let probe = CollisionScene::movement_probe(&fixture(false), &mode).unwrap();
        let round = probe
            .cast_ray(ORIGIN, FORWARD, 8.0, TEAM1)
            .unwrap()
            .unwrap();
        assert!((round.distance - 0.929_447_639_179_834_1).abs() < 2e-15);
        let mesh = probe
            .cast_ray([4.0, 0.0, 0.0], FORWARD, 8.0, EXTRA)
            .unwrap()
            .unwrap();
        assert_eq!((mesh.distance, mesh.surface), (3.0, 0));

        let mut cache = fixture(true);
        cache.placements[0].scale[0] = 1.0;
        let expanded = CollisionScene::expanded_rays(&cache, &mode, identity()).unwrap();
        let nonuniform = expanded
            .cast_ray(ORIGIN, FORWARD, 8.0, TEAM1)
            .unwrap()
            .unwrap();
        assert_eq!(nonuniform.distance, round.distance);
    }

    #[test]
    fn movement_probe_admits_the_mover_bodies_and_keeps_chunk_rounds_as_prisms() {
        let sphere = Shape::Sphere {
            body: 1,
            mask: TEAM0,
            material: 0,
            surface_flags: 0,
            center: [0.0, 0.0, 3.0],
            radius: 0.5,
        };
        let cast = |scene: &CollisionScene| {
            let hit = scene
                .cast_ray(ORIGIN, FORWARD, 8.0, TEAM0)
                .unwrap()
                .unwrap();
            (hit.distance, hit.surface)
        };
        // The near TEAM0 wall (z 1, surface 7) made a sensor, the sphere one
        // of the chunk's rounds.
        let mut chunk = fixture(false);
        chunk.meshes[0].body = 0x800;
        chunk.rounds = vec![sphere.clone()];
        let probe = CollisionScene::movement_probe(&chunk, &BTreeSet::new()).unwrap();
        // The same sphere as an unscaled prop in place: the same prism.
        let mut prop = fixture(false);
        prop.meshes[0].body = 0x800;
        prop.models = vec![vec![sphere]];
        prop.placements = vec![Placement {
            model: 0,
            group: 0,
            translation: [0.0; 3],
            scale: [1.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
        }];
        let reference = CollisionScene::movement_probe(&prop, &BTreeSet::new()).unwrap();
        assert_eq!(cast(&probe), cast(&reference));
        assert_ne!(cast(&probe), (1.0, 7), "the sensor wall is not the mover's");
        // A static body's wall still stops the probe first.
        chunk.meshes[0].body = 1;
        let probe = CollisionScene::movement_probe(&chunk, &BTreeSet::new()).unwrap();
        assert_eq!(cast(&probe), (1.0, 7));
        // The shots' view keeps the sensor wall and no chunk round.
        let mut rays = fixture(true);
        rays.meshes[0].body = 0x800;
        rays.rounds = chunk.rounds;
        let expanded = CollisionScene::expanded_rays(&rays, &BTreeSet::new(), identity()).unwrap();
        assert_eq!(cast(&expanded), (1.0, 7));
    }

    #[test]
    fn hull_face_fan_preserves_order_and_rejects_a_nonclosing_cycle() {
        let mut hull = Hull {
            body: 1,
            material: 0,
            mask: TEAM1,
            surface_flags: 0x4321,
            centroid: [1.0, 0.0, 1.0],
            vertices: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 0.0, 2.0],
                [0.0, 0.0, 2.0],
            ],
            planes: vec![[0.0, 1.0, 0.0, 0.0]],
            faces: vec![0],
            half_edges: (0..4)
                .map(|origin| HalfEdge {
                    twin: -1,
                    origin,
                    face: 0,
                    next: (origin + 1) % 4,
                })
                .collect(),
        };
        let mut out = Vec::new();
        append_hull(&mut out, &hull).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[0].vertices,
            [hull.vertices[0], hull.vertices[1], hull.vertices[2]]
                .map(|point| point.map(f64::from))
        );
        assert_eq!(
            out[1].vertices,
            [hull.vertices[0], hull.vertices[2], hull.vertices[3]]
                .map(|point| point.map(f64::from))
        );
        assert_eq!((out[0].mask, out[0].surface), (TEAM1, 0x4321));
        hull.half_edges[3].next = 2;
        assert!(matches!(
            append_hull(&mut Vec::new(), &hull),
            Err(SceneError::InvalidGeometry(_))
        ));
    }

    #[test]
    fn placement_applies_scale_xyzw_rotation_and_translation_in_reference_order() {
        let transform = Transform::from(Placement {
            translation: [4.0, 5.0, 6.0],
            scale: [2.0, 3.0, 4.0],
            rotation: [
                0.0,
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
                std::f32::consts::FRAC_1_SQRT_2,
            ],
            ..placement(0, [1.0; 3])
        });
        assert_eq!(
            transform.place([1.0, 2.0, 3.0]),
            [15.999_999_657_714_582, 11.0, 4.000_000_479_199_585]
        );
    }
}
