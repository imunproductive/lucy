//! The pose a shot meets a hero in.
//!
//! The client tests a shot against the hero's hit list on the bones of his
//! compiled gameplay pose, which it evaluates for the two ticks around the
//! shot's view time and blends (`0x7FF789AE0AC0`, each tick `0x7FF789ADF1D0`
//! → `0x7FF789ADEFC0` → `B1B110`; refs report `HeroHitShapes.md`). Its
//! inputs are the tick's movement record and the records before it, not the
//! live updater: no animation requests, no landing impact, no turn residual.
//!
//! That is **not** the pose attachments use
//! ([`super::body::BodyPose::frames`]), which follows what the client draws:
//! while Reinhardt's barrier is up, his arm is raised there and down here.
//! Do not unify the two.
//!
//! A body keeps each tick's inputs ([`HitPose`]); the evaluation runs when a
//! ray first comes within the body's reach, once for all the shots that see
//! that tick.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::{
    bot_animation::Transform,
    hitboxes::{BoneShape, HitShape},
};

use super::{
    body::{PoseCatalog, PoseSet},
    eval::{Evaluator, History, Inputs, NativeSwitches},
    math::Sqt,
};

/// A hero's hit list on the bones of his compiled skeleton.
pub struct HitRig {
    pose: Arc<PoseSet>,
    catalog: Arc<PoseCatalog>,
    switches: NativeSwitches,
    /// Each shape in its bone's frame, with the bone's row.
    shapes: Box<[(usize, HitShape)]>,
    /// The shapes at rest, for a pose the server cannot evaluate.
    rest: Arc<[HitShape]>,
    /// A ray farther than this from the feet is not worth a pose: the
    /// longest bone chain at rest with the shape at its end, and half again
    /// (assumption: no pose stretches a hero's bones by more).
    reach: f64,
    /// Its buffers, shared by the bodies of this kind.
    evaluator: Mutex<Evaluator>,
}

impl HitRig {
    /// None without a compiled set, or when its skeleton lacks a bone a
    /// shape hangs on.
    pub fn new(
        pose: Arc<PoseSet>,
        catalog: Arc<PoseCatalog>,
        switches: NativeSwitches,
        shapes: &[BoneShape],
        rest: Arc<[HitShape]>,
    ) -> Option<Self> {
        let skeleton = &pose.set.compiled.as_ref()?.skeleton;
        let bones = skeleton.bones.len();
        let length = |[x, y, z]: [f64; 3]| (x * x + y * y + z * z).sqrt();
        let mut chains: Vec<f64> = Vec::with_capacity(bones);
        for (row, &parent) in skeleton.rest.iter().zip(&skeleton.parents) {
            let [x, y, z, _] = row.translation.map(f64::from);
            let before = usize::try_from(parent).map_or(0.0, |parent| chains[parent]);
            chains.push(before + length([x, y, z]));
        }
        let mut reach = 0.0_f64;
        let shapes = shapes
            .iter()
            .map(|&BoneShape { bone, shape }| {
                let row = skeleton
                    .bones
                    .iter()
                    .position(|&id| u32::try_from(id) == Ok(bone))?;
                reach =
                    reach.max(chains[row] + length(shape.a).max(length(shape.b)) + shape.radius);
                Some((row, shape))
            })
            .collect::<Option<Box<[_]>>>()?;
        (!shapes.is_empty()).then_some(Self {
            pose,
            catalog,
            switches,
            evaluator: Mutex::new(Evaluator::new(bones)),
            shapes,
            rest,
            reach: reach * 1.5,
        })
    }

    fn place(&self, cells: &[Option<u64>], history: &History) -> Option<Box<[HitShape]>> {
        let inputs = Inputs {
            parameters: cells,
            catalog: &self.catalog.catalog,
            history: Some(history),
        };
        let mut evaluator = self
            .evaluator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let bones = evaluator
            .evaluate(&self.pose.set, &inputs, self.switches)
            .inspect_err(|error| {
                tracing::warn!(target: "lucy::model_pose", "hit pose: {error}; the rest shapes stay");
            })
            .ok()?;
        Some(
            self.shapes
                .iter()
                .map(|&(row, shape)| on_bone(&bones[row], shape))
                .collect(),
        )
    }
}

/// `shape` where its bone is: the client tests it in the bone's frame, so
/// the bone's scale scales its radius too.
fn on_bone(bone: &Sqt, shape: HitShape) -> HitShape {
    let [x, y, z, _] = bone.translation.map(f64::from);
    let [sx, sy, sz, _] = bone.scale.map(f64::from);
    let bone = Transform {
        rotation: bone.rotation.map(f64::from),
        scale: [sx, sy, sz],
        translation: [x, y, z],
    };
    HitShape {
        a: bone.place(shape.a),
        b: bone.place(shape.b),
        radius: shape.radius * sx.max(sy).max(sz),
        ..shape
    }
}

/// One tick of a hero's hit pose: its inputs, and the shapes once asked for.
pub struct HitPose {
    rig: Arc<HitRig>,
    /// The compiled set's parameters as the client's hit test resolves them.
    cells: Box<[Option<u64>]>,
    history: History,
    placed: OnceLock<Option<Box<[HitShape]>>>,
}

impl HitPose {
    pub(super) fn new(rig: Arc<HitRig>, cells: Box<[Option<u64>]>, history: History) -> Self {
        Self {
            rig,
            cells,
            history,
            placed: OnceLock::new(),
        }
    }

    /// The hit list in the body's frame, evaluated on the first call.
    pub fn shapes(&self) -> &[HitShape] {
        self.placed
            .get_or_init(|| self.rig.place(&self.cells, &self.history))
            .as_deref()
            .unwrap_or(&self.rig.rest)
    }

    /// How far from the feet a shape can be.
    pub fn reach(&self) -> f64 {
        self.rig.reach
    }
}

impl std::fmt::Debug for HitPose {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "HitPose({:016X})", self.rig.pose.set.guid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_pose::{
        body::{NATIVE_SWITCHES, PACK, PoseSource, PoseTick},
        tests::standing,
    };

    #[test]
    #[ignore = "scratch"]
    fn scratch_replay() {
        let data = lucy_testkit::runtime_dir().join("data");
        let catalog = Arc::new(PoseCatalog::load(data.join(PACK)).unwrap());
        let hitboxes =
            crate::hitboxes::HitboxCatalog::load(data.join("game_hitboxes_174.json")).unwrap();
        let text = std::fs::read_to_string("D:/Temp/soldierspread/replay.txt").unwrap();
        let mut current = (String::new(), None);
        for line in text.lines() {
            let p: Vec<&str> = line.split(' ').collect();
            let key = format!("{}:{}", p[0], p[1]);
            let body = u64::from_str_radix(p[2], 16).unwrap();
            if current.0 != key {
                let pose = catalog.body(body).unwrap();
                let hit = HitRig::new(
                    Arc::clone(&pose),
                    Arc::clone(&catalog),
                    NATIVE_SWITCHES,
                    hitboxes.on_bones(body).unwrap(),
                    hitboxes.for_body(body).unwrap(),
                )
                .unwrap();
                println!("REACH {key} {}", hit.reach);
                let source = PoseSource {
                    catalog: Arc::clone(&catalog),
                    pose,
                    rest: hitboxes.model_frames(body).unwrap(),
                    switches: NATIVE_SWITCHES,
                    hit: Some(Arc::new(hit)),
                };
                current = (key.clone(), Some(source.start().unwrap()));
            }
            let pose = current.1.as_mut().unwrap();
            let frame: u32 = p[3].parse().unwrap();
            let flags: u32 = p[5].parse().unwrap();
            let vector = |text: &str| -> [f32; 4] {
                let v: Vec<f32> = text.split(',').map(|x| x.parse().unwrap()).collect();
                [v[0], v[1], v[2], 0.0]
            };
            let (position, velocity) = (vector(p[6]), vector(p[7]));
            let (mut movement, mut terrain) = standing(frame);
            movement.flags = flags;
            movement.last_input_frame = 0;
            movement.position = position;
            movement.world_velocity = velocity;
            movement.vertical_velocity = velocity[1];
            terrain.flags = flags;
            terrain.position = position;
            terrain.velocity = velocity;
            terrain.stored_vertical_velocity = velocity[1];
            pose.tick(PoseTick {
                frame,
                movement,
                terrain,
                scene: None,
                events: &[],
                categories: [0; 3],
            });
            if p[4] != "1" {
                continue;
            }
            let hit = pose.hit_pose().unwrap();
            let far = hit
                .shapes()
                .iter()
                .flat_map(|s| {
                    [s.a, s.b].map(|p| p.iter().map(|x| x * x).sum::<f64>().sqrt() + s.radius)
                })
                .fold(0.0, f64::max);
            assert!(
                far < hit.reach() / 1.5,
                "{key} {frame}: {far} {}",
                hit.reach()
            );
            let rig = &hit.rig;
            for (kind, history) in [("hist", Some(&hit.history)), ("nohist", None)] {
                let inputs = Inputs {
                    parameters: &hit.cells,
                    catalog: &rig.catalog.catalog,
                    history,
                };
                let mut evaluator = rig.evaluator.lock().unwrap();
                let bones = evaluator
                    .evaluate(&rig.pose.set, &inputs, NATIVE_SWITCHES)
                    .unwrap();
                let ids = &rig.pose.set.compiled.as_ref().unwrap().skeleton.bones;
                for (bone, sqt) in ids.iter().zip(bones) {
                    println!(
                        "POSE native {kind}.{key} {frame} {bone} {:?}",
                        &sqt.translation[..3]
                    );
                }
            }
        }
    }
}
