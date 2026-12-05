//! Single-point scene casts from D05490's native primitive dispatch.
//!
//! CECE40 / CE9A00 use analytic rays through local radius 0.005;
//! larger probes use CDBA70, with the native 0.01 proxy radii. Round
//! obstacles use the analytic CEC7F0 / CEBEB0 kernels at every radius.

use super::{SceneCast, StaticGeometry};
use crate::contact::gjk::PointSetSize;
use crate::contact::gjk::sweep::{
    CastOptions, CastShape, MeshProbe, ShapeHit, mesh_sweep_with_initial, scene_shape_cast,
};
use crate::contact::math::{
    ContactFrame, TINY, Vec3, add, cross, dot, maxps, minps, mul, native_normalize as normalize,
    rotate, scale, sub,
};
use crate::contact::mesh::ContactMesh;
use crate::contact::round::{Capsule, RoundShape, Sphere};
use crate::contact::triangle::{SKIN, TOUCH};

pub(crate) fn cast_shape(
    geometry: &StaticGeometry,
    frame: Option<ContactFrame>,
    query: SceneCast,
    max_fraction: f32,
) -> Result<Option<(ShapeHit, Option<u32>)>, PointSetSize> {
    let frame = frame.unwrap_or(ContactFrame::IDENTITY);
    let start = frame.local(query.start);
    let end = frame.local(query.end);
    let local_hit = match geometry {
        StaticGeometry::Mesh(mesh) => {
            let inverse = mesh.inverse_scale();
            if query.radius * inverse[0] > TOUCH {
                return Ok(mesh_sweep_with_initial(
                    mesh,
                    frame,
                    MeshProbe {
                        points: &[[0.0; 3]],
                        radius: query.radius,
                        start: query.start,
                        end: query.end,
                        category: query.filter.mask,
                    },
                    max_fraction,
                    query.hit_initial_overlap,
                )?
                .map(|hit| (hit.hit, Some(hit.triangle))));
            }
            let mesh_scale = mesh.scale();
            let place = |mut hit: ShapeHit, triangle: u32| {
                hit.point = frame.place(mul(hit.point, mesh_scale));
                // CF42D9 scales the point, but CF4334..CF4394 only
                // rotates the raw normal: no inverse-transpose scale.
                hit.normal = rotate(frame.rotation, hit.normal);
                (hit, Some(triangle))
            };
            if !mesh.nodes().is_empty() {
                let start = mul(start, inverse);
                let end = mul(end, inverse);
                return Ok(bvh_ray(mesh, start, end, query.filter.mask, max_fraction)
                    .map(|(hit, triangle)| place(hit, triangle)));
            }
            // A mesh without its BVH (filtered movement-cache triangles):
            // triangles in number order. Candidate boxes use the mesh's
            // scaled vertices; the analytic kernel uses its raw vertices.
            let low = std::array::from_fn(|k| f64::from(minps(start[k], end[k])));
            let high = std::array::from_fn(|k| f64::from(maxps(start[k], end[k])));
            let start = mul(start, inverse);
            let end = mul(end, inverse);
            let translation = sub(end, start);
            let mut limit = max_fraction;
            let mut nearest = None;
            for triangle in mesh.query_precise(low, high, query.filter.mask) {
                let corners = mesh
                    .raw_corners(triangle)
                    .expect("mesh query returned a valid face");
                if let Some(hit) = triangle_ray(corners, start, translation, limit) {
                    limit = hit.fraction;
                    nearest = Some(place(hit, triangle));
                }
            }
            return Ok(nearest);
        }
        StaticGeometry::Hull(hull) if query.radius > TOUCH => {
            let point = [[0.0; 3]];
            return Ok(scene_shape_cast(
                CastShape {
                    points: &hull.vertices,
                    radius: SKIN,
                    frame: Some(frame.into()),
                },
                CastShape {
                    points: &point,
                    radius: maxps(SKIN, query.radius),
                    frame: Some(
                        ContactFrame {
                            translation: query.start,
                            ..ContactFrame::IDENTITY
                        }
                        .into(),
                    ),
                },
                CastOptions {
                    translation: sub(query.end, query.start),
                    max_fraction,
                    hit_touching: query.hit_initial_overlap,
                    shrink: false,
                },
            )?
            .map(|hit| (hit, None)));
        }
        StaticGeometry::Hull(hull) => hull_ray(
            &hull.planes,
            start,
            sub(end, start),
            max_fraction,
            query.hit_initial_overlap,
        ),
        StaticGeometry::Round {
            shape: RoundShape::Sphere(sphere),
            ..
        } => sphere_cast(
            *sphere,
            start,
            sub(end, start),
            query.radius,
            max_fraction,
            query.hit_initial_overlap,
        ),
        StaticGeometry::Round {
            shape: RoundShape::Capsule(capsule),
            ..
        } => capsule_cast(
            *capsule,
            start,
            sub(end, start),
            query.radius,
            max_fraction,
            query.hit_initial_overlap,
        ),
    };
    Ok(local_hit.map(|hit| {
        (
            ShapeHit {
                point: frame.place(hit.point),
                normal: rotate(frame.rotation, hit.normal),
                ..hit
            },
            None,
        )
    }))
}

/// `0x7FF789CF3B20`'s walk of a mesh's native BVH for a point ray (no
/// support points, radius 0): `start`/`end` in the mesh's raw (inverse
/// scaled) space. A node is skipped when the query's categories miss its
/// mask, when its box misses the segment's box up to the best fraction so
/// far (sign bits of `hi - low` and `high - lo`), or by the segment/box
/// separating axes; an inner node pushes its children so that the first
/// (the next node) is visited first when the ray runs up its split axis,
/// the second (`index` nodes on) otherwise; a leaf casts its triangles in
/// stored order, each admitted triangle with the best fraction so far as
/// its inclusive limit (CECE40), so a later equal hit replaces the earlier.
fn bvh_ray(
    mesh: &ContactMesh,
    start: Vec3,
    end: Vec3,
    mask: u16,
    max_fraction: f32,
) -> Option<(ShapeHit, u32)> {
    let nodes = mesh.nodes();
    let direction = sub(end, start);
    let size = direction.map(|lane| maxps(0.0 - lane, lane));
    let segment = |fraction: f32| {
        let reach = add(scale(direction, fraction), start);
        (minps3(start, reach), maxps3(start, reach))
    };
    let mut limit = max_fraction;
    let (mut low, mut high) = segment(limit);
    let mut nearest = None;
    let mut stack = vec![0usize];
    while let Some(index) = stack.pop() {
        let node = nodes[index];
        if mask & node.mask == 0 {
            continue;
        }
        if (0..3).any(|k| {
            (high[k] - node.low[k]).is_sign_negative() || (node.high[k] - low[k]).is_sign_negative()
        }) {
            continue;
        }
        let half: Vec3 = std::array::from_fn(|k| (node.high[k] - node.low[k]) * 0.5);
        let centre: Vec3 = std::array::from_fn(|k| start[k] - (node.high[k] + node.low[k]) * 0.5);
        let [d, c, h, a] = [direction, centre, half, size];
        let axes = [
            d[2] * c[1] - c[2] * d[1],
            d[0] * c[2] - c[0] * d[2],
            d[1] * c[0] - c[1] * d[0],
        ];
        let extents = [
            h[1] * a[2] + h[2] * a[1],
            h[2] * a[0] + h[0] * a[2],
            h[0] * a[1] + h[1] * a[0],
        ];
        if (0..3).any(|k| 0.0 < maxps(0.0 - axes[k], axes[k]) - extents[k]) {
            continue;
        }
        if node.count == 0 {
            let (first, second) = (index + 1, index + node.index as usize);
            if 0.0 < direction[usize::from(node.axis)] {
                stack.extend([second, first]);
            } else {
                stack.extend([first, second]);
            }
            continue;
        }
        for number in node.index as u32..node.index as u32 + u32::from(node.count) {
            let triangle = mesh
                .raw_triangle(number)
                .expect("the cache checked BVH leaf ranges");
            if mask & triangle.mask == 0 {
                continue;
            }
            let corners = mesh
                .raw_corners(number)
                .expect("the cache checked triangle corners");
            if let Some(hit) = triangle_ray(corners, start, direction, limit) {
                limit = hit.fraction;
                (low, high) = segment(limit);
                nearest = Some((hit, number));
            }
        }
    }
    nearest
}

fn minps3(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|k| minps(a[k], b[k]))
}

fn maxps3(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|k| maxps(a[k], b[k]))
}

fn triangle_ray(
    [a, b, c]: [Vec3; 3],
    start: Vec3,
    translation: Vec3,
    max_fraction: f32,
) -> Option<ShapeHit> {
    let [va, vb, vc] = [a, b, c].map(|point| sub(point, start));
    if minps(
        minps(
            dot(cross(vc, vb), translation),
            dot(cross(va, vc), translation),
        ),
        dot(cross(vb, va), translation),
    ) < 0.0
    {
        return None;
    }
    let normal = cross(sub(b, a), sub(c, a));
    let denominator = -dot(normal, translation);
    if denominator < f32::EPSILON {
        return None;
    }
    let fraction = -dot(normal, va) / denominator;
    (0.0 <= fraction && fraction <= max_fraction).then(|| ShapeHit {
        point: add(scale(translation, fraction), start),
        normal: normalize(normal),
        fraction,
    })
}

fn hull_ray(
    planes: &[[f32; 4]],
    start: Vec3,
    translation: Vec3,
    mut exit: f32,
    hit_initial: bool,
) -> Option<ShapeHit> {
    let mut entry = 0.0;
    let mut normal = None;
    for &[x, y, z, offset] in planes {
        let axis = [x, y, z];
        let distance = offset - dot(axis, start);
        let speed = dot(axis, translation);
        if (speed * speed + speed * speed) + speed * speed > TINY {
            if speed < 0.0 && distance < speed * entry {
                normal = Some(axis);
                entry = distance / speed;
            } else if speed > 0.0 && distance < speed * exit {
                exit = distance / speed;
            }
        } else if distance < 0.0 {
            return None;
        }
        if exit < entry {
            return None;
        }
    }
    if let Some(normal) = normal {
        Some(ShapeHit {
            point: add(scale(translation, entry), start),
            normal,
            fraction: entry,
        })
    } else if hit_initial && !planes.is_empty() {
        Some(ShapeHit {
            point: start,
            normal: unit_or_zero(scale(translation, -1.0)),
            fraction: 0.0,
        })
    } else {
        None
    }
}

fn unit_or_zero(vector: Vec3) -> Vec3 {
    if dot(vector, vector) > TINY {
        normalize(vector)
    } else {
        vector
    }
}

fn initial_hit(start: Vec3, translation: Vec3, enabled: bool) -> Option<ShapeHit> {
    enabled.then(|| ShapeHit {
        point: start,
        normal: unit_or_zero(translation),
        fraction: 0.0,
    })
}

fn sphere_cast(
    sphere: Sphere,
    start: Vec3,
    translation: Vec3,
    radius: f32,
    max_fraction: f32,
    hit_initial: bool,
) -> Option<ShapeHit> {
    let offset = sub(start, sphere.center);
    let total = sphere.radius + radius;
    let square = total * total;
    if dot(offset, offset) < square {
        return initial_hit(start, translation, hit_initial);
    }
    let speed_sq = dot(translation, translation);
    if speed_sq <= TINY {
        return None;
    }
    let speed = speed_sq.sqrt();
    let direction = normalize(translation);
    let closest = -dot(direction, offset);
    let gap = add(scale(direction, closest), offset);
    let gap_sq = dot(gap, gap);
    if square < gap_sq {
        return None;
    }
    let distance = closest - (square - gap_sq).sqrt();
    if distance < 0.0 || max_fraction * speed < distance {
        return None;
    }
    let gap = add(scale(direction, distance), offset);
    let normal = if dot(gap, gap) > TINY {
        normalize(gap)
    } else {
        scale(direction, -1.0)
    };
    // CEC7F0+0x5AC uses RCPPS, not a correctly rounded division seed.
    let reciprocal = lucy_simd::reciprocal_estimate(speed);
    Some(ShapeHit {
        point: add(scale(normal, sphere.radius), sphere.center),
        normal,
        fraction: minps(
            ((2.0 - reciprocal * speed) * reciprocal) * distance,
            max_fraction,
        ),
    })
}

fn capsule_cast(
    capsule: Capsule,
    start: Vec3,
    translation: Vec3,
    radius: f32,
    max_fraction: f32,
    hit_initial: bool,
) -> Option<ShapeHit> {
    let segment = sub(capsule.b, capsule.a);
    let length_sq = dot(segment, segment);
    let sphere = |center| {
        sphere_cast(
            Sphere {
                center,
                radius: capsule.radius,
            },
            start,
            translation,
            radius,
            max_fraction,
            hit_initial,
        )
    };
    if length_sq <= TINY {
        return sphere(scale(add(capsule.a, capsule.b), 0.5));
    }
    let axis = normalize(segment);
    let length = length_sq.sqrt();
    let offset = sub(start, capsule.a);
    let along = dot(axis, offset);
    let total = capsule.radius + radius;
    let square = total * total;
    let radial = sub(offset, scale(axis, along));
    if dot(radial, radial) < square {
        let nearest = scale(axis, maxps(0.0, minps(along, length)));
        let gap = sub(offset, nearest);
        if dot(gap, gap) < square {
            return initial_hit(start, translation, hit_initial);
        }
        return sphere(add(capsule.a, nearest));
    }
    let speed_sq = dot(translation, translation);
    if speed_sq <= TINY {
        return None;
    }
    let speed = speed_sq.sqrt();
    let direction = normalize(translation);
    let axial_speed = dot(direction, axis);
    let determinant = 1.0 - axial_speed * axial_speed;
    if determinant < f32::EPSILON {
        return None;
    }
    let projected = dot(direction, offset);
    // CEBEB0+0x62A uses RCPPS for the cylinder determinant; the
    // final distance/speed fraction below is a real DIVPS (+0x812).
    let reciprocal = lucy_simd::reciprocal_estimate(determinant);
    let inverse = (2.0 - reciprocal * determinant) * reciprocal;
    let midpoint = (along * axial_speed - projected) * inverse;
    let nearest = sub(
        add(scale(direction, midpoint), offset),
        scale(axis, (along - projected * axial_speed) * inverse),
    );
    let nearest_sq = dot(nearest, nearest);
    if square < nearest_sq {
        return None;
    }
    let distance = midpoint - ((square - nearest_sq) * inverse).sqrt();
    let axial_hit = distance * axial_speed + along;
    if axial_hit < 0.0 {
        return sphere(capsule.a);
    }
    if length < axial_hit {
        return sphere(capsule.b);
    }
    if distance < 0.0 || max_fraction * speed < distance {
        return None;
    }
    let point = add(scale(direction, distance), offset);
    let radial = sub(point, scale(axis, axial_hit));
    let normal = if dot(radial, radial) > TINY {
        normalize(radial)
    } else {
        scale(direction, -1.0)
    };
    Some(ShapeHit {
        point: sub(add(capsule.a, point), scale(normal, radius)),
        normal,
        fraction: minps(distance / speed, max_fraction),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent scalar expectations use the actual CPU seed, as the
    // client does. Exact unit-vector literals are wrong after its single
    // float32 Newton step (and the raw tables differ between CPUs).
    fn gain(square: f32) -> f32 {
        let seed = lucy_simd::reciprocal_sqrt_estimate(square);
        (0.5 - (seed * seed) * (square * 0.5)) * seed + seed
    }

    fn reciprocal(value: f32) -> f32 {
        let seed = lucy_simd::reciprocal_estimate(value);
        (2.0 - seed * value) * seed
    }

    #[test]
    fn analytic_rays_keep_exact_faces_front_faces_and_endpoints() {
        let face = [[-1.0, -1.0, 2.0], [-1.0, 1.0, 2.0], [1.0, -1.0, 2.0]];
        let hit = triangle_ray(face, [0.0; 3], [0.0, 0.0, 2.0], 1.0).unwrap();
        assert_eq!(hit.point, [0.0, 0.0, 2.0]);
        assert_eq!(hit.normal, [0.0, 0.0, -4.0 * gain(16.0)]);
        assert_eq!(hit.fraction, 1.0);
        assert!(triangle_ray(face, [0.0, 0.0, 4.0], [0.0, 0.0, -4.0], 1.0).is_none());
        assert!(triangle_ray(face, [0.0; 3], [0.0, 0.0, 4.0], 0.49).is_none());
        let planes = [
            [1.0, 0.0, 0.0, 1.0],
            [-1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, -1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 2.5],
            [0.0, 0.0, -1.0, -1.5],
        ];
        let hit = hull_ray(&planes, [0.0; 3], [0.0, 0.0, 4.0], 1.0, false).unwrap();
        assert_eq!(hit.point, [0.0, 0.0, 1.5]);
        assert_eq!(hit.normal, [0.0, 0.0, -1.0]);
        assert_eq!(hit.fraction, 0.375);
        assert!(hull_ray(&planes, [0.0, 0.0, 2.0], [0.0, 0.0, 1.0], 1.0, false).is_none());
        let inside = hull_ray(&planes, [0.0, 0.0, 2.0], [0.0, 0.0, 1.0], 1.0, true).unwrap();
        assert_eq!(inside.fraction, 0.0);
        assert_eq!(inside.normal, [0.0, 0.0, -gain(1.0)]);
    }

    #[test]
    fn round_scene_casts_use_authored_radii_and_initial_overlap_policy() {
        let target = Sphere {
            center: [0.0, 0.0, 2.0],
            radius: 0.5,
        };
        let capsule = Capsule {
            a: [0.0, -1.0, 2.0],
            b: [0.0, 1.0, 2.0],
            radius: 0.5,
        };
        for radius in [0.0, 0.25] {
            let direction = 4.0 * gain(16.0);
            let closest = 2.0 * direction;
            let gap = direction * closest - 2.0;
            let total = 0.5 + radius;
            let distance = closest - (total * total - gap * gap).sqrt();
            let gap = direction * distance - 2.0;
            let normal = gap * gain(gap * gap);
            let hit = sphere_cast(target, [0.0; 3], [0.0, 0.0, 4.0], radius, 1.0, false).unwrap();
            assert_eq!(hit.point, [0.0, 0.0, 2.0 + normal * 0.5]);
            assert_eq!(hit.normal, [0.0, 0.0, normal]);
            assert_eq!(hit.fraction, reciprocal(4.0) * distance);

            // Symmetric cylinder reduction of CEBEB0's native formulas.
            let axis = 2.0 * gain(4.0);
            let inverse = reciprocal(1.0);
            let midpoint = (2.0 * direction) * inverse;
            let nearest_y = 1.0 - axis * (axis * inverse);
            let nearest_z = -2.0 + midpoint * direction;
            let nearest_sq = nearest_y * nearest_y + nearest_z * nearest_z;
            let distance = midpoint - ((total * total - nearest_sq) * inverse).sqrt();
            let y = 1.0 - axis * axis;
            let z = -2.0 + distance * direction;
            let factor = gain(y * y + z * z);
            let normal = [0.0, y * factor, z * factor];
            let hit = capsule_cast(capsule, [0.0; 3], [0.0, 0.0, 4.0], radius, 1.0, false).unwrap();
            assert_eq!(hit.normal, normal);
            assert_eq!(
                hit.point,
                [0.0, -radius * normal[1], (2.0 + z) - radius * normal[2]]
            );
            assert_eq!(hit.fraction, distance / 4.0);
        }
        assert!(sphere_cast(target, target.center, [0.0, 0.0, 1.0], 0.25, 1.0, false).is_none());
        let hit = sphere_cast(target, target.center, [0.0, 0.0, 1.0], 0.25, 1.0, true).unwrap();
        assert_eq!(hit.point, target.center);
        assert_eq!(hit.normal, [0.0, 0.0, gain(1.0)]);
        assert_eq!(hit.fraction, 0.0);
    }

    #[test]
    fn nonuniform_mesh_scale_keeps_the_native_raw_normal() {
        use crate::collision::cache::{Mesh, Triangle};
        use crate::contact::mesh::ContactMesh;
        use crate::contact::world::SceneFilter;
        use std::sync::Arc;

        let mesh = ContactMesh::new(
            Mesh {
                vertices: vec![[0.0, -1.0, 2.0], [0.0, 1.0, 2.0], [2.0, -1.0, 0.0]],
                triangles: vec![Triangle {
                    corners: [0, 1, 2],
                    wings: [-1; 3],
                    mask: 0x1081,
                    surface: 0,
                    material: 0,
                }],
                nodes: Vec::new(),
                body: 1,
            },
            [2.0, 1.0, 1.0],
            0x1081,
        )
        .unwrap();
        let hit = cast_shape(
            &StaticGeometry::Mesh(Arc::new(mesh)),
            None,
            SceneCast {
                start: [2.0, 0.0, 0.0],
                end: [2.0, 0.0, 2.0],
                radius: 0.0,
                filter: SceneFilter::mover(0x1081),
                hit_initial_overlap: false,
            },
            1.0,
        )
        .unwrap()
        .unwrap()
        .0;
        assert_eq!(hit.fraction, 0.5);
        assert_eq!(hit.point, [2.0, 0.0, 1.0]);
        // A geometrically inverse-transposed normal would have z/x=2.
        // The client instead returns the raw triangle normal (z/x=1).
        assert_eq!(hit.normal, [-4.0 * gain(32.0), 0.0, -4.0 * gain(32.0)]);
    }
}
