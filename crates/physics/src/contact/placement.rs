//! Scene queries used by the native placement selectors, separate from mover
//! probes: a sphere or translated-segment sweep, a capsule-overlap distance
//! test and the ground faces around a hit.

use super::{
    gjk::{
        PointSetSize, SimplexCache, gjk,
        sweep::{
            CastOptions, CastShape, MeshProbe, ShapeHit, mesh_sweep_with_initial, scene_shape_cast,
        },
    },
    math::{ContactFrame, Vec3, add, cross, dot, rotate, scale, sub},
    mesh::ContactBounds,
    round::{Capsule, RoundShape, capsule_capsule, capsule_sphere},
    triangle::SKIN,
    world::{ContactWorld, SceneCast, SceneFilter, StaticGeometry, cast::cast_shape},
};

#[derive(Clone, Copy, Debug)]
pub struct PlacementQueryHit {
    pub hit: ShapeHit,
    pub shape: u32,
    pub surface: u32,
}

/// The selector's SSE Newton refinement, whose rounding differs from the
/// contact solver's algebraically equivalent normalization.
pub fn selector_normalize(vector: Vec3) -> Vec3 {
    let squared = super::math::dot(vector, vector);
    let estimate = lucy_simd::reciprocal_sqrt_estimate(squared);
    let factor = (3.0 - (estimate * estimate) * squared) * (estimate * 0.5);
    vector.map(|lane| lane * factor)
}

impl ContactWorld {
    /// A sphere's scene cast. The caller supplies the effective category for
    /// each proxy (map category for static map, body category for entities).
    pub fn placement_sweep(
        &self,
        start: Vec3,
        end: Vec3,
        radius: f32,
        category: impl Fn(u32) -> u16,
    ) -> Result<Option<PlacementQueryHit>, PointSetSize> {
        self.placement_segment_sweep(start, end, [0.0; 3], radius, category)
    }

    /// `0x7FF789BAE800`'s query kind 2: the sphere cast's probe extended by
    /// `segment` from its centre (zero: the plain sphere).
    pub fn placement_segment_sweep(
        &self,
        start: Vec3,
        end: Vec3,
        segment: Vec3,
        radius: f32,
        category: impl Fn(u32) -> u16,
    ) -> Result<Option<PlacementQueryHit>, PointSetSize> {
        let points = [segment];
        let points = if segment == [0.0; 3] {
            &[]
        } else {
            &points[..]
        };
        self.placement_points_sweep(start, end, points, radius, category)
    }

    /// The sweep of the hull of the moving point and `points`, which are
    /// from it (query `+0x1A8`).
    pub fn placement_points_sweep(
        &self,
        start: Vec3,
        end: Vec3,
        points: &[Vec3],
        radius: f32,
        category: impl Fn(u32) -> u16,
    ) -> Result<Option<PlacementQueryHit>, PointSetSize> {
        let bounds = points_sweep_bounds(start, end, points, radius);
        let mut best: Option<PlacementQueryHit> = None;
        for id in self.query(bounds) {
            let mask = category(id);
            if mask == 0 {
                continue;
            }
            let shape = &self.shapes()[id as usize];
            let limit = best.map_or(1.0, |hit| hit.hit.fraction);
            if let Some((hit, surface)) = geometry_points_sweep(
                shape.geometry(),
                shape.frame(),
                shape.properties(),
                [start, end],
                points,
                radius,
                mask,
                limit,
            )? {
                best = Some(PlacementQueryHit {
                    hit,
                    shape: id,
                    surface,
                });
            }
        }
        Ok(best)
    }

    /// [`placement_geometry_ground`] on the proxy a cast of this world met.
    #[allow(clippy::too_many_arguments)]
    pub fn placement_ground(
        &self,
        shape: u32,
        point: Vec3,
        normal: Vec3,
        surface: u32,
        radius: f32,
        allow_no_ground: bool,
        category: u16,
    ) -> Option<bool> {
        let shape = self.shapes().get(shape as usize)?;
        placement_geometry_ground(
            shape.geometry(),
            shape.frame(),
            point,
            normal,
            surface,
            radius,
            allow_no_ground,
            category,
        )
    }

    /// Capsule overlap uses distance, not a zero-length mover sweep. The
    /// authored capsule radius is not clamped to the mover's skin.
    pub fn placement_overlap(
        &self,
        a: Vec3,
        b: Vec3,
        radius: f32,
        category: impl Fn(u32) -> u16,
    ) -> Result<Option<u32>, PointSetSize> {
        let bounds = ContactBounds {
            low: std::array::from_fn(|k| a[k].min(b[k]) - radius - SKIN),
            high: std::array::from_fn(|k| a[k].max(b[k]) + radius + SKIN),
        };
        for id in self.query(bounds) {
            let mask = category(id);
            if mask == 0 {
                continue;
            }
            let shape = &self.shapes()[id as usize];
            let frame = shape.frame().unwrap_or(ContactFrame::IDENTITY);
            let capsule = [frame.local(a), frame.local(b)];
            let overlaps = |points: &[Vec3], padding: f32| -> Result<bool, PointSetSize> {
                let reach = radius + padding;
                Ok(gjk(
                    points,
                    &capsule,
                    SimplexCache::EMPTY,
                    Some(f64::from(reach)),
                )?
                .distance
                    <= reach)
            };
            let found = match shape.geometry() {
                StaticGeometry::Mesh(mesh) => {
                    let low =
                        std::array::from_fn(|k| capsule[0][k].min(capsule[1][k]) - radius - SKIN);
                    let high =
                        std::array::from_fn(|k| capsule[0][k].max(capsule[1][k]) + radius + SKIN);
                    let mut found = false;
                    for number in mesh.query(low, high, mask) {
                        if overlaps(
                            mesh.triangle(number).expect("queried triangle").corners(),
                            SKIN,
                        )? {
                            found = true;
                            break;
                        }
                    }
                    found
                }
                StaticGeometry::Hull(hull) => overlaps(&hull.vertices, SKIN)?,
                // The native round-pair dispatch uses segment closest
                // points (CD6970/CD7300), not convex-hull GJK. In particular,
                // an axis through a sphere's centre has zero search direction;
                // GJK's TinyDirection exit restores its previous simplex and
                // is not the round overlap test.
                StaticGeometry::Round {
                    shape: RoundShape::Capsule(obstacle),
                    ..
                } => !capsule_capsule(
                    Capsule {
                        a: capsule[0],
                        b: capsule[1],
                        radius,
                    },
                    *obstacle,
                )
                .points()
                .is_empty(),
                StaticGeometry::Round {
                    shape: RoundShape::Sphere(sphere),
                    ..
                } => !capsule_sphere(
                    Capsule {
                        a: capsule[0],
                        b: capsule[1],
                        radius,
                    },
                    *sphere,
                )
                .points()
                .is_empty(),
            };
            if found {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
}

/// The bounds a sphere (or a segment with a radius) sweeps.
pub fn sweep_bounds(start: Vec3, end: Vec3, segment: Vec3, radius: f32) -> ContactBounds {
    points_sweep_bounds(start, end, &[segment], radius)
}

/// The bounds the hull of a moving point and `points` with a radius sweeps.
pub fn points_sweep_bounds(start: Vec3, end: Vec3, points: &[Vec3], radius: f32) -> ContactBounds {
    let extent = radius + SKIN;
    let least = |k: usize| {
        points
            .iter()
            .fold(0.0, |least: f32, point| least.min(point[k]))
    };
    let most = |k: usize| {
        points
            .iter()
            .fold(0.0, |most: f32, point| most.max(point[k]))
    };
    ContactBounds {
        low: std::array::from_fn(|k| start[k].min(end[k]) + least(k) - extent),
        high: std::array::from_fn(|k| start[k].max(end[k]) + most(k) + extent),
    }
}

/// One shape's cast by `[start, end, segment]`: the hit with its property
/// dword (a mesh's from the triangle it met, a solid's `properties`). A
/// probe that starts touching hits at fraction 0: the scene query's
/// constructor sets that byte (`0x7FF789AFC716`, query +0x19A, read at
/// `0x7FF789AFF385`), and no placement routine clears it. The selector's
/// support check needs it: its ball of 0.1 m starts 0.1 m over the floor.
/// A point's probe takes the sphere kernels, a segment's the convex ones
/// (`0x7FF789CDBA70`).
pub fn geometry_segment_sweep(
    geometry: &StaticGeometry,
    frame: Option<ContactFrame>,
    properties: u32,
    [start, end, segment]: [Vec3; 3],
    radius: f32,
    category: u16,
    max_fraction: f32,
) -> Result<Option<(ShapeHit, u32)>, PointSetSize> {
    let points = [segment];
    let points = if segment == [0.0; 3] {
        &[]
    } else {
        &points[..]
    };
    geometry_points_sweep(
        geometry,
        frame,
        properties,
        [start, end],
        points,
        radius,
        category,
        max_fraction,
    )
}

/// The most points beside the moving one a query brings (the triangle under
/// a shockwave's front, `crate::shock_front`).
const MOST_POINTS: usize = 3;

/// [`geometry_segment_sweep`] of the hull of the moving point and `points`.
#[allow(clippy::too_many_arguments)]
pub fn geometry_points_sweep(
    geometry: &StaticGeometry,
    frame: Option<ContactFrame>,
    properties: u32,
    [start, end]: [Vec3; 2],
    points: &[Vec3],
    radius: f32,
    category: u16,
    max_fraction: f32,
) -> Result<Option<(ShapeHit, u32)>, PointSetSize> {
    if geometry.mask() & category == 0 {
        return Ok(None);
    }
    let found = if points.is_empty() {
        let query = SceneCast {
            start,
            end,
            radius,
            // The caller admitted this shape; the kernel reads only the
            // categories its triangles must share.
            filter: SceneFilter {
                mask: category,
                bodies: u16::MAX,
                group: 0,
                skip_mask: false,
            },
            hit_initial_overlap: true,
        };
        cast_shape(geometry, frame, query, max_fraction)?
    } else {
        let mut hull = [[0.0; 3]; 1 + MOST_POINTS];
        hull.get_mut(1..=points.len())
            .ok_or(PointSetSize)?
            .copy_from_slice(points);
        let points = &hull[..=points.len()];
        let frame = frame.unwrap_or(ContactFrame::IDENTITY);
        let point;
        let capsule;
        let (obstacle, padding): (&[Vec3], f32) = match geometry {
            StaticGeometry::Mesh(mesh) => {
                let probe = MeshProbe {
                    points,
                    radius,
                    start,
                    end,
                    category,
                };
                let hit = mesh_sweep_with_initial(mesh, frame, probe, max_fraction, true)?;
                return Ok(hit.map(|hit| {
                    let properties = mesh.properties(hit.triangle).expect("cast triangle");
                    (hit.hit, properties)
                }));
            }
            StaticGeometry::Hull(hull) => (&hull.vertices, SKIN),
            StaticGeometry::Round {
                shape: RoundShape::Sphere(sphere),
                ..
            } => {
                point = [sphere.center];
                (&point, sphere.radius)
            }
            StaticGeometry::Round {
                shape: RoundShape::Capsule(round),
                ..
            } => {
                capsule = [round.a, round.b];
                (&capsule, round.radius)
            }
        };
        scene_shape_cast(
            CastShape {
                points: obstacle,
                radius: padding,
                frame: Some(frame.into()),
            },
            CastShape {
                points,
                radius: radius.max(SKIN),
                frame: Some(
                    ContactFrame {
                        translation: start,
                        ..ContactFrame::IDENTITY
                    }
                    .into(),
                ),
            },
            CastOptions {
                translation: sub(end, start),
                max_fraction,
                hit_touching: true,
                shrink: false,
            },
        )?
        .map(|hit| (hit, None))
    };
    Ok(found.map(|(hit, triangle)| {
        let properties = match (geometry, triangle) {
            (StaticGeometry::Mesh(mesh), Some(number)) => {
                mesh.properties(number).expect("cast triangle")
            }
            _ => properties,
        };
        (hit, properties)
    }))
}

/// Whether the hit stands on ground (`0x7FF789BB5550`), on the shape it met,
/// in that shape's frame: a mesh's faces within `radius` decide it, since a
/// rounded edge's sweep normal can't; a solid's hit normal does.
/// A category mismatch is rejected before either the mesh or solid dispatch.
#[allow(clippy::too_many_arguments)]
pub fn placement_geometry_ground(
    geometry: &StaticGeometry,
    frame: Option<ContactFrame>,
    point: Vec3,
    normal: Vec3,
    surface: u32,
    radius: f32,
    allow_no_ground: bool,
    category: u16,
) -> Option<bool> {
    if geometry.mask() & category == 0 {
        return Some(false);
    }
    let StaticGeometry::Mesh(mesh) = geometry else {
        return Some(normal[1] > 0.719_34 && (allow_no_ground || surface & 0x10000 == 0));
    };
    let frame = frame.unwrap_or(ContactFrame::IDENTITY);
    let local = frame.local(point);
    let raised = frame.local(add(point, [0.0, radius, 0.0]));
    let conjugate = [
        -frame.rotation[0],
        -frame.rotation[1],
        -frame.rotation[2],
        frame.rotation[3],
    ];
    let up = rotate(conjugate, [0.0, 1.0, 0.0]);
    let low = local.map(|lane| lane - radius);
    let high = local.map(|lane| lane + radius);
    let mut nearest = 1000.0;
    let mut valid = false;
    let mut any = false;
    for number in mesh.query(low, high, category) {
        any = true;
        let triangle = mesh.triangle(number)?;
        if triangle.mask & 0x18 == 0 {
            continue;
        }
        let closest = placement_triangle_point(*triangle.corners(), raised);
        let delta = sub(raised, closest);
        let squared = dot(delta, delta);
        let limit = if valid {
            nearest - 0.000_011_920_929
        } else {
            nearest + 0.000_011_920_929
        };
        if squared > limit {
            continue;
        }
        let [a, b, c] = *triangle.corners();
        // BB5550's SSE Newton sequence is the contact normalization,
        // not the placement selector's distinct normalization product.
        let axis = cross(sub(b, a), sub(c, a));
        let length = dot(axis, axis);
        if length <= 1.175_494_4e-36 {
            valid = false;
            continue;
        }
        let steepness = dot(super::math::native_normalize(axis), up);
        let ground = if steepness > 0.719_34 {
            true
        } else if steepness < 0.000_011_920_929 {
            continue;
        } else {
            false
        };
        valid = ground && (allow_no_ground || triangle.surface & 1 == 0);
        if ground {
            nearest = squared;
        }
    }
    Some(if any {
        valid
    } else {
        normal[1] > 0.719_34 && (allow_no_ground || surface & 0x10000 == 0)
    })
}

/// CD8230, including its RCPPS/Newton barycentric weights and feature order.
fn placement_triangle_point([a, b, c]: [Vec3; 3], point: Vec3) -> Vec3 {
    let [pa, pb, pc] = [a, b, c].map(|vertex| sub(vertex, point));
    let ab = sub(pb, pa);
    let ac = sub(pc, pa);
    let bc = sub(pc, pb);
    let ab_start = -dot(ab, pa);
    let ab_end = dot(ab, pb);
    let ac_start = -dot(ac, pa);
    let ac_end = dot(ac, pc);
    let bc_start = -dot(bc, pb);
    let bc_end = dot(bc, pc);
    let normal = cross(ab, ac);
    let face_a = dot(cross(pb, pc), normal);
    let face_b = dot(cross(pc, pa), normal);
    let face_c = dot(cross(pa, pb), normal);
    let reciprocal = |value: f32| {
        if value.abs() > 1.175_494_4e-36 {
            let estimate = lucy_simd::reciprocal_estimate(value);
            (2.0 - estimate * value) * estimate
        } else {
            0.0
        }
    };
    if ab_start <= 0.0 && ac_start <= 0.0 {
        return a;
    }
    if ab_end <= 0.0 && bc_start <= 0.0 {
        return b;
    }
    if ac_end <= 0.0 && bc_end <= 0.0 {
        return c;
    }
    if ab_end > 0.0 && ab_start > 0.0 && face_c <= 0.0 {
        let r = reciprocal(ab_start + ab_end);
        return add(scale(b, r * ab_start), scale(a, r * ab_end));
    }
    if ac_end > 0.0 && ac_start > 0.0 && face_b <= 0.0 {
        let r = reciprocal(ac_start + ac_end);
        return add(scale(c, r * ac_start), scale(a, r * ac_end));
    }
    if bc_end > 0.0 && bc_start > 0.0 && face_a <= 0.0 {
        let r = reciprocal(bc_start + bc_end);
        return add(scale(c, r * bc_start), scale(b, r * bc_end));
    }
    let r = reciprocal((face_b + face_a) + face_c);
    add(
        add(scale(b, r * face_b), scale(a, r * face_a)),
        scale(c, r * face_c),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contact::{math::native_normalize, round::Sphere, world::StaticShape};

    fn world() -> ContactWorld {
        ContactWorld::new(vec![
            StaticShape::new(
                StaticGeometry::Round {
                    shape: RoundShape::Sphere(Sphere {
                        center: [0.0; 3],
                        radius: 0.5,
                    }),
                    mask: 1,
                },
                None,
                1,
            )
            .unwrap(),
            StaticShape::new(
                StaticGeometry::Round {
                    shape: RoundShape::Sphere(Sphere {
                        center: [2.0, 0.0, 0.0],
                        radius: 0.5,
                    }),
                    mask: 2,
                },
                None,
                0x8123,
            )
            .unwrap(),
        ])
        .unwrap()
    }

    #[test]
    fn filtered_scene_cast_keeps_native_proxy_and_highword_flags() {
        let world = world();
        let hit = world
            .placement_sweep([-2.0, 0.0, 0.0], [4.0, 0.0, 0.0], 0.0, |id| {
                if id == 0 { 0 } else { 2 }
            })
            .unwrap()
            .unwrap();
        assert_eq!(hit.shape, 1);
        assert_eq!(hit.surface, 0x8123_0000);
        assert_eq!(hit.hit.point, [1.5, 0.0, 0.0]);
        // On this CPU: the ray's direction, normalised, first misses the
        // sphere's centre by a rounding, then the normal is normalised from
        // the centre to the point it reached.
        let direction = native_normalize([6.0, 0.0, 0.0])[0];
        let closest = 4.0 * direction;
        let miss = direction * closest - 4.0;
        let distance = closest - (0.25 - miss * miss).sqrt();
        assert_eq!(
            hit.hit.normal,
            native_normalize([direction * distance - 4.0, 0.0, 0.0])
        );
    }

    #[test]
    fn clearance_is_a_capsule_distance_test_and_does_not_grow_small_radii() {
        let world = world();
        let mask = |id| if id == 0 { 1 } else { 0 };
        assert_eq!(
            world
                .placement_overlap([0.0, 0.0, -2.0], [0.0, 0.0, 2.0], 0.001, mask)
                .unwrap(),
            Some(0)
        );
        assert_eq!(
            world
                .placement_overlap([0.502, 0.0, -2.0], [0.502, 0.0, 2.0], 0.001, mask)
                .unwrap(),
            None
        );
        assert_eq!(
            world
                .placement_overlap([0.5005, 0.0, -2.0], [0.5005, 0.0, 2.0], 0.001, mask)
                .unwrap(),
            Some(0)
        );
        assert_eq!(
            world
                .placement_overlap([0.0; 3], [0.0; 3], 1.0, |_| 0)
                .unwrap(),
            None
        );
    }

    #[test]
    fn swept_segment_hits_a_round_obstacle_that_its_origin_sphere_misses() {
        let world = world();
        let mask = |id| if id == 0 { 1 } else { 0 };
        assert!(
            world
                .placement_sweep([2.0, 1.0, 0.0], [2.0, -1.0, 0.0], 0.1, mask)
                .unwrap()
                .is_none()
        );
        let hit = world
            .placement_segment_sweep(
                [2.0, 1.0, 0.0],
                [2.0, -1.0, 0.0],
                [-2.0, 0.0, 0.0],
                0.1,
                mask,
            )
            .unwrap()
            .unwrap();
        assert_eq!(hit.shape, 0);
        assert!(0.0 < hit.hit.fraction && hit.hit.fraction < 1.0);
        assert!(
            world
                .placement_segment_sweep(
                    [2.0, 1.0, 0.0],
                    [2.0, -1.0, 0.0],
                    [-2.0, 0.0, 0.0],
                    0.1,
                    |_| 0,
                )
                .unwrap()
                .is_none()
        );
        assert!(
            world
                .placement_segment_sweep(
                    [2.0, 1.0, 0.0],
                    [2.0, -1.0, 0.0],
                    [-2.0, 0.0, 0.0],
                    0.1,
                    |id| if id == 0 { 2 } else { 0 },
                )
                .unwrap()
                .is_none()
        );
    }

    /// `1571`'s support check: a ball of 0.1 m from 0.1 m over the floor to
    /// 0.15 m under it.
    #[test]
    fn a_sweep_that_starts_touching_hits_at_once() {
        use crate::collision::cache::{Mesh, Triangle};
        use crate::contact::mesh::ContactMesh;
        let floor = ContactMesh::new(
            Mesh {
                vertices: vec![[-2.0, 0.0, -2.0], [0.0, 0.0, 2.0], [2.0, 0.0, -2.0]],
                triangles: vec![Triangle {
                    corners: [0, 1, 2],
                    wings: [-1; 3],
                    mask: 0x18,
                    surface: 0,
                    material: 0,
                }],
                nodes: Vec::new(),
                body: 1,
            },
            [1.0; 3],
            0x18,
        )
        .unwrap();
        let floor = ContactWorld::new(vec![
            StaticShape::new(StaticGeometry::Mesh(std::sync::Arc::new(floor)), None, 0).unwrap(),
        ])
        .unwrap();
        let fraction = |world: &ContactWorld, from: f32, to: f32, segment| {
            world
                .placement_segment_sweep([0.0, from, 0.0], [0.0, to, 0.0], segment, 0.1, |_| 0x1F)
                .unwrap()
                .map(|hit| hit.hit.fraction)
        };
        for segment in [[0.0; 3], [0.0, 0.0, 0.5]] {
            assert_eq!(fraction(&floor, 0.1, -0.15, segment), Some(0.0));
            // 0.4 m up it falls 0.3 of the 0.55 m first.
            let fell = fraction(&floor, 0.4, -0.15, segment).unwrap();
            assert!((fell - 0.3 / 0.55).abs() < 0.01, "{fell}");
            assert_eq!(fraction(&floor, 0.4, 0.2, segment), None);
        }
        // Inside a solid too: the 0.5 m sphere at the origin.
        assert_eq!(fraction(&world(), 0.3, -0.3, [0.0; 3]), Some(0.0));
    }

    #[test]
    fn nearby_mesh_face_not_the_sweeps_rounded_normal_decides_ground() {
        use crate::collision::cache::{Mesh, Triangle};
        use crate::contact::mesh::ContactMesh;
        for surface in [0, 1] {
            let mesh = ContactMesh::new(
                Mesh {
                    vertices: vec![[-2.0, 0.0, -2.0], [0.0, 0.0, 2.0], [2.0, 0.0, -2.0]],
                    triangles: vec![Triangle {
                        corners: [0, 1, 2],
                        wings: [-1; 3],
                        mask: 0x18,
                        surface,
                        material: 0,
                    }],
                    nodes: Vec::new(),
                    body: 1,
                },
                [1.0; 3],
                0x18,
            )
            .unwrap();
            let world = ContactWorld::new(vec![
                StaticShape::new(StaticGeometry::Mesh(std::sync::Arc::new(mesh)), None, 0).unwrap(),
            ])
            .unwrap();
            assert_eq!(
                world.placement_ground(
                    0,
                    [0.0; 3],
                    [1.0, 0.0, 0.0],
                    u32::from(surface) << 16,
                    0.1,
                    false,
                    0x18,
                ),
                Some(surface == 0)
            );
            assert_eq!(
                world.placement_ground(
                    0,
                    [0.0; 3],
                    [1.0, 0.0, 0.0],
                    u32::from(surface) << 16,
                    0.1,
                    true,
                    0x18,
                ),
                Some(true)
            );
            for segment in [[0.0; 3], [0.1, 0.0, 0.0]] {
                let hit = world
                    .placement_segment_sweep(
                        [0.0, 1.0, 0.0],
                        [0.0, -1.0, 0.0],
                        segment,
                        0.1,
                        |_| 0x18,
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(hit.surface, u32::from(surface) << 16);
            }
            // The face's category isn't the query's: no ground.
            assert_eq!(
                world.placement_ground(0, [0.0; 3], [0.0, 1.0, 0.0], 0, 0.1, true, 1),
                Some(false)
            );
        }
    }
}
