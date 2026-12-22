//! Placement's map floor and flagged damage areas (`B2F280`, build 104319).
//! Each area's boxes use `A9C6840`; `A9DE010` takes their least fraction,
//! then `B2F280` keeps the highest point among areas and the floor.

use lucy_physics::contact::math::{Vec3, add, cross, maxps, minps, mul, scale, sub};
use lucy_simd::reciprocal_estimate;

#[derive(Clone, Debug)]
pub(crate) struct PlacementBox {
    inverse: [Vec3; 3],
    translation: Vec3,
    half: Vec3,
}

impl PlacementBox {
    /// `AA58B70` builds the authored quaternion matrix, then `9884370`
    /// inverts it. Authored quaternions are not normalized here: the native
    /// general inverse differs from simply transposing their matrix.
    pub(crate) fn new(centre: Vec3, half: Vec3, [x, y, z, w]: [f32; 4]) -> Self {
        let xx = x * (x + x);
        let yy = y * (y + y);
        let zz = z * (z + z);
        let xy = x * (y + y);
        let xz = x * (z + z);
        let yz = y * (z + z);
        let wz = w * (z + z);
        let wy = w * (y + y);
        let wx = w * (x + x);
        let columns = [
            [(-yy - zz) + 1.0, xy - -wz, xz - wy],
            [xy - wz, (-xx - zz) + 1.0, yz - -wx],
            [xz - -wy, yz - wx, (-xx - yy) + 1.0],
        ];
        let [a, b, c] = columns;
        let cofactors = [cross(b, c), cross(c, a), cross(a, b)];
        let products = mul(a, cofactors[0]);
        let determinant = (products[1] + products[0]) + products[2];
        let reciprocal = reciprocal(determinant);
        let cofactors = cofactors.map(|column| scale(column, reciprocal));
        let inverse = std::array::from_fn(|axis| cofactors.map(|column| column[axis]));
        let translation = transform_vector(inverse, centre).map(|lane| -lane);
        Self {
            inverse,
            translation,
            half,
        }
    }

    fn transform(&self, point: Vec3) -> Vec3 {
        add(transform_vector(self.inverse, point), self.translation)
    }

    /// `A9C6840`: inclusive slabs, hardware reciprocal followed by one
    /// Newton step, and MAX_FLOAT rather than infinity for no intersection.
    fn fraction(&self, start: Vec3, end: Vec3) -> f32 {
        let start = self.transform(start);
        let end = self.transform(end);
        let direction = sub(end, start);
        let mut low = 0.0;
        let mut high = f32::MAX;
        for axis in 0..3 {
            if direction[axis].abs() >= f32::EPSILON {
                let inverse = reciprocal(direction[axis]);
                let mut entry = (-self.half[axis] - start[axis]) * inverse;
                let mut exit = (self.half[axis] - start[axis]) * inverse;
                if entry > exit {
                    std::mem::swap(&mut entry, &mut exit);
                }
                low = maxps(low, entry);
                high = minps(high, exit);
                if low > high {
                    return f32::MAX;
                }
            } else if start[axis] < -self.half[axis] || start[axis] > self.half[axis] {
                return f32::MAX;
            }
        }
        if low <= 1.0 { low } else { f32::MAX }
    }
}

fn transform_vector(columns: [Vec3; 3], point: Vec3) -> Vec3 {
    add(
        add(scale(columns[1], point[1]), scale(columns[0], point[0])),
        scale(columns[2], point[2]),
    )
}

fn reciprocal(value: f32) -> f32 {
    let estimate = reciprocal_estimate(value);
    (2.0 - value * estimate) * estimate
}

#[derive(Clone, Debug)]
pub(crate) struct PlacementRegions {
    floor: f32,
    areas: Vec<Vec<PlacementBox>>,
}

impl PlacementRegions {
    pub(crate) fn new(floor: f32, areas: Vec<Vec<PlacementBox>>) -> Self {
        Self { floor, areas }
    }

    /// `B2F280` after the caller's optional scene-ray clipping. Only areas
    /// whose damage instance has `m_1BB427AE` belong in this collection.
    pub(crate) fn intersect(&self, start: Vec3, end: Vec3) -> Option<Vec3> {
        if start[1] < self.floor {
            return Some(start);
        }
        let direction = sub(end, start);
        let mut point = end;
        let mut found = false;
        if end[1] < self.floor {
            // This branch uses DIVSS, not the slab's reciprocal refinement.
            point = if (start[1] - end[1]).abs() > 0.004 {
                add(
                    start,
                    scale(direction, (self.floor - start[1]) / direction[1]),
                )
            } else {
                start
            };
            found = true;
        }
        for area in &self.areas {
            let fraction = area.iter().fold(f32::MAX, |least, shape| {
                minps(least, shape.fraction(start, end))
            });
            if fraction != f32::MAX {
                let candidate = add(start, scale(direction, fraction));
                // The native output starts at end even without a floor hit.
                if candidate[1] > point[1] {
                    point = candidate;
                }
                found = true;
            }
        }
        found.then_some(point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_box(centre: Vec3, half: Vec3) -> PlacementBox {
        PlacementBox {
            inverse: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            translation: centre.map(|lane| -lane),
            half,
        }
    }

    #[test]
    fn box_inside_boundary_and_zero_length_are_inclusive() {
        let shape = unit_box([0.0; 3], [1.0; 3]);
        assert_eq!(shape.fraction([0.0; 3], [2.0, 0.0, 0.0]), 0.0);
        assert_eq!(shape.fraction([1.0, 0.0, 0.0], [2.0, 0.0, 0.0]), 0.0);
        assert_eq!(shape.fraction([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]), 0.0);
        assert_eq!(shape.fraction([2.0, 0.0, 0.0], [2.0, 0.0, 0.0]), f32::MAX);
    }

    #[test]
    fn parallel_threshold_is_inclusive_at_two_to_minus_23() {
        let shape = unit_box([0.0; 3], [0.0, 1.0, 1.0]);
        let epsilon = f32::EPSILON;
        assert_eq!(
            shape.fraction([-epsilon, 0.0, 0.0], [epsilon, 0.0, 0.0]),
            epsilon * reciprocal(epsilon + epsilon)
        );
        let below = f32::from_bits(epsilon.to_bits() - 1);
        assert_eq!(shape.fraction([-below, 0.0, 0.0], [0.0; 3]), f32::MAX);
        assert_eq!(
            shape.fraction([-epsilon, 0.0, 0.0], [0.0; 3]),
            epsilon * reciprocal(epsilon)
        );
    }

    #[test]
    fn segment_end_is_included_but_entry_after_it_is_not() {
        let shape = unit_box([0.0; 3], [0.0, 1.0, 1.0]);
        let entry = shape.fraction([-1.0, 0.0, 0.0], [0.0; 3]);
        assert_eq!(entry, reciprocal(1.0));
        assert!(entry <= 1.0);
        assert_eq!(shape.fraction([-2.0, 0.0, 0.0], [-1.0, 0.0, 0.0]), f32::MAX);
    }

    #[test]
    fn nonunit_near_identity_quaternion_uses_general_inverse() {
        let shape = PlacementBox::new([0.0; 3], [1.0; 3], [0.0, 0.0, 0.03125, 1.0]);
        let a = 0.998_046_9_f32;
        let b = 0.0625_f32;
        let determinant = a * a + b * b;
        let inverse = reciprocal(determinant);
        assert_eq!(shape.inverse[0], [a * inverse, -b * inverse, 0.0]);
        assert_eq!(shape.inverse[1], [b * inverse, a * inverse, 0.0]);
        assert_eq!(shape.inverse[2], [0.0, 0.0, determinant * inverse]);
        assert_ne!(shape.inverse[0], [a, -b, 0.0]);
    }

    #[test]
    fn floor_uses_strict_height_and_small_vertical_span_branch() {
        let regions = PlacementRegions::new(0.0, Vec::new());
        assert_eq!(
            regions.intersect([0.0, -1.0, 0.0], [0.0, 1.0, 0.0]),
            Some([0.0, -1.0, 0.0])
        );
        assert_eq!(regions.intersect([0.0, 1.0, 0.0], [0.0; 3]), None);
        assert_eq!(
            regions.intersect([1.0, 1.0, 3.0], [3.0, -1.0, 5.0]),
            Some([2.0, 0.0, 4.0])
        );
        let start = [1.0, 0.002, 3.0];
        assert_eq!(regions.intersect(start, [3.0, -0.002, 5.0]), Some(start));
        assert_eq!(
            regions.intersect([0.0; 3], [1.0, -0.004, 1.0]),
            Some([0.0; 3])
        );
        assert_eq!(
            regions.intersect([0.0; 3], [1.0, -0.0041, 1.0]),
            Some([0.0; 3])
        );
    }

    #[test]
    fn boxes_reduce_within_each_area_before_highest_area_selection() {
        let upper = || unit_box([0.0, 2.0, 0.0], [1.0; 3]);
        let lower = || unit_box([0.0, -2.0, 0.0], [1.0; 3]);
        let start = [0.0, -4.0, 0.0];
        let end = [0.0, 4.0, 0.0];
        // An upward query retains the original end even when it hits an area.
        let together = PlacementRegions::new(-10.0, vec![vec![upper(), lower()]]);
        assert_eq!(together.intersect(start, end), Some(end));
        let upper_fraction = upper().fraction(end, start);
        let expected = add(end, scale(sub(start, end), upper_fraction));
        let separate = PlacementRegions::new(-10.0, vec![vec![lower()], vec![upper()]]);
        let together = PlacementRegions::new(-10.0, vec![vec![lower(), upper()]]);
        assert_eq!(separate.intersect(end, start), Some(expected));
        assert_eq!(together.intersect(end, start), Some(expected));
        assert_eq!(
            PlacementRegions::new(-10.0, vec![Vec::new()]).intersect(end, start),
            None
        );
    }
}
