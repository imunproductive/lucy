//! Kind 2 ledge traversal (`STU_92ED01D0`, B56A4B8), sharing B53130's
//! polyline step with kind10, but not its eligibility query or lifecycle.

use super::{
    path_walk,
    wall_climb::{LIMIT, cast, dot, forward, unit, yaw_rotate},
};
use crate::{
    ai_cells::{AiCells, mantle_path},
    contact::{
        gjk::PointSetSize,
        math::{Vec3, add, scale, sub},
        world::ContactWorld,
    },
};

/// C38CE0's native configuration block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ledge {
    pub angle: f32,
    pub facing_cosine: f32,
    pub reach: f32,
    pub wall_cosine: f32,
    pub low: f32,
    pub high: f32,
    pub inset: f32,
    pub speed: f32,
}

pub(super) struct Probe<'a> {
    pub world: &'a ContactWorld,
    pub cells: Option<&'a AiCells>,
    pub feet: Vec3,
    pub yaw: i32,
    pub forward_throttle: f32,
    pub radius: f32,
    pub height: f32,
    pub slope_cosine: f32,
}

pub(super) struct Run {
    params: Ledge,
}

impl Run {
    // B53CB0 is the four-byte OR [rdx],20h; RET leaf. Mover publishes
    // the held NAV_PATH flag even when eligibility fails (record state2).
    // Original GAME_EXE RVA C43CB0 supplies those bytes; shared IDB bytes differ.
    pub fn start(params: Ledge) -> Self {
        Self { params }
    }

    /// B5E220. A failed search yields to ordinary movement and is retried
    /// next frame; it does not finish the graph state.
    pub fn acquire(
        &mut self,
        prediction: &mut path_walk::Prediction,
        probe: Probe<'_>,
    ) -> Result<bool, PointSetSize> {
        let Probe {
            world,
            cells,
            feet,
            yaw,
            forward_throttle,
            radius,
            height,
            slope_cosine,
        } = probe;
        if prediction.state == 1 {
            return Ok(false);
        }
        let Some(cells) = cells.filter(|_| forward_throttle > LIMIT) else {
            prediction.state = 2;
            return Ok(false);
        };
        let p = self.params;
        let mut direction = forward(yaw);
        let facing = direction;
        let origin = add(feet, [0.0, height + p.low, 0.0]);
        let radius = radius.max(0.1);
        let step = p.angle / 8.0;
        let mut sum = [0.0; 3];
        let mut points = [0.0; 3];
        let mut count = 0;
        let mut first = None;
        for sample in 0..=8 {
            if let Some(hit) = cast(
                world,
                origin,
                add(origin, scale(direction, radius + p.reach)),
                0.0,
                0x18,
                false,
            )? {
                if hit.normal[1] < p.wall_cosine {
                    let incoming = unit(sub(origin, hit.point)).unwrap_or([1.0, 0.0, 0.0]);
                    if let Some(normal) = unit([hit.normal[0], 0.0, hit.normal[2]]) {
                        if dot(normal, incoming) > 0.939_692_6 {
                            first.get_or_insert(normal);
                            sum = add(sum, normal);
                            points = add(points, hit.point);
                            count += 1;
                        }
                    }
                }
            }
            let sign = if sample & 1 == 0 { 1.0 } else { -1.0 };
            direction = yaw_rotate(direction, (sign * step) * (sample + 1) as f32);
        }
        let Some(first) = first else {
            prediction.state = 2;
            return Ok(false);
        };
        let normal = unit(scale(sum, 1.0 / count as f32)).unwrap_or(first);
        let wall_point = scale(points, 1.0 / count as f32);
        if dot(scale(facing, -1.0), normal) < p.facing_cosine {
            prediction.state = 2;
            return Ok(false);
        }
        let top = add(feet, [0.0, height + p.high, 0.0]);
        // The native first ray starts at feet+height and travels height+high
        // farther upward, not merely by high.
        let crown = add(feet, [0.0, height, 0.0]);
        if p.high > 0.0
            && cast(
                world,
                crown,
                add(crown, [0.0, height + p.high, 0.0]),
                0.0,
                0x18,
                false,
            )?
            .is_some()
        {
            prediction.state = 2;
            return Ok(false);
        }
        let inside = sub(top, scale(normal, radius + p.inset));
        if cast(world, top, inside, 0.0, 0x18, false)?.is_some() {
            prediction.state = 2;
            return Ok(false);
        }
        let Some(landing) = cast(
            world,
            inside,
            sub(inside, [0.0, p.high - p.low, 0.0]),
            0.0,
            0x18,
            false,
        )?
        else {
            prediction.state = 2;
            return Ok(false);
        };
        if landing.surface_flags() & 1 != 0 || landing.normal[1] <= slope_cosine {
            prediction.state = 2;
            return Ok(false);
        }
        let Some(path) = mantle_path(cells, feet, landing.point) else {
            prediction.state = 2;
            return Ok(false);
        };
        prediction.set_points(path, p.speed);
        // B5B170: scan up the wall in 0.05 m steps to find the last wall
        // point and its inward heading for the graph's camera outputs.
        let mut point = wall_point;
        let mut wall_normal = normal;
        let mut from = add(wall_point, scale(normal, p.reach));
        let mut to = sub(from, scale(normal, p.reach * 1.1));
        let target = (height + p.high) + feet[1];
        while from[1] < target {
            from[1] += 0.05;
            to[1] += 0.05;
            let Some(hit) = cast(world, from, to, 0.0, 0x18, false)? else {
                break;
            };
            point = hit.point;
            wall_normal = hit.normal;
        }
        prediction.ledge = point;
        prediction.heading = if wall_normal[0].abs() > 0.0 || wall_normal[2].abs() > 0.0 {
            f64::from(-wall_normal[0]).atan2(f64::from(-wall_normal[2])) as f32
        } else {
            0.0
        };
        Ok(true)
    }

    pub fn step(
        &mut self,
        prediction: &mut path_walk::Prediction,
        feet: [f64; 3],
        forward: f64,
        dt: f64,
    ) -> path_walk::Velocity {
        if prediction.state != 1 {
            return path_walk::Velocity::Default;
        }
        let velocity = path_walk::step_path(prediction, feet, forward, dt);
        if prediction.state == 2 {
            // B5D600/B76150 clears the shared path, retaining its allocation.
            prediction.clear();
        }
        velocity
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        collision::index::TriangleIndex,
        mover::{Mover, settings::MoverSettings, wall_climb::WallClimb},
    };
    use lucy_wire::{
        commands::Command,
        entity::{NAV_PATH, WALL_CLIMB},
    };
    use std::sync::Arc;

    #[test]
    fn ledge_overwrites_prior_moveto_and_claims_before_the_higher_priority_wall() {
        use crate::mover::{Behaviour, BehaviourRequest, MoveKey, MoveTo, Speed, native};
        for with_move in [false, true] {
            let world = Arc::new(ContactWorld::new(vec![]).unwrap());
            let rays = TriangleIndex::new(vec![]).unwrap();
            let mut mover = Mover::new(MoverSettings::default(), world, [0.0; 3], 0, 0x18).unwrap();
            let wall_key = MoveKey {
                instance: 1,
                raw_state: 3,
                node_rid: 9,
                activation: 1,
            };
            let ledge_key = MoveKey {
                instance: 1,
                raw_state: 5,
                node_rid: 11,
                activation: 1,
            };
            let move_key = MoveKey {
                instance: 2,
                raw_state: 1,
                node_rid: 4,
                activation: 1,
            };
            let wall = Behaviour::WallClimb(WallClimb::default());
            let ledge = Behaviour::Ledge(Ledge {
                speed: 7.5,
                ..Default::default()
            });
            let movement = Behaviour::MoveTo(MoveTo {
                destination: [10.0, 0.0, 0.0],
                surface: [0.0; 3],
                free_spot: false,
                speed: Speed::MetresPerSecond(5.0),
                acceleration: 100.0,
                slow_radius: 0.0,
                lateral_seconds: 0.0,
                stuck_distance: 0.0,
                stuck_seconds: 0.0,
                exit_horizontal: 0.0,
                exit_vertical: 0.0,
                exit_total: 0.0,
                exit_on_end: false,
                abort_past: false,
                refresh: false,
            });
            // Deliberately unordered input: the cached native rows must use
            // ascending priorities 0,1,2, not kind buckets or max priority.
            let requests = [
                Some(BehaviourRequest {
                    key: wall_key,
                    priority: 2.0,
                    start_frame: Some(1),
                    end_frame: None,
                    params: &wall,
                }),
                with_move.then_some(BehaviourRequest {
                    key: move_key,
                    priority: 0.0,
                    start_frame: Some(1),
                    end_frame: None,
                    params: &movement,
                }),
                Some(BehaviourRequest {
                    key: ledge_key,
                    priority: 1.0,
                    start_frame: Some(1),
                    end_frame: None,
                    params: &ledge,
                }),
            ];
            let mut rows = native::Rows::default();
            rows.sync(&mut mover, requests.into_iter().flatten(), 1)
                .unwrap();
            rows.nav_path
                .set_points(vec![[0.0; 3], [0.0, 2.0, 2.0]], 7.5);
            mover.native = rows;
            mover
                .step_pose_requests(
                    &rays,
                    Command {
                        frame: 1,
                        forward: 127,
                        ..Default::default()
                    },
                    0.016,
                    requests.into_iter().flatten(),
                )
                .unwrap();
            let pose = mover.pose();
            assert_eq!(pose.flags & (NAV_PATH | WALL_CLIMB), NAV_PATH | WALL_CLIMB);
            assert_eq!(pose.wall_climb.unwrap().phase, 1);
            assert_eq!(pose.nav_path.unwrap().state, 1);
            assert!(pose.position[1] > 0.0 && pose.position[2] > 0.0);
            assert_eq!(
                pose.position[0], 0.0,
                "the later ledge hook overrides MoveTo0's X velocity"
            );
        }
    }
}
