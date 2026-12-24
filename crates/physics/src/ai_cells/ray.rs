//! The default walking-cell ray: A61D460 -> A61D4F0 -> A61DEF0.
//!
//! This is a voxel DDA, not an A* route or a collision sweep. The default
//! callback table B687140 emits at most one successor (A6121D0): a horizontal
//! step, then the same height, one voxel up, or one voxel down, in that order.
use super::{AiCells, Graph, VOXEL, VOXEL_HEIGHT, Voxel};
use crate::contact::math::{
    Vec3, add, dot, native_length_sqrt, native_normalize_three, native_rsqrt_three, scale, sub,
};
use smallvec::SmallVec;

/// A61DEF0's 1024 iterations, plus the caller's final endpoint.
const CAPACITY: usize = 1025;

/// Caller-owned scratch: reused across Blink's five lateral rays, without
/// allocating a vector or initializing an unused 12 KiB point array.
pub struct WalkRay {
    pub point: Vec3,
    pub fraction: f32,
    points: SmallVec<[Vec3; CAPACITY]>,
}

impl Default for WalkRay {
    fn default() -> Self {
        Self {
            point: [0.0; 3],
            fraction: 0.0,
            points: SmallVec::new(),
        }
    }
}

impl WalkRay {
    pub fn len(&self) -> usize {
        self.points.len()
    }
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
    pub fn get(&self, index: usize) -> Vec3 {
        self.points[index]
    }
    pub fn push(&mut self, point: Vec3) {
        self.points.push(point);
    }
}

impl AiCells {
    /// A6129C0/B05460: retain a valid walk voxel. Otherwise A5FC780's
    /// air graph chooses up from solid, down from air, at most three
    /// voxels. This is not a nearest-volume or arbitrary floor search.
    fn ray_start(&self, point: Vec3) -> Option<Voxel> {
        let mut voxel = Voxel::of(point);
        if self.find(Graph::Walk, voxel).is_some() {
            return Some(voxel);
        }
        let step = if self.find(Graph::Air, voxel).is_some() {
            -1
        } else {
            1
        };
        for _ in 0..3 {
            voxel.y += step;
            if self.find(Graph::Walk, voxel).is_some() {
                return Some(voxel);
            }
        }
        None
    }

    /// The default query's blocked result and sampled floor polyline.
    /// Endpoint validity is optional in Blink's query; its two query flags
    /// are zero. Only the native 1024-iteration bound limits the DDA.
    pub fn walk_ray(&self, start: Vec3, end: Vec3, out: &mut WalkRay) -> bool {
        out.points.clear();
        out.point = end;
        out.fraction = 1.0;
        let Some(mut voxel) = self.ray_start(start) else {
            out.fraction = 0.0;
            return true;
        };
        let delta = sub(end, start);
        let length = native_length_sqrt([delta[0], 0.0, delta[2]]);
        if length <= 0.004 {
            return false;
        }
        let goal = self.ray_start(end);
        let first = Voxel::of(start);
        let last = Voxel::of(end);
        let mut left = [(last.x - first.x).abs(), (last.z - first.z).abs()];
        let sign = [
            if delta[0] > 0.0 { 1 } else { -1 },
            if delta[2] > 0.0 { 1 } else { -1 },
        ];
        let centre = voxel.floor();
        let mut point = [start[0], centre[1], start[2]];
        let mut previous = point;
        let mut next = [f32::MAX; 2];
        let mut stride = [f32::MAX; 2];
        for (axis, k) in [0, 2].into_iter().enumerate() {
            if delta[k].abs() > f32::EPSILON {
                let reciprocal = (2.0 - delta[k] * (1.0 / delta[k])) * (1.0 / delta[k]);
                let offset = if delta[k] <= 0.0 {
                    VOXEL * 0.5 - (centre[k] - start[k])
                } else {
                    (centre[k] - start[k]) + VOXEL * 0.5
                };
                stride[axis] = (reciprocal * VOXEL) * sign[axis] as f32;
                next[axis] = (reciprocal * offset) * sign[axis] as f32;
            }
        }
        for _ in 0..1024 {
            out.push(point);
            if goal == Some(voxel) {
                out.point[1] = point[1];
                return false;
            }
            let mut step = [
                left[0] > 0 && next[1] + 0.001 > next[0],
                left[1] > 0 && next[0] + 0.001 > next[1],
            ];
            // Native terminal-cell tie handling uses the end voxel's
            // centre, not an arbitrary ordering of simultaneous faces.
            if step[0] == step[1] && (left[0] <= 1 || left[1] <= 1) {
                let target = last.floor();
                step = [
                    (target[0] - point[0]).abs() >= VOXEL * 0.5,
                    (target[2] - point[2]).abs() >= VOXEL * 0.5,
                ];
            }
            let mut successor = voxel;
            if step[0] {
                successor.x += sign[0];
            }
            if step[1] {
                successor.z += sign[1];
            }
            let mut found = self.find(Graph::Walk, successor).is_some();
            if !found {
                successor.y += 1;
                found = self.find(Graph::Walk, successor).is_some();
                if !found {
                    successor.y -= 2;
                    found = self.find(Graph::Walk, successor).is_some();
                }
            }
            if !found || !step.into_iter().any(|v| v) {
                if out.len() == 1024 {
                    return false;
                }
                // A61DEF0 visits the last cursor once again before its
                // no-successor exit. Keep the duplicate: the caller's
                // five-point reduction depends on the actual list length.
                out.push(point);
                let advance = sub(point, previous);
                let half = (VOXEL - 0.004) * 0.5;
                let t = [0, 2]
                    .into_iter()
                    .filter(|&k| advance[k].abs() >= f32::EPSILON)
                    .map(|k| half / advance[k].abs())
                    .fold(f32::MAX, f32::min)
                    .clamp(0.0, 1.0);
                if advance[0].abs() < f32::EPSILON && advance[2].abs() < f32::EPSILON {
                    out.point = start;
                    out.fraction = 0.0;
                } else {
                    let edge = add(previous, scale(advance, t));
                    let direction = native_normalize_three([delta[0], 0.0, delta[2]]);
                    let projected = dot(direction, sub(edge, start)).max(0.0);
                    out.point = add(start, scale(direction, projected));
                    out.point[1] = edge[1];
                    let dx = out.point[0] - start[0];
                    let dz = out.point[2] - start[2];
                    let distance = dx * dx + dz * dz;
                    out.fraction = if distance < f32::EPSILON {
                        0.0
                    } else {
                        (distance * native_rsqrt_three(distance) / length).min(1.0)
                    };
                    if out.fraction >= 1.0 {
                        out.point = [end[0], edge[1], end[2]];
                    }
                }
                return true;
            }
            previous = point;
            if step[0] {
                point[0] += VOXEL * sign[0] as f32;
            }
            if step[1] {
                point[2] += VOXEL * sign[1] as f32;
            }
            point[1] += VOXEL_HEIGHT * (successor.y - voxel.y) as f32;
            voxel = successor;
            for axis in 0..2 {
                if step[axis] {
                    left[axis] -= 1;
                    next[axis] += stride[axis];
                }
            }
        }
        false
    }
}

#[cfg(test)]
#[path = "ray_tests.rs"]
mod tests;
