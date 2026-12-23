//! Tracer's one-command native kind4: C3C810 -> B54590 -> B53AF0 -> B61930.
//! Both native solver selectors default to B61930 in build104319. The .1
//! config is an input-magnitude threshold, not a dash duration.
use super::*;
use crate::{
    ai_cells::{AiCells, VOXEL, VOXEL_HEIGHT, WalkRay},
    contact::{
        body::CharacterBody,
        math::{
            Vec3, add, dot, native_length_sqrt, native_normalize_three, native_rsqrt_three, scale,
            sub,
        },
        world::{SceneCastHit, SceneFilter},
    },
};
use smallvec::SmallVec;

const TINY: f32 = 1.175_494_4e-36;
const TOUCH: f32 = 0.005;
/// `0x7FF789B61660`'s filter (`0x7FF789B616EC` writes 0x1001): category
/// 0x40 whoever blinks, where the sphere casts take the owner's category.
const CLEARANCE: SceneFilter = SceneFilter {
    mask: 0x40,
    bodies: 0x1001,
    group: 0,
    skip_mask: false,
};

/// The bodies the solver's temporary capsule meets (B61930 writes 4225 into
/// its request's include word); the mover's own 0x1481 admits 0x400 too.
const PATH_BODIES: u16 = 0x1081;

/// All nine C3C810 scalar evaluations, in their native +20..+40 order.
/// The two legacy-solver scalars remain data, not invented B61930 behavior.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blink {
    pub values: [f32; 9],
    pub target: Option<Vec3>,
    /// Native C3C810 converts the optional heading from degrees to radians.
    pub heading: Option<f32>,
}

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub feet: Vec3,
    pub flags: u32,
    /// B61930's owner-comp25 ADAA70 result; zero when no owner is present.
    pub query_category: u16,
    pub forward: Vec3,
    pub throttle: Vec3,
    pub stand_height: f32,
    pub circle_radius: f32,
    pub circle_rays: u32,
    pub slope_degrees: f32,
}

/// B61930 has an eight-vector inline ring before falling back to a heap.
struct Ring {
    points: SmallVec<[Vec3; 8]>,
    disabled: bool,
}
impl Ring {
    fn new(rays: u32) -> Self {
        let disabled = (rays as i32) < 0;
        let len = if disabled { 0 } else { rays as usize };
        let mut ring = Self {
            points: SmallVec::with_capacity(len),
            disabled,
        };
        if len == 0 {
            return ring;
        }
        let angle = std::f32::consts::TAU / len as f32;
        let sine = f64::from(angle).sin() as f32;
        let cosine = f64::from(angle).cos() as f32;
        let (mut x, mut z) = (0.0, 1.0);
        for _ in 0..len {
            ring.points.push([x, 0.0, z]);
            let next_z = z * cosine - x * sine;
            x = z * sine + x * cosine;
            z = next_z;
        }
        ring
    }
    fn get(&self, index: usize) -> Vec3 {
        self.points[index]
    }
}

fn sphere(
    body: &CharacterBody,
    query_category: u16,
    start: Vec3,
    end: Vec3,
    radius: f32,
) -> Result<Option<SceneCastHit>, HullContactError> {
    // B613C0's header is B575C0's: bodies 0x1081, no initial overlap.
    Ok(wall_climb::cast(
        body.world(),
        start,
        end,
        radius,
        query_category,
        false,
    )?)
}

/// 790540's clamped segment projection, including its reciprocal refinement.
fn closest(start: Vec3, end: Vec3, point: Vec3) -> Vec3 {
    let axis = sub(end, start);
    let projection = dot(sub(point, start), axis);
    if projection < f32::MIN_POSITIVE {
        return start;
    }
    let squared = dot(axis, axis);
    if projection >= squared {
        return end;
    }
    let inverse = 1.0 / squared;
    let amount = (2.0 * inverse - (inverse * inverse) * squared) * projection;
    add(start, scale(axis, amount))
}

/// B61930's geometry/AI-cell query. Does not move the live character or
/// change its velocity; B54590's slot16 caller publishes the chosen feet.
pub(super) fn solve(
    body: &CharacterBody,
    cells: Option<&AiCells>,
    config: Blink,
    frame: Frame,
) -> Result<Vec3, HullContactError> {
    let origin = body.position();
    let distance = config.values[0];
    if distance < 0.000_001 {
        return Ok(origin);
    }
    let mut wish = frame.throttle;
    wish[1] = 0.0;
    let square = dot(wish, wish);
    let direction = if square >= config.values[2] * config.values[2] {
        native_normalize_three(wish)
    } else {
        let forward = [frame.forward[0], 0.0, frame.forward[2]];
        if dot(forward, forward) >= TINY {
            native_normalize_three(forward)
        } else {
            [1.0, 0.0, 0.0]
        } // Native C151780, not the forward-axis constant.
    };
    let airborne = frame.flags & 0x80000c != 0;
    let up = config.values[if airborne { 6 } else { 3 }].max(0.0);
    let down = config.values[if airborne { 7 } else { 4 }];
    let pose = body.pose();
    let radius = pose.radius;
    let low = [0.0, radius, 0.0];
    let high = [0.0, pose.top, 0.0];
    let middle = [0.0, radius * 0.5 + pose.top * 0.5, 0.0];
    let lateral = [-direction[2], 0.0, direction[0]];
    let half_side = scale(scale(lateral, radius), 0.5);
    let feet_offset = frame.feet[1] - origin[1];
    let mut ceiling = origin[1] + up;
    let ceiling_start = add(origin, low);
    let ceiling_end = add(add(origin, high), [0.0, up, 0.0]);
    if let Some(hit) = sphere(
        body,
        frame.query_category,
        ceiling_start,
        ceiling_end,
        radius - TOUCH,
    )? {
        let centre = add(
            ceiling_start,
            scale(sub(ceiling_end, ceiling_start), hit.fraction),
        );
        ceiling = ceiling.min((centre[1] - high[1]).max(origin[1]));
    }
    let mut query = body.fresh_at(origin).meeting(PATH_BODIES);
    let mut paths: [SmallVec<[Vec3; 21]>; 4] = std::array::from_fn(|_| SmallVec::new());
    let mut best = None;
    let mut best_fraction = 0.0;
    let mut best_start = origin;
    let mut best_goal = origin;
    for (index, path) in paths.iter_mut().enumerate() {
        let start = [
            origin[0],
            ceiling.min(origin[1] + index as f32 * radius),
            origin[2],
        ];
        let advance = scale(direction, radius + distance);
        let left = [low, high, add(middle, half_side)];
        let right = [low, high, sub(middle, half_side)];
        let left_start = add(start, half_side);
        let right_start = sub(start, half_side);
        let a = body
            .world()
            .scene_triangle_cast(&left, left_start, add(left_start, advance), CLEARANCE)?
            .map_or(1.0, |hit| hit.fraction);
        let b = body
            .world()
            .scene_triangle_cast(&right, right_start, add(right_start, advance), CLEARANCE)?
            .map_or(1.0, |hit| hit.fraction);
        let fraction = a.max(b);
        let reach = (fraction * (radius + distance) - radius).max(0.0);
        if reach > f32::EPSILON && fraction > best_fraction {
            let goal = add(start, scale(direction, reach));
            query.teleport(start);
            path.push(start);
            // The native request (B61930's `v470`) asks for one round
            // (+0x2C) and each round's end is a point of the path; repeat
            // at most ceil(20*fraction), not 0.1 seconds of dashing.
            let iterations = (20.0 * fraction).ceil() as u32;
            let mut current = start;
            for _ in 0..iterations {
                let delta = sub(goal, current);
                if dot(delta, delta) < TOUCH * TOUCH {
                    break;
                }
                current = query.move_fixed(delta, 1)?;
                path.push(current);
            }
            let progress = (dot(sub(current, start), direction) / distance)
                .min(fraction)
                .max(0.0);
            if progress > best_fraction {
                best_fraction = progress;
                best = Some(index);
                best_start = start;
                best_goal = goal;
            }
        }
        if !(best_fraction + 0.01 < 1.0 && start[1] < ceiling) {
            break;
        }
    }
    let ring = Ring::new(frame.circle_rays);
    let slope = f64::from(frame.slope_degrees * wall_climb::RADIANS).cos() as f32;
    let bottom = origin[1] - down;
    let spacing_squared = (radius + TOUCH) * (radius + TOUCH);
    let mut output = frame.feet;
    let mut primary_distance = 0.0;
    let mut grounded = false;
    let mut last_test = None;
    if let Some(best) = best {
        let path = &paths[best];
        'segments: for index in (1..path.len()).rev() {
            let segment_start = path[index - 1];
            let segment = sub(path[index], segment_start);
            let squared = dot(segment, segment);
            if squared < TINY {
                continue;
            }
            let inverse = native_rsqrt_three(squared);
            let unit = scale(segment, inverse);
            let mut along = inverse * squared;
            while along >= 0.0 {
                let point = add(segment_start, scale(unit, along));
                let gap = sub(point, closest(best_start, best_goal, point));
                if dot(gap, gap) <= spacing_squared
                    && last_test.is_none_or(|last| {
                        let d = sub(point, last);
                        dot(d, d) >= spacing_squared
                    })
                {
                    last_test = Some(point);
                    let mut y = bottom;
                    let mut floor = false;
                    if !ring.disabled {
                        for index in 0..=ring.points.len() {
                            let offset = if index == 0 {
                                [0.0; 3]
                            } else {
                                scale(ring.get(index - 1), frame.circle_radius)
                            };
                            let mut start = add(point, offset);
                            start[1] += high[1];
                            let end = [start[0], bottom, start[2]];
                            if let Some(hit) = sphere(body, frame.query_category, start, end, 0.0)?
                            {
                                if hit.point[1] > y {
                                    y = hit.point[1];
                                    floor = hit.normal[1] > slope;
                                }
                                // B61930 keeps the highest centre/ring hit.
                                // Only a hit above the ceiling ends the ring.
                                if y > ceiling {
                                    break;
                                }
                            }
                        }
                    }
                    if !floor {
                        y = y.max(point[1]) + feet_offset;
                    }
                    if y <= ceiling {
                        output = [point[0], y, point[2]];
                        primary_distance =
                            native_length_sqrt([origin[0] - point[0], 0.0, origin[2] - point[2]]);
                        grounded = floor;
                        if primary_distance > 0.0 {
                            break 'segments;
                        }
                    }
                }
                along -= radius;
            }
        }
    }
    let bias = if airborne || grounded {
        config.values[1]
    } else {
        1.5
    };
    if primary_distance / bias < distance
        && let Some(cells) = cells
    {
        let mut ray = WalkRay::default();
        let side = scale(
            scale([-lateral[0], 0.0, -lateral[2]], VOXEL),
            std::f32::consts::SQRT_2,
        );
        let half_height = frame.stand_height * 0.5;
        let centre = add(origin, [0.0, half_height, 0.0]);
        let clearance = [0.0, half_height - VOXEL_HEIGHT, 0.0];
        let mut best_distance = 0.0;
        let mut best_point = origin;
        for offset in [0.0_f32, 1.0, -1.0, 2.0, -2.0] {
            let start = add(origin, scale(side, offset));
            if offset != 0.0
                && sphere(
                    body,
                    frame.query_category,
                    centre,
                    add(start, [0.0, half_height, 0.0]),
                    0.0,
                )?
                .is_some()
            {
                continue;
            }
            let end = add(start, scale(direction, distance + 0.25));
            cells.walk_ray(start, end, &mut ray);
            ray.push(ray.point);
            let penalty = offset.abs() * 0.5;
            let mut score =
                native_length_sqrt([ray.point[0] - origin[0], 0.0, ray.point[2] - origin[2]])
                    - penalty;
            if score <= best_distance || ray.len() <= 1 {
                continue;
            }
            let mut waypoints = [[0.0; 3]; 5];
            let count = if ray.len() > 5 {
                let (mut accumulator, mut index) = (0.0, 0);
                for point in &mut waypoints[..4] {
                    *point = ray.get(index);
                    accumulator += ray.len() as f32 * 0.2;
                    index = accumulator as usize;
                }
                waypoints[4] = ray.get(ray.len() - 1);
                5
            } else {
                for (index, point) in waypoints[..ray.len()].iter_mut().enumerate() {
                    *point = ray.get(index);
                }
                ray.len()
            };
            let mut previous = centre;
            let mut accepted = 0;
            let mut point = ray.point;
            for &next in &waypoints[..count] {
                let top = add(next, clearance);
                if sphere(
                    body,
                    frame.query_category,
                    add(previous, clearance),
                    top,
                    0.0,
                )?
                .is_some()
                    || sphere(
                        body,
                        frame.query_category,
                        top,
                        add(top, [0.0, high[1] * 0.5, 0.0]),
                        0.0,
                    )?
                    .is_some()
                {
                    break;
                }
                accepted += 1;
                previous = next;
            }
            if accepted < count {
                if accepted < 2 {
                    continue;
                }
                point = previous;
                score =
                    native_length_sqrt([point[0] - origin[0], 0.0, point[2] - origin[2]]) - penalty;
            }
            let top = add(previous, clearance);
            if sphere(
                body,
                frame.query_category,
                top,
                add(top, [0.0, high[1] * 0.5, 0.0]),
                0.0,
            )?
            .is_some()
            {
                continue;
            }
            best_point = point;
            best_distance = score;
        }
        if best_distance * bias > primary_distance {
            if best_distance > distance {
                let delta = sub(best_point, origin);
                if dot(delta, delta) >= TINY {
                    best_point = add(origin, scale(native_normalize_three(delta), distance));
                }
            }
            output = best_point;
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mover::modifiers::{Modifier, ModifierKey, Operation};

    const CONFIG: Blink = Blink {
        values: [7.5, 0.7, 0.1, 1.0, 1.5, 1.0, 1.0, 1.0, 1.0],
        target: None,
        heading: None,
    };
    fn key(rid: u16, start: u32) -> MoveKey {
        MoveKey {
            instance: 1,
            raw_state: 0,
            node_rid: rid,
            activation: start,
        }
    }
    fn empty(pogo: f64) -> (Mover, TriangleIndex) {
        let settings = MoverSettings {
            stand_pogo: pogo,
            ..MoverSettings::default()
        };
        let mover = Mover::new(
            settings,
            Arc::new(ContactWorld::new(vec![]).unwrap()),
            [0.0; 3],
            0,
            8,
        )
        .unwrap();
        (mover, TriangleIndex::new([]).unwrap())
    }
    fn command(frame: u32) -> Command {
        Command {
            frame,
            ..Command::default()
        }
    }

    #[test]
    fn ground_ring_keeps_the_highest_hit_after_the_centre_ray_hits() {
        use crate::collision::cache::{Mesh, Triangle};
        use crate::contact::world::{StaticGeometry, StaticShape};
        use crate::contact::{cache::CapsulePose, mesh::ContactMesh};

        // The centre ray sees y=0; the first ring ray sees the y=1 ledge.
        // An independent team16 floor is at .5. All are below the capsule,
        // so they affect only ground rays, not category64 triangle trials.
        let mesh = ContactMesh::new(
            Mesh {
                vertices: vec![
                    [-4.0, 0.0, -4.0],
                    [4.0, 0.0, -4.0],
                    [4.0, 0.0, 4.0],
                    [-4.0, 0.0, 4.0],
                    [0.5, 1.0, 0.25],
                    [1.5, 1.0, 0.25],
                    [1.5, 1.0, 0.75],
                    [0.5, 1.0, 0.75],
                    [-4.0, 0.5, -4.0],
                    [4.0, 0.5, -4.0],
                    [4.0, 0.5, 4.0],
                    [-4.0, 0.5, 4.0],
                ],
                triangles: [
                    ([0, 2, 1], 8),
                    ([0, 3, 2], 8),
                    ([4, 6, 5], 8),
                    ([4, 7, 6], 8),
                    ([8, 10, 9], 16),
                    ([8, 11, 10], 16),
                ]
                .into_iter()
                .map(|(corners, mask)| Triangle {
                    corners,
                    wings: [-1; 3],
                    mask,
                    surface: 0,
                    material: 0,
                })
                .collect(),
                nodes: Vec::new(),
                body: 1,
            },
            [1.0; 3],
            u16::MAX,
        )
        .unwrap();
        let world = Arc::new(
            ContactWorld::new(vec![
                StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None, 0).unwrap(),
            ])
            .unwrap(),
        );
        let body = CharacterBody::new(
            world,
            CapsulePose {
                position: [0.0, 2.0, 0.0],
                radius: 0.5,
                top: 1.0,
            },
            8,
        );
        // Deliberately keep the movement capsule's category8 for every
        // case: B613C0 must use the explicit owner category, not the body
        // category or a team0 fallback when the owner is absent.
        for (query_category, expected_height) in [(8, 1.0), (16, 0.5), (0, 1.5)] {
            let result = solve(
                &body,
                None,
                Blink {
                    values: [1.0, 0.7, 0.1, 0.0, 5.0, 1.0, 0.0, 5.0, 1.0],
                    ..CONFIG
                },
                Frame {
                    feet: [0.0, 1.5, 0.0],
                    flags: 0,
                    query_category,
                    forward: [1.0, 0.0, 0.0],
                    throttle: [0.0; 3],
                    stand_height: 2.0,
                    circle_radius: 0.45,
                    circle_rays: 8,
                    slope_degrees: 45.0,
                },
            )
            .unwrap();
            assert_eq!(result[1], expected_height);
        }
    }

    #[test]
    fn blink_uses_the_current_command_and_moves_in_one_scheduled_slot16_frame() {
        let (mut mover, rays) = empty(0.0);
        mover.blink(key(1, 1), 1, CONFIG);
        mover.step_pose_to(&rays, command(0), 0.016, None).unwrap();
        assert_eq!(mover.pose().position[0], 0.0);
        mover
            .step_pose_to(
                &rays,
                Command {
                    right: 127,
                    ..command(1)
                },
                0.016,
                None,
            )
            .unwrap();
        // No previous throttle existed at ACTION time. C3C810/B53AF0 use
        // the posed command, and .1 is not a seven-command dash duration.
        assert_eq!(mover.pose().position[0], -7.5);
        assert_eq!(mover.pose().position[2], 0.0);
        assert!(!mover.authored_motion());
        mover.step_pose_to(&rays, command(2), 0.016, None).unwrap();
        assert!(
            mover
                .native
                .rows
                .iter()
                .all(|row| !matches!(row.run, native::Run::Blink(_)))
        );
    }

    #[test]
    fn blink_preserves_late_horizontal_impulse_clears_vertical_and_applies_optional_heading() {
        let (mut mover, rays) = empty(0.0);
        mover.push([1.25, 4.0, -2.0]);
        mover.blink(
            key(1, 1),
            1,
            Blink {
                target: Some([3.0, 4.0, 5.0]),
                heading: Some(std::f32::consts::FRAC_PI_2),
                ..CONFIG
            },
        );
        mover.step_pose_to(&rays, command(1), 0.016, None).unwrap();
        assert_eq!(mover.pose().position, [3.0, 4.0, 5.0]);
        assert_eq!(mover.pose().velocity, [1.25, 0.0, -2.0]);
        assert_eq!((mover.pose().yaw, mover.pose().pitch), (16384, 0));
    }

    #[test]
    fn blink_scalar27_gate_compares_the_stored_native_float_not_a_double_literal() {
        let cutoff = 0.004_f32.to_bits();
        for (bits, accepted) in [(cutoff, false), (cutoff + 1, true)] {
            let (mut mover, rays) = empty(0.0);
            mover.track_modifiers(
                0,
                &BTreeMap::from([(
                    ModifierKey {
                        instance: 1,
                        state: 0,
                        slot: 0,
                    },
                    Modifier {
                        index: MOVE_TIME_SCALE,
                        operation: Operation::Set,
                        value: f64::from(f32::from_bits(bits)),
                        priority: 0.0,
                    },
                )]),
            );
            mover.blink(
                key(1, 1),
                1,
                Blink {
                    target: Some([3.0, 4.0, 5.0]),
                    ..CONFIG
                },
            );
            mover.step_pose_to(&rays, command(1), 0.016, None).unwrap();
            assert_eq!(mover.pose().position == [3.0, 4.0, 5.0], accepted);
        }
    }

    #[test]
    fn slot16_priority_selects_rise_before_blink_or_blink_before_rise_without_double_movement() {
        let rise = Behaviour::Rise(Rise {
            low: false,
            height: 0.0,
            floor: rise::UNSET_FLOOR,
        });
        for priority in [-1.0, 1.0] {
            let (mut mover, rays) = empty(0.0);
            mover.blink(
                key(2, 1),
                1,
                Blink {
                    target: Some([3.0, 4.0, 5.0]),
                    ..CONFIG
                },
            );
            let request = BehaviourRequest {
                key: key(1, 1),
                priority,
                start_frame: Some(1),
                end_frame: None,
                params: &rise,
            };
            mover
                .step_pose_requests(&rays, command(1), 0.016, std::iter::once(request))
                .unwrap();
            if priority < 0.0 {
                assert_eq!(mover.pose().position[2], 0.0);
            } else {
                assert_eq!(mover.pose().position, [3.0, 4.0, 5.0]);
            }
        }
    }

    #[test]
    fn an_eligible_failed_blink_still_claims_slot16_and_blocks_the_later_row() {
        let (mut mover, rays) = empty(0.0);
        // B61930 returns the exact zero body origin for distance0.
        // B53AF0 rejects that zero vector, but B54590 still returns true.
        let mut failed = CONFIG;
        failed.values[0] = 0.0;
        mover.blink(key(1, 1), 1, failed);
        mover.blink(
            key(2, 1),
            1,
            Blink {
                target: Some([3.0, 4.0, 5.0]),
                ..CONFIG
            },
        );
        mover.step_pose_to(&rays, command(1), 0.016, None).unwrap();
        assert_eq!(mover.pose().position, [0.0; 3]);
    }
}
