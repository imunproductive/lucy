//! The pose a shot meets a hero in.
//!
//! The client tests a shot against the hero's hit list on the bones of his
//! compiled gameplay pose, which it evaluates for the two ticks around the
//! shot's view time and blends (`0x7FF789AE0AC0`, each tick `0x7FF789ADF1D0`
//! → `0x7FF789ADEFC0` → `B1B110`; refs report `HeroHitShapes.md`). Its
//! inputs come from the tick's movement record alone, not from the live
//! updater: no animation requests, no landing impact, no turn residual.
//!
//! That is **not** the pose attachments use
//! ([`super::body::BodyPose::frames`]), which follows what the client draws:
//! while Reinhardt's barrier is up, his arm is raised there and down here.
//! Do not unify the two.
//!
//! A body keeps each tick's inputs ([`HitPose`]); the evaluation runs when a
//! ray first comes within the body's reach, once for all the shots that see
//! that tick.

use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};

use crate::{
    bot_animation::Transform,
    hitboxes::{BoneShape, HitShape},
};

use super::{
    body::{PoseCatalog, PoseSet},
    eval::{Evaluator, Inputs, NativeSwitches},
    math::Sqt,
};

/// A hero's hit list on the bones of his compiled skeleton.
pub struct HitRig {
    /// Whose, for the log.
    hero: Box<str>,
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
    /// The first pose that could not be evaluated is logged.
    reported: Once,
}

impl HitRig {
    /// Fails without a compiled set, or when its skeleton lacks a bone a
    /// shape hangs on: the body keeps its static shapes.
    pub fn new(
        hero: &str,
        pose: Arc<PoseSet>,
        catalog: Arc<PoseCatalog>,
        switches: NativeSwitches,
        shapes: &[BoneShape],
        rest: Arc<[HitShape]>,
    ) -> Result<Self, String> {
        let skeleton = &pose
            .set
            .compiled
            .as_ref()
            .ok_or("no compiled animation set")?
            .skeleton;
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
                    .position(|&id| u32::try_from(id) == Ok(bone))
                    .ok_or_else(|| format!("bone {bone} is not in its compiled skeleton"))?;
                reach =
                    reach.max(chains[row] + length(shape.a).max(length(shape.b)) + shape.radius);
                Ok((row, shape))
            })
            .collect::<Result<Box<[_]>, String>>()?;
        Ok(Self {
            hero: hero.into(),
            reported: Once::new(),
            pose,
            catalog,
            switches,
            evaluator: Mutex::new(Evaluator::new(bones)),
            shapes,
            rest,
            reach: reach * 1.5,
        })
    }

    fn place(&self, cells: &[Option<u64>]) -> Option<Box<[HitShape]>> {
        let inputs = Inputs {
            parameters: cells,
            catalog: &self.catalog.catalog,
        };
        let mut evaluator = self
            .evaluator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let bones = evaluator
            .evaluate(&self.pose.set, &inputs, self.switches)
            .inspect_err(|error| {
                self.reported.call_once(|| {
                    tracing::warn!(
                        target: "lucy::model_pose",
                        "{}: no hit pose ({error}); shots meet the rest shapes, crouched the capsule",
                        self.hero
                    );
                });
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
    crouched: bool,
    placed: OnceLock<Option<Box<[HitShape]>>>,
}

impl HitPose {
    pub(super) fn new(rig: Arc<HitRig>, cells: Box<[Option<u64>]>, crouched: bool) -> Self {
        Self {
            rig,
            cells,
            crouched,
            placed: OnceLock::new(),
        }
    }

    /// The hit list in the body's frame, evaluated on the first call. A
    /// pose the server cannot evaluate gives the rest shapes, and None
    /// crouched, which they cannot follow: the body is its capsule then.
    pub fn shapes(&self) -> Option<&[HitShape]> {
        self.placed
            .get_or_init(|| self.rig.place(&self.cells))
            .as_deref()
            .or_else(|| (!self.crouched).then_some(&*self.rig.rest))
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

    /// The bones a 104319 client tested its shots on, read inside its hit
    /// test (refs evidence `SoldierSpread/held2` and `aim1`), against the
    /// hit pose of the same view.
    #[test]
    #[ignore = "requires derived 104319 game data"]
    fn a_heros_hit_pose_is_the_one_the_client_tests() {
        struct Case {
            what: &'static str,
            body: u64,
            /// The view of the shot in ticks.
            view: f64,
            /// First and last tick in the air.
            air: Option<(u32, u32)>,
            pitch: i16,
            bones: [(i32, [f32; 3]); 5],
        }
        const ROADHOG: u64 = 0x0400_0000_0000_028F;
        const BRIGITTE: u64 = 0x0400_0000_0000_1B1B;
        let cases = [
            Case {
                what: "falling",
                body: ROADHOG,
                view: 4111.0 - 8.25,
                air: Some((4064, 4105)),
                pitch: 0,
                bones: [
                    (17, [-0.06513, 1.69903, 0.43119]),
                    (28, [0.66761, 0.95778, -0.25647]),
                    (14, [0.53397, 1.30555, -0.11476]),
                    (55, [-0.69462, 1.57062, -0.17652]),
                    (99, [-0.23926, 0.62279, -0.33372]),
                ],
            },
            // The pose changes at once: no crossfade out of the fall.
            Case {
                what: "four ticks after landing",
                body: ROADHOG,
                view: 4118.0 - 8.1875,
                air: Some((4064, 4105)),
                pitch: 0,
                bones: [
                    (17, [-0.24172, 1.62163, 0.22266]),
                    (28, [0.75842, 1.14321, 0.03979]),
                    (14, [0.56263, 1.45945, -0.10351]),
                    (55, [-0.73582, 1.14146, -0.36939]),
                    (99, [-0.56242, 0.42485, -0.06664]),
                ],
            },
            Case {
                what: "looking up 44.6 degrees",
                body: ROADHOG,
                view: 3461.0 - 6.3125,
                air: None,
                pitch: -8116,
                bones: [
                    (17, [-0.25916, 1.66352, 0.03406]),
                    (28, [0.76088, 1.15338, -0.08816]),
                    (14, [0.53711, 1.43281, -0.26343]),
                    (55, [-0.74921, 0.99888, -0.3254]),
                    (99, [-0.56864, 0.41706, -0.0589]),
                ],
            },
            // Her barrier is up, and drawn on the raised bone 44; the hit
            // test has it where it is without the barrier.
            Case {
                what: "Brigitte behind her barrier",
                body: BRIGITTE,
                view: 3363.0 - 6.375,
                air: None,
                pitch: -574,
                bones: [
                    (44, [0.41742, 1.10701, 0.3295]),
                    (17, [-0.00491, 1.5268, 0.01729]),
                    (28, [0.2832, 1.08365, 0.24075]),
                    (14, [0.33967, 1.22024, 0.06496]),
                    (55, [-0.14673, 1.25942, -0.34167]),
                ],
            },
        ];
        let data = lucy_testkit::runtime_dir().join("data");
        let catalog = Arc::new(PoseCatalog::load(data.join(PACK)).unwrap());
        let hitboxes =
            crate::hitboxes::HitboxCatalog::load(data.join("game_hitboxes_174.json")).unwrap();
        for case in cases {
            let pose = catalog.body(case.body).unwrap();
            let rig = HitRig::new(
                case.what,
                Arc::clone(&pose),
                Arc::clone(&catalog),
                NATIVE_SWITCHES,
                hitboxes.on_bones(case.body).unwrap(),
                hitboxes.for_body(case.body).unwrap(),
            )
            .unwrap();
            let mut body = PoseSource {
                catalog: Arc::clone(&catalog),
                pose,
                rest: hitboxes.model_frames(case.body).unwrap(),
                switches: NATIVE_SWITCHES,
                hit: Some(Arc::new(rig)),
            }
            .start()
            .unwrap();
            let earlier = case.view.floor() as u32;
            let mut ticks = Vec::new();
            for frame in earlier - 80..=earlier + 1 {
                let (mut movement, mut terrain) = standing(frame);
                movement.last_input_frame = 0;
                movement.encoded_pitch = case.pitch;
                if let Some((first, _)) = case.air.filter(|air| (air.0..=air.1).contains(&frame)) {
                    // The jump as its log has it: 5.72 m/s up, 17.5 m/s² down.
                    let speed = 5.719_726_6 - 0.280_3 * (frame - first) as f32;
                    movement.flags = 0x405;
                    movement.world_velocity[1] = speed;
                    movement.vertical_velocity = speed;
                    terrain.flags = 0x405;
                    terrain.velocity[1] = speed;
                    terrain.stored_vertical_velocity = speed;
                }
                body.tick(PoseTick {
                    frame,
                    movement,
                    terrain,
                    scene: None,
                    events: &[],
                    categories: [0; 3],
                });
                if frame >= earlier {
                    let hit = body.hit_pose().unwrap();
                    let rig = &hit.rig;
                    let inputs = Inputs {
                        parameters: &hit.cells,
                        catalog: &rig.catalog.catalog,
                    };
                    let mut evaluator = rig.evaluator.lock().unwrap();
                    let bones = evaluator
                        .evaluate(&rig.pose.set, &inputs, NATIVE_SWITCHES)
                        .unwrap();
                    ticks.push(bones.to_vec());
                    drop(evaluator);
                    // The reach a ray is turned away by holds every shape.
                    for shape in hit.shapes().unwrap() {
                        for end in [shape.a, shape.b] {
                            let far = end.iter().map(|x| x * x).sum::<f64>().sqrt() + shape.radius;
                            assert!(far < hit.reach(), "{}: {far}", case.what);
                        }
                    }
                }
            }
            let share = case.view.fract() as f32;
            let compiled = catalog.body(case.body).unwrap();
            let ids = &compiled.set.compiled.as_ref().unwrap().skeleton.bones;
            for (bone, client) in case.bones {
                let row = ids.iter().position(|&id| id == bone).unwrap();
                let [from, to] = [0, 1].map(|tick| ticks[tick][row].translation);
                let ours: [f32; 3] = std::array::from_fn(|k| from[k] + (to[k] - from[k]) * share);
                assert!(
                    (0..3).all(|k| (ours[k] - client[k]).abs() < 2e-4),
                    "{}: bone {bone} at {ours:?}, the client's at {client:?}",
                    case.what
                );
            }
        }
    }

    /// A pose without a value for a parameter it reads: standing, shots meet
    /// the rest shapes; crouched, the capsule, not a standing man's shapes.
    #[test]
    #[ignore = "requires derived 104319 game data"]
    fn a_pose_that_cannot_be_evaluated_leaves_the_rest_shapes_or_the_capsule() {
        use crate::hitscan::{HitShapes, TargetPose};

        const ROADHOG: u64 = 0x0400_0000_0000_028F;
        let data = lucy_testkit::runtime_dir().join("data");
        let catalog = Arc::new(PoseCatalog::load(data.join(PACK)).unwrap());
        let hitboxes =
            crate::hitboxes::HitboxCatalog::load(data.join("game_hitboxes_174.json")).unwrap();
        let pose = catalog.body(ROADHOG).unwrap();
        let cells = pose.set.compiled.as_ref().unwrap().parameters.len();
        let rest = hitboxes.for_body(ROADHOG).unwrap();
        let rig = Arc::new(
            HitRig::new(
                "Roadhog",
                pose,
                catalog,
                NATIVE_SWITCHES,
                hitboxes.on_bones(ROADHOG).unwrap(),
                Arc::clone(&rest),
            )
            .unwrap(),
        );
        let target = |crouched, height, shapes: Option<HitShapes>| TargetPose {
            feet: [0.0; 3],
            height,
            radius: 0.5,
            eye: height - 0.2,
            yaw: 0.0,
            shapes: shapes.or_else(|| {
                let cells = vec![None; cells].into_boxed_slice();
                let failed = Arc::new(HitPose::new(Arc::clone(&rig), cells, crouched));
                Some(HitShapes::posed(&failed))
            }),
        };
        let level =
            |target: &TargetPose, y| target.entry([0.0, y, 5.0], [0.0, 0.0, -1.0], 10.0, 0.0);
        let standing = target(false, 2.0, None);
        let at_rest = target(false, 2.0, Some(HitShapes::Placed(rest)));
        for y in [0.5, 1.0, 1.5, 2.2] {
            assert!(level(&standing, y).is_some(), "{y}");
            assert_eq!(level(&standing, y), level(&at_rest, y), "{y}");
        }
        let crouched = target(true, 1.2, None);
        assert_eq!(level(&crouched, 0.6), Some((4.5, None)));
        assert_eq!(level(&crouched, 1.5), None);
    }
}
