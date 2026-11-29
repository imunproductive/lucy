//! B18220-style sparse publication into initialized full-model rows.
//!
//! Query skeleton rows map by native bone id, not full-model array index.
//! ModelFrames shares immutable bindings; every retained frame owns its rows.

use std::sync::Arc;

use lucy_script::expr::{EntityTransform, ModelFrames};

use super::math::{self, Sqt};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoseKey {
    pub frame: u32,
    pub revision: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameError {
    WidthMismatch,
    RetainedCapacityExceeded,
}

pub struct FramePool {
    rows: Box<[Option<usize>]>,
    slots: Box<[Arc<ModelFrames>]>,
    next: usize,
    latest: Option<(PoseKey, usize)>,
}

impl FramePool {
    /// Two writable slots beyond the caller's exact history retention cover
    /// publication before that tick's old history/foreign snapshots retire.
    pub fn new(initialized: &ModelFrames, query_bones: &[i32], retained_frames: usize) -> Self {
        let rows = query_bones
            .iter()
            .map(|&id| initialized.bone_index(id as u32))
            .collect();
        let slots = (0..retained_frames.saturating_add(2))
            .map(|_| Arc::new(initialized.clone()))
            .collect();
        Self {
            rows,
            slots,
            next: 0,
            latest: None,
        }
    }

    pub fn published(&self) -> Option<Arc<ModelFrames>> {
        self.latest.map(|(_, index)| Arc::clone(&self.slots[index]))
    }

    pub fn publish(
        &mut self,
        key: PoseKey,
        composed: &[Sqt],
    ) -> Result<Arc<ModelFrames>, FrameError> {
        if let Some((previous, index)) = self.latest
            && previous == key
        {
            return Ok(Arc::clone(&self.slots[index]));
        }
        if composed.len() != self.rows.len() {
            return Err(FrameError::WidthMismatch);
        }
        for offset in 0..self.slots.len() {
            let index = (self.next + offset) % self.slots.len();
            let Some(frames) = Arc::get_mut(&mut self.slots[index]) else {
                continue;
            };
            let output = frames.bone_frames_mut();
            for (row, &pose) in self.rows.iter().zip(composed) {
                let Some(row) = *row else {
                    continue;
                };
                // B18220's fourth lanes are not homogeneous coordinates.
                // Preserve XYZ exactly from its native f32 matrix generation;
                // the existing affine interface widens only after calculation.
                let columns = math::matrix_columns(pose);
                output[row] = EntityTransform {
                    rows: [
                        [
                            f64::from(columns[0][0]),
                            f64::from(columns[1][0]),
                            f64::from(columns[2][0]),
                        ],
                        [
                            f64::from(columns[0][1]),
                            f64::from(columns[1][1]),
                            f64::from(columns[2][1]),
                        ],
                        [
                            f64::from(columns[0][2]),
                            f64::from(columns[1][2]),
                            f64::from(columns[2][2]),
                        ],
                    ],
                    translation: [
                        f64::from(columns[3][0]),
                        f64::from(columns[3][1]),
                        f64::from(columns[3][2]),
                    ],
                };
            }
            self.latest = Some((key, index));
            self.next = (index + 1) % self.slots.len();
            return Ok(Arc::clone(&self.slots[index]));
        }
        // A consumer retaining more rows than its declared history is a real
        // ownership failure, not permission to overwrite it or allocate copies
        // on a simulation tick.
        Err(FrameError::RetainedCapacityExceeded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn initialized() -> ModelFrames {
        ModelFrames::from_bones(
            1,
            BTreeMap::from([
                (1, EntityTransform::IDENTITY),
                (140, EntityTransform::IDENTITY),
                (
                    155,
                    EntityTransform {
                        translation: [9.0, 8.0, 7.0],
                        ..EntityTransform::IDENTITY
                    },
                ),
            ]),
            BTreeMap::new(),
        )
    }
    fn pose(x: f32) -> Sqt {
        Sqt {
            translation: [x, 2.0, 3.0, 0.0],
            ..Sqt::IDENTITY
        }
    }

    #[test]
    fn query_ids_update_only_mapped_rows_and_retain_full_model_initialization() {
        let mut pool = FramePool::new(&initialized(), &[140, 999], 2);
        let frame = pool
            .publish(
                PoseKey {
                    frame: 1,
                    revision: 0,
                },
                &[pose(4.0), pose(100.0)],
            )
            .unwrap();
        assert_eq!(frame.bone_count(), 3);
        assert_eq!(
            frame
                .frame(EntityTransform::IDENTITY, Some(140), None)
                .unwrap()
                .translation,
            [4.0, 2.0, 3.0]
        );
        assert_eq!(
            frame
                .frame(EntityTransform::IDENTITY, Some(155), None)
                .unwrap()
                .translation,
            [9.0, 8.0, 7.0]
        );
        assert_eq!(
            frame.frame(EntityTransform::IDENTITY, Some(999), None),
            None
        );
    }

    #[test]
    fn prior_frames_remain_immutable_and_released_slots_are_reused() {
        let mut pool = FramePool::new(&initialized(), &[140], 0);
        let first = pool
            .publish(
                PoseKey {
                    frame: 1,
                    revision: 0,
                },
                &[pose(1.0)],
            )
            .unwrap();
        let second = pool
            .publish(
                PoseKey {
                    frame: 2,
                    revision: 0,
                },
                &[pose(2.0)],
            )
            .unwrap();
        assert!(matches!(
            pool.publish(
                PoseKey {
                    frame: 3,
                    revision: 0
                },
                &[pose(3.0)]
            ),
            Err(FrameError::RetainedCapacityExceeded)
        ));
        assert_eq!(
            first
                .frame(EntityTransform::IDENTITY, Some(140), None)
                .unwrap()
                .translation[0],
            1.0
        );
        let address = Arc::as_ptr(&first);
        drop(first);
        let third = pool
            .publish(
                PoseKey {
                    frame: 3,
                    revision: 0,
                },
                &[pose(3.0)],
            )
            .unwrap();
        assert_eq!(Arc::as_ptr(&third), address);
        assert_eq!(
            second
                .frame(EntityTransform::IDENTITY, Some(140), None)
                .unwrap()
                .translation[0],
            2.0
        );
        assert!(Arc::ptr_eq(
            &third,
            &pool
                .publish(
                    PoseKey {
                        frame: 3,
                        revision: 0
                    },
                    &[pose(9.0)]
                )
                .unwrap()
        ));
    }
}
