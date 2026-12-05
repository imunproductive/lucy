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

    pub(crate) fn from_position_yaw(translation: [f64; 3], yaw: i32) -> Self {
        let (sin, cos) = (f64::from(yaw) * (std::f64::consts::TAU / 65_536.0)).sin_cos();
        Self {
            rows: [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
            translation,
        }
    }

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

    #[test]
    fn pose_query_defaults_resolve_only_the_known_component_root() {
        use crate::vm::{Site, World};

        struct Pose;
        impl World for Pose {
            fn entity_position(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
                (entity == 7).then_some([10.0, 20.0, 30.0])
            }
            fn entity_yaw(&self, _site: Site, entity: u32) -> Option<i32> {
                (entity == 7).then_some(0)
            }
        }
        impl crate::expr::Context for Pose {
            fn entity_position(&mut self, entity: u32) -> Option<[f64; 3]> {
                (entity == 7).then_some([10.0, 20.0, 30.0])
            }
            fn entity_yaw(&mut self, entity: u32) -> Option<i32> {
                (entity == 7).then_some(0)
            }
        }
        let site = Site {
            entity: 7,
            instance: 1,
            graph: 42,
            node: None,
        };
        let mut pose = Pose;
        let expected = Some(EntityTransform {
            translation: [10.0, 20.0, 30.0],
            ..EntityTransform::IDENTITY
        });
        for bone in [None, Some(0)] {
            assert_eq!(
                World::entity_transform(&pose, site, 7, bone, None),
                expected
            );
            assert_eq!(
                crate::expr::Context::entity_transform(&mut pose, 7, bone, None),
                expected
            );
        }
        for (entity, bone, hardpoint) in [(8, None, None), (7, Some(1), None), (7, None, Some(42))]
        {
            assert_eq!(
                World::entity_transform(&pose, site, entity, bone, hardpoint),
                None
            );
            assert_eq!(
                crate::expr::Context::entity_transform(&mut pose, entity, bone, hardpoint),
                None
            );
        }
    }
}

/// One authored hardpoint's parent bone and translation in that bone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelAttachmentPoint {
    pub bone: u32,
    pub translation: [f64; 3],
}

/// One immutable posed row set. Frame pools clone the rows once per slot;
/// candidates, history and queries retain an `Arc<ModelFrames>`. Bone ids and
/// hardpoint bindings are shared across every slot of the same model.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelFrames {
    pub root: u32,
    layout: std::sync::Arc<ModelFrameLayout>,
    frames: Box<[EntityTransform]>,
}

#[derive(Debug, PartialEq)]
struct ModelFrameLayout {
    bones: Box<[u32]>,
    hardpoints: std::collections::BTreeMap<u64, ModelAttachmentPoint>,
}

impl ModelFrames {
    /// Construct the initialized native model store from unique sorted ids.
    pub fn from_bones(
        root: u32,
        bones: std::collections::BTreeMap<u32, EntityTransform>,
        hardpoints: std::collections::BTreeMap<u64, ModelAttachmentPoint>,
    ) -> Self {
        let (bones, frames): (Vec<_>, Vec<_>) = bones.into_iter().unzip();
        Self {
            root,
            layout: std::sync::Arc::new(ModelFrameLayout {
                bones: bones.into_boxed_slice(),
                hardpoints,
            }),
            frames: frames.into_boxed_slice(),
        }
    }

    /// Resolve a model-store row once while binding a compiled query skeleton.
    pub fn bone_index(&self, bone: u32) -> Option<usize> {
        self.layout.bones.binary_search(&bone).ok()
    }

    /// Mutable rows are available only to the uniquely owned pool slot.
    /// Consumers hold immutable Arcs, so retained history cannot be overwritten.
    pub fn bone_frames_mut(&mut self) -> &mut [EntityTransform] {
        &mut self.frames
    }

    pub fn bone_count(&self) -> usize {
        self.frames.len()
    }

    /// Native parent-node and local offset without composing a world frame.
    pub fn attachment(&self, bone: u32, hardpoint: Option<u64>) -> Option<ModelAttachmentPoint> {
        match hardpoint {
            Some(id) => self.layout.hardpoints.get(&id).copied(),
            None if bone == 0 || self.bone_index(bone).is_some() => Some(ModelAttachmentPoint {
                bone,
                translation: [0.0; 3],
            }),
            None => None,
        }
    }

    /// Resolve a root frame, explicit model bone, or authored hardpoint.
    /// None/None and native node0 select the component1 root before bones.
    /// B71FD0 supplies this same frame to action8 through B4ADA0/B76A30.
    pub fn frame(
        &self,
        root: EntityTransform,
        bone: Option<u32>,
        hardpoint: Option<u64>,
    ) -> Option<EntityTransform> {
        let (bone, offset) = if let Some(hardpoint) = hardpoint {
            let point = self.layout.hardpoints.get(&hardpoint)?;
            (point.bone, point.translation)
        } else if let Some(bone) = bone {
            (bone, [0.0; 3])
        } else {
            return Some(root);
        };
        let mut frame = if bone == 0 {
            root
        } else {
            root.then(&self.frames[self.bone_index(bone)?])
        };
        frame.translation = frame.place(offset);
        Some(frame)
    }
}

#[cfg(test)]
mod model_frame_tests {
    use super::*;

    #[test]
    fn root_bone_and_hardpoint_are_distinct_frames_from_one_source() {
        let root = EntityTransform {
            translation: [10.0, 20.0, 30.0],
            ..EntityTransform::IDENTITY
        };
        let bone =
            EntityTransform::from_srt([0.0, 0.0, 0.0, 1.0], [2.0, 3.0, 4.0], [1.0, 2.0, 3.0]);
        let frames = ModelFrames::from_bones(
            7,
            std::collections::BTreeMap::from([(7, bone)]),
            std::collections::BTreeMap::from([(
                42,
                ModelAttachmentPoint {
                    bone: 7,
                    translation: [0.5, 1.0, 1.5],
                },
            )]),
        );
        assert_eq!(frames.frame(root, None, None), Some(root));
        // B71FD0 resolves zero as component1, not the first skeleton bone.
        assert_eq!(frames.frame(root, Some(0), None), Some(root));
        assert_eq!(frames.frame(root, Some(7), None), Some(root.then(&bone)));
        assert_eq!(
            frames.frame(root, None, Some(42)).unwrap().translation,
            [12.0, 25.0, 39.0]
        );
        assert_eq!(frames.frame(root, Some(99), None), None);
        assert_eq!(frames.frame(root, None, Some(99)), None);
    }

    #[test]
    fn posed_pool_slots_share_bindings_but_preserve_retained_rows() {
        let initialized = ModelFrames::from_bones(
            7,
            std::collections::BTreeMap::from([(7, EntityTransform::IDENTITY)]),
            std::collections::BTreeMap::new(),
        );
        let retained = std::sync::Arc::new(initialized.clone());
        let mut next = initialized.clone();
        let row = next.bone_index(7).unwrap();
        next.bone_frames_mut()[row].translation = [1.0, 2.0, 3.0];
        assert!(std::sync::Arc::ptr_eq(&retained.layout, &next.layout));
        assert_eq!(
            retained.frame(EntityTransform::IDENTITY, Some(7), None),
            Some(EntityTransform::IDENTITY)
        );
        assert_eq!(
            next.frame(EntityTransform::IDENTITY, Some(7), None)
                .unwrap()
                .translation,
            [1.0, 2.0, 3.0]
        );
    }
}
