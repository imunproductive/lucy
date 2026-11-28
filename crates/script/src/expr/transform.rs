//! Full affine component-1/model frames shared by native world queries.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityTransform {
    /// Row-major linear map: output[i] = dot(rows[i], input) + translation[i].
    pub rows: [[f64; 3]; 3],
    pub translation: [f64; 3],
}

impl EntityTransform {
    pub const IDENTITY: Self = Self {
        rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        translation: [0.0; 3],
    };

    pub fn from_srt(rotation: [f64; 4], scale: [f64; 3], translation: [f64; 3]) -> Self {
        let [x, y, z, w] = rotation;
        let basis = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - z * w),
                2.0 * (x * z + y * w),
            ],
            [
                2.0 * (x * y + z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - x * w),
            ],
            [
                2.0 * (x * z - y * w),
                2.0 * (y * z + x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        Self {
            rows: std::array::from_fn(|i| std::array::from_fn(|j| basis[i][j] * scale[j])),
            translation,
        }
    }

    pub fn place(&self, point: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| {
            self.rows[i][0] * point[0]
                + self.rows[i][1] * point[1]
                + self.rows[i][2] * point[2]
                + self.translation[i]
        })
    }

    pub fn then(&self, child: &Self) -> Self {
        Self {
            rows: std::array::from_fn(|i| {
                std::array::from_fn(|j| {
                    self.rows[i][0] * child.rows[0][j]
                        + self.rows[i][1] * child.rows[1][j]
                        + self.rows[i][2] * child.rows[2][j]
                })
            }),
            translation: self.place(child.translation),
        }
    }

    /// Invert the complete affine frame, not just its rotation or a shape's bone.
    /// A singular frame has no local point; it is not silently the identity.
    pub fn inverse_point(&self, point: [f64; 3]) -> Option<[f64; 3]> {
        let [a, b, c] = self.rows;
        let cross = |u: [f64; 3], v: [f64; 3]| {
            [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ]
        };
        let bc = cross(b, c);
        let ca = cross(c, a);
        let ab = cross(a, b);
        let determinant = a[0] * bc[0] + a[1] * bc[1] + a[2] * bc[2];
        if !determinant.is_finite() || determinant == 0.0 {
            return None;
        }
        let p = std::array::from_fn::<_, 3, _>(|i| point[i] - self.translation[i]);
        Some(std::array::from_fn(|i| {
            (bc[i] * p[0] + ca[i] * p[1] + ab[i] * p[2]) / determinant
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_uses_translation_rotation_and_nonuniform_scale_once() {
        let frame = EntityTransform {
            rows: [[0.0, -3.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 4.0]],
            translation: [17.0, -9.0, 2.0],
        };
        let point = [2.0, -4.0, 0.5];
        assert_eq!(frame.place(point), [29.0, -5.0, 4.0]);
        assert_eq!(frame.inverse_point([29.0, -5.0, 4.0]), Some(point));
        let singular = EntityTransform {
            rows: [[0.0; 3]; 3],
            ..frame
        };
        assert_eq!(singular.inverse_point([29.0, -5.0, 4.0]), None);
    }

    #[test]
    fn composing_a_bone_frame_preserves_its_full_affine_map() {
        let parent =
            EntityTransform::from_srt([0.0, 0.0, 0.0, 1.0], [2.0, 3.0, 4.0], [10.0, 20.0, 30.0]);
        let bone = EntityTransform {
            translation: [1.0, 2.0, 3.0],
            ..EntityTransform::IDENTITY
        };
        let point = [4.0, 5.0, 6.0];
        assert_eq!(
            parent.then(&bone).place(point),
            parent.place(bone.place(point))
        );
    }
}
