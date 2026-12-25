//! Shot queries against graph-created entity models (104319).
//!
//! Geometry and relation/profile receiver results come from the install.
//! Model-query parts (category zero) are separate from physics categories,
//! exactly as the client's `AA3CDE0` model list is. See `Barriers.md`.

use std::{collections::BTreeMap, fmt, fs, io, path::Path, sync::Arc};

use lucy_core::guid::parse_guid;
use lucy_physics::{
    collision::cache::{Hull, Shape},
    contact::{
        gjk::{PointSetSize, sweep::ShapeHit},
        math::ContactFrame,
        mesh::ContactMesh,
        placement::geometry_points_sweep,
        world::{StaticGeometry, scaled_solid},
    },
    static_ray::{self, SurfaceHit, Vec3},
};
use lucy_script::vm::HullCast;
use serde::Deserialize;

use crate::{bot_animation::rotate, map_areas::RawShape};

pub const FILE: &str = "game_spawn_geometry_174.json";
const DEFAULT_PROFILE: u64 = 0x0690_0000_0000_0001;

#[derive(Default)]
pub struct SpawnGeometry(BTreeMap<u64, Model>);

impl fmt::Debug for SpawnGeometry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("SpawnGeometry")
            .field(&self.0.len())
            .finish()
    }
}

struct Model {
    parts: Vec<Part>,
    receiver: Option<Receiver>,
}

struct Part {
    category: u16,
    shape: Shape,
    /// The shape for the scene's own sweeps.
    native: StaticGeometry,
}

#[derive(Debug, Deserialize)]
struct Receiver {
    result_a: u32,
    result_b: u32,
    overrides: Vec<Override>,
}

#[derive(Debug, Deserialize)]
struct Override {
    #[serde(deserialize_with = "read_profiles")]
    profiles: Vec<u64>,
    result_a: u32,
    result_b: u32,
}

#[derive(Deserialize)]
struct RawModel {
    parts: Vec<RawPart>,
    receiver: Option<Receiver>,
}

#[derive(Deserialize)]
struct RawPart {
    category: u16,
    #[serde(flatten)]
    shape: RawShape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelHit {
    pub distance: f64,
    pub normal: Vec3,
    /// The native receiver result, not a guessed entity classification.
    pub receiver: u32,
}

impl Model {
    /// AFE420 returns13 for hostile/source-less contacts when no valid
    /// receiver resolves, and0 for nonhostile contacts.
    fn receiver(&self, profile: Option<u64>, hostile: bool) -> u32 {
        let Some(receiver) = &self.receiver else {
            return if hostile { 13 } else { 0 };
        };
        let row = receiver
            .overrides
            .iter()
            .find(|row| row.profiles.contains(&profile.unwrap_or(DEFAULT_PROFILE)));
        match (row, hostile) {
            (Some(row), true) => row.result_b,
            (Some(row), false) => row.result_a,
            (None, true) => receiver.result_b,
            (None, false) => receiver.result_a,
        }
    }
}

impl SpawnGeometry {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::from_json(&fs::read_to_string(path)?)
    }

    pub fn from_json(text: &str) -> io::Result<Self> {
        let raw: BTreeMap<String, RawModel> = serde_json::from_str(text).map_err(invalid)?;
        let mut models = BTreeMap::new();
        for (definition, model) in raw {
            let definition =
                parse_guid(&definition).ok_or_else(|| invalid("bad model definition"))?;
            let parts = model
                .parts
                .into_iter()
                .map(|part| {
                    let shape = part.shape.read_shape().map_err(invalid)?;
                    let native = match &shape {
                        Shape::Mesh { mask, mesh } => StaticGeometry::Mesh(Arc::new(
                            ContactMesh::new(mesh.clone(), [1.0; 3], *mask)
                                .map_err(|_| invalid("a model's mesh"))?,
                        )),
                        solid => scaled_solid(solid, [1.0; 3])
                            .ok_or_else(|| invalid("a model's shape"))?,
                    };
                    Ok(Part {
                        category: part.category,
                        shape,
                        native,
                    })
                })
                .collect::<io::Result<_>>()?;
            models.insert(
                definition,
                Model {
                    parts,
                    receiver: model.receiver,
                },
            );
        }
        Ok(Self(models))
    }

    pub fn has_model(&self, definition: u64) -> bool {
        self.0.contains_key(&definition)
    }

    /// Native rays visit model hit shapes in component26 spatial group0x10000.
    /// Derive only that routing membership, not unrelated hero/body kinds.
    pub(crate) fn query_filter_bits(&self, definition: u64) -> u64 {
        if self
            .0
            .get(&definition)
            .is_some_and(|model| model.parts.iter().any(|part| part.category == 0))
        {
            0x1_0000
        } else {
            0
        }
    }

    /// A model at `position`/`rotation`, swept by the shot's sphere. Physics
    /// parts test the profile body categories; model-query parts do not.
    #[allow(clippy::too_many_arguments)]
    pub fn cast(
        &self,
        definition: u64,
        position: Vec3,
        rotation: [f64; 4],
        origin: Vec3,
        direction: Vec3,
        reach: f64,
        radius: f64,
        profile: Option<u64>,
        body_mask: u16,
        model_shapes: bool,
        hostile: bool,
    ) -> Option<ModelHit> {
        let model = self.0.get(&definition)?;
        let receiver = model.receiver(profile, hostile);
        if receiver == 0 || reach <= 0.0 || radius < 0.0 {
            return None;
        }
        let back = [-rotation[0], -rotation[1], -rotation[2], rotation[3]];
        let origin = rotate(back, sub(origin, position));
        let direction = rotate(back, direction);
        let mut hit: Option<SurfaceHit> = None;
        for part in &model.parts {
            if (part.category == 0 && !model_shapes)
                || (part.category != 0 && part.category & body_mask == 0)
            {
                continue;
            }
            let reach = hit.map_or(reach, |hit| hit.distance);
            if let Some(found) = cast_shape(&part.shape, origin, direction, reach, radius) {
                hit = Some(found);
            }
        }
        hit.map(|hit| ModelHit {
            distance: hit.distance,
            normal: rotate(rotation, hit.normal),
            receiver,
        })
    }

    /// The model of `definition` at `frame`, swept by `query`'s hull short
    /// of `limit`: the parts whose category `bodies` names, and with
    /// `model_shapes` its hit shapes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sweep(
        &self,
        definition: u64,
        frame: ContactFrame,
        query: &HullCast<'_>,
        bodies: u16,
        model_shapes: bool,
        hostile: bool,
        limit: f32,
    ) -> Result<Option<(ShapeHit, u32)>, PointSetSize> {
        let Some(model) = self.0.get(&definition) else {
            return Ok(None);
        };
        if model.receiver(query.profile, hostile) == 0 {
            return Ok(None);
        }
        let mut best: Option<(ShapeHit, u32)> = None;
        for part in &model.parts {
            let admitted = if part.category == 0 {
                model_shapes
            } else {
                part.category & bodies != 0
            };
            if !admitted {
                continue;
            }
            let hit = geometry_points_sweep(
                &part.native,
                Some(frame),
                0,
                [query.start, query.end],
                query.points,
                query.radius,
                u16::MAX,
                best.map_or(limit, |(hit, _)| hit.fraction),
            )?;
            best = hit.or(best);
        }
        Ok(best)
    }
}

fn cast_shape(
    shape: &Shape,
    origin: Vec3,
    direction: Vec3,
    reach: f64,
    radius: f64,
) -> Option<SurfaceHit> {
    match shape {
        Shape::Sphere {
            center,
            radius: own,
            ..
        } => static_ray::round_hit(
            origin,
            direction,
            reach,
            center.map(f64::from),
            center.map(f64::from),
            f64::from(*own) + radius,
        ),
        Shape::Capsule {
            a, b, radius: own, ..
        } => static_ray::round_hit(
            origin,
            direction,
            reach,
            a.map(f64::from),
            b.map(f64::from),
            f64::from(*own) + radius,
        ),
        Shape::Mesh { mesh, .. } => {
            let mut hit = None;
            for triangle in &mesh.triangles {
                let points = triangle
                    .corners
                    .map(|index| mesh.vertices[index as usize].map(f64::from));
                let reach = hit.map_or(reach, |hit: SurfaceHit| hit.distance);
                if let Some(found) = sweep_triangle(origin, direction, reach, radius, points) {
                    hit = Some(found);
                }
            }
            hit
        }
        Shape::Hull(hull) => cast_hull(hull, origin, direction, reach, radius),
    }
}

fn cast_hull(
    hull: &Hull,
    origin: Vec3,
    direction: Vec3,
    reach: f64,
    radius: f64,
) -> Option<SurfaceHit> {
    let mut hit = None;
    for &first in &hull.faces {
        let first = usize::from(first);
        let a = hull.vertices[usize::from(hull.half_edges[first].origin)].map(f64::from);
        let mut edge = usize::from(hull.half_edges[first].next);
        for _ in 0..hull.half_edges.len() {
            let next = usize::from(hull.half_edges[edge].next);
            if next == first {
                break;
            }
            let b = hull.vertices[usize::from(hull.half_edges[edge].origin)].map(f64::from);
            let c = hull.vertices[usize::from(hull.half_edges[next].origin)].map(f64::from);
            let reach = hit.map_or(reach, |hit: SurfaceHit| hit.distance);
            if let Some(found) = sweep_triangle(origin, direction, reach, radius, [a, b, c]) {
                hit = Some(found);
            }
            edge = next;
        }
    }
    hit
}

/// Exact swept-sphere contact with a triangle: offset faces and the three
/// rounded edges (including their vertex caps), not an enlarged AABB.
fn sweep_triangle(
    origin: Vec3,
    direction: Vec3,
    reach: f64,
    radius: f64,
    points: [Vec3; 3],
) -> Option<SurfaceHit> {
    if radius == 0.0 {
        return static_ray::triangle_hit(origin, direction, reach, &points);
    }
    let normal = cross(sub(points[1], points[0]), sub(points[2], points[0]));
    let length = dot(normal, normal).sqrt();
    if length == 0.0 {
        return None;
    }
    let normal = normal.map(|v| v / length);
    let mut hit = None;
    for side in [-1.0, 1.0] {
        let shifted = std::array::from_fn(|k| origin[k] - normal[k] * radius * side);
        let reach = hit.map_or(reach, |hit: SurfaceHit| hit.distance);
        if let Some(found) = static_ray::triangle_hit(shifted, direction, reach, &points) {
            hit = Some(found);
        }
    }
    for [a, b] in [
        [points[0], points[1]],
        [points[1], points[2]],
        [points[2], points[0]],
    ] {
        let reach = hit.map_or(reach, |hit: SurfaceHit| hit.distance);
        if let Some(found) = static_ray::round_hit(origin, direction, reach, a, b, radius) {
            hit = Some(found);
        }
    }
    hit
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|k| a[k] - b[k])
}
fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn read_profiles<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<Vec<u64>, D::Error> {
    let values = Vec::<String>::deserialize(decoder)?;
    values
        .into_iter()
        .map(|value| {
            parse_guid(&value).ok_or_else(|| serde::de::Error::custom("bad receiver profile GUID"))
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn swept_triangle_meets_faces_edges_and_both_sides() {
        let triangle = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        for side in [-1.0, 1.0] {
            let hit = sweep_triangle(
                [0.0, 0.0, 2.0 * side],
                [0.0, 0.0, -side],
                4.0,
                0.25,
                triangle,
            )
            .unwrap();
            assert_eq!(hit.distance, 1.75);
        }
        assert!(sweep_triangle([1.1, -1.0, 2.0], [0.0, 0.0, -1.0], 4.0, 0.0, triangle).is_none());
        let edge = sweep_triangle([1.1, -1.0, 2.0], [0.0, 0.0, -1.0], 4.0, 0.25, triangle).unwrap();
        assert!((edge.distance - (2.0 - (0.25_f64 * 0.25 - 0.1 * 0.1).sqrt())).abs() < 1e-12);
    }

    #[test]
    fn model_parts_use_profile_and_hostility_receiver_results_not_physics_categories() {
        let geometry = SpawnGeometry::from_json(
            r#"{
            "0x04000000000013F4":{
                "parts":[{"category":0,"kind":"sphere","mask":65535,
                    "material":0,"surface_flags":0,"center":[0,0,0],"radius":1.5}],
                "receiver":{"result_a":0,"result_b":7,"overrides":[
                    {"profiles":["0x0690000000000002"],"result_a":1,"result_b":0}
                ]}
            },
            "0x04000000000013F5":{
                "parts":[{"category":0,"kind":"sphere","mask":65535,
                    "material":0,"surface_flags":0,"center":[0,0,0],"radius":1.5}],
                "receiver":null
            }
        }"#,
        )
        .unwrap();
        let cast = |profile, hostile| {
            geometry.cast(
                0x0400_0000_0000_13f4,
                [10.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
                [10.0, 0.0, -4.0],
                [0.0, 0.0, 1.0],
                10.0,
                0.25,
                profile,
                0,
                true,
                hostile,
            )
        };
        assert_eq!(cast(None, true).unwrap().distance, 2.25);
        assert_eq!(cast(None, true).unwrap().receiver, 7);
        assert!(cast(None, false).is_none());
        assert!(cast(Some(0x0690_0000_0000_0002), true).is_none());
        assert_eq!(
            cast(Some(0x0690_0000_0000_0002), false).unwrap().receiver,
            1
        );
        assert_eq!(geometry.query_filter_bits(0x0400_0000_0000_13f4), 0x1_0000);
        assert!(
            geometry
                .cast(
                    0x0400_0000_0000_13f4,
                    [10.0, 0.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                    [10.0, 0.0, -4.0],
                    [0.0, 0.0, 1.0],
                    10.0,
                    0.25,
                    None,
                    0,
                    false,
                    true,
                )
                .is_none()
        );
        let without_receiver = |hostile| {
            geometry.cast(
                0x0400_0000_0000_13f5,
                [10.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
                [10.0, 0.0, -4.0],
                [0.0, 0.0, 1.0],
                10.0,
                0.25,
                None,
                0,
                true,
                hostile,
            )
        };
        assert_eq!(without_receiver(true).unwrap().receiver, 13);
        assert!(without_receiver(false).is_none());
    }
}
