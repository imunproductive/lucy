//! Scene queries used by the native placement selector, separate from mover
//! probes: an actual sphere sweep and a capsule-overlap distance test.

use super::{
    gjk::{PointSetSize, SimplexCache, gjk, sweep::ShapeHit},
    math::{ContactFrame, Vec3},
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
        let bounds = ContactBounds {
            low: std::array::from_fn(|k| start[k].min(end[k]) - radius - SKIN),
            high: std::array::from_fn(|k| start[k].max(end[k]) + radius + SKIN),
        };
        let mut best: Option<PlacementQueryHit> = None;
        for id in self.query(bounds) {
            let mask = category(id);
            if mask == 0 {
                continue;
            }
            let shape = &self.shapes()[id as usize];
            let limit = best.map_or(1.0, |hit| hit.hit.fraction);
            let query = SceneCast {
                start,
                end,
                radius,
                // The caller admitted this proxy; the kernel reads only the
                // categories its triangles must share.
                filter: SceneFilter {
                    mask,
                    bodies: u16::MAX,
                    group: 0,
                    skip_mask: false,
                },
                hit_initial_overlap: false,
            };
            if let Some((hit, triangle)) =
                cast_shape(shape.geometry(), shape.frame(), query, limit)?
            {
                let properties = match (shape.geometry(), triangle) {
                    (StaticGeometry::Mesh(mesh), Some(number)) => {
                        mesh.properties(number).expect("cast triangle")
                    }
                    _ => shape.properties(),
                };
                best = Some(PlacementQueryHit {
                    hit,
                    shape: id,
                    surface: properties,
                });
            }
        }
        Ok(best)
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
}
