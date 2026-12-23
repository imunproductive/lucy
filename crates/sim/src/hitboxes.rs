//! The shapes a shot hits on each body (`game_hitboxes_174.json`, derived
//! by `lucy-assets`, whose `hitboxes` module says where they come from):
//! spheres and capsules in the body's frame (the bots' in their idle pose,
//! the heroes' at rest), its origin at the feet, Y up and +Z forward, each
//! critical or not. They are the shapes of the model's physics body, fixed
//! in its frame: the client's hit test (`0x7FF789B00C50`) tests the
//! animated hit list first, then the physics body (`0x7FF789CFAD50`), whose
//! hit replaces the hit list's. Every hit the client's own shots made on a
//! Training Bot in four game runs (350 of 352, its assembly included) lay on
//! these shapes' surfaces, not on the posed ones (refs report
//! `CombatFeel.md`). A bot with a rig also has its posed shapes
//! ([`crate::bot_animation`]), which a ray meets only where it misses all
//! of these.
//!
//! New: the Python reference hit every body as one capsule from the feet to
//! the mover's height (combat.py `_targets`, `ray_capsule`) and called a
//! hit critical at or above the eye less `HEAD_BELOW`.

use std::{collections::HashMap, fs, io, path::Path, sync::Arc};

use lucy_core::guid::parse_guid;
use lucy_physics::static_ray::Vec3;
use lucy_script::vm::Hardpoints;
use serde::Deserialize;

/// A hit shape in the body's frame: a capsule from `a` to `b`, a sphere
/// when they are the same point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitShape {
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f64,
    /// A hit on it is critical (the body's damage zones list its zone).
    pub critical: bool,
    /// It is on the model's physics body, fixed in the body's frame (this
    /// catalog's), not on the animated hit list (the posed shapes): a ray
    /// that enters one is decided by those (module notes).
    pub fixed: bool,
}

/// A shape of the animated hit list in the frame of the bone it hangs on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoneShape {
    /// The bone's id in the model's skeleton.
    pub bone: u32,
    pub shape: HitShape,
}

/// Every body's [`HitShape`]s and model hardpoints.
#[derive(Debug, Default)]
pub struct HitboxCatalog {
    by_body: HashMap<u64, Arc<[HitShape]>>,
    on_bones: HashMap<u64, Box<[BoneShape]>>,
    hardpoints: HashMap<u64, Arc<Hardpoints>>,
    model_frames: HashMap<u64, Arc<lucy_script::expr::ModelFrames>>,
}

#[derive(Deserialize)]
struct RawBody {
    shapes: Vec<RawShape>,
    /// The same shapes in their bones' frames, in the same order.
    #[serde(default)]
    bone_shapes: Vec<RawBoneShape>,
    #[serde(default)]
    hardpoints: HashMap<String, Vec3>,
    #[serde(default)]
    bone_frames: HashMap<u32, crate::bot_animation::Transform>,
    #[serde(default)]
    attachment_points: HashMap<String, AttachmentPoint>,
    #[serde(default)]
    root_bone: Option<u32>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct AttachmentPoint {
    pub bone: u32,
    pub translation: Vec3,
}

#[derive(Deserialize)]
struct RawBoneShape {
    bone: u32,
    a: Vec3,
    b: Vec3,
    radius: f64,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum RawShape {
    Sphere {
        centre: Vec3,
        radius: f64,
        critical: bool,
    },
    Capsule {
        a: Vec3,
        b: Vec3,
        radius: f64,
        critical: bool,
    },
}

impl HitboxCatalog {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::from_json(&fs::read_to_string(path)?)
    }

    pub fn from_json(text: &str) -> io::Result<Self> {
        let invalid = |error: String| io::Error::new(io::ErrorKind::InvalidData, error);
        let raw: HashMap<String, RawBody> =
            serde_json::from_str(text).map_err(|error| invalid(error.to_string()))?;
        let mut by_body = HashMap::new();
        let mut on_bones = HashMap::new();
        let mut hardpoints = HashMap::new();
        let mut model_frames = HashMap::new();
        for (body, raw) in raw {
            let guid =
                parse_guid(&body).ok_or_else(|| invalid(format!("invalid body {body:?}")))?;
            let shapes: Arc<[HitShape]> = raw
                .shapes
                .into_iter()
                .map(|shape| match shape {
                    RawShape::Sphere {
                        centre,
                        radius,
                        critical,
                    } => HitShape {
                        a: centre,
                        b: centre,
                        radius,
                        critical,
                        fixed: true,
                    },
                    RawShape::Capsule {
                        a,
                        b,
                        radius,
                        critical,
                    } => HitShape {
                        a,
                        b,
                        radius,
                        critical,
                        fixed: true,
                    },
                })
                .collect();
            if !raw.bone_shapes.is_empty() {
                if raw.bone_shapes.len() != shapes.len() {
                    return Err(invalid(format!("body {body}: its shapes do not pair")));
                }
                let placed = raw.bone_shapes.iter().zip(&*shapes);
                on_bones.insert(
                    guid,
                    placed
                        .map(|(raw, shape)| BoneShape {
                            bone: raw.bone,
                            shape: HitShape {
                                a: raw.a,
                                b: raw.b,
                                radius: raw.radius,
                                critical: shape.critical,
                                fixed: false,
                            },
                        })
                        .collect(),
                );
            }
            if !shapes.is_empty() {
                by_body.insert(guid, shapes);
            }
            let points = raw
                .hardpoints
                .into_iter()
                .map(|(id, point)| {
                    parse_guid(&id)
                        .map(|id| (id, point))
                        .ok_or_else(|| invalid(format!("invalid hardpoint {id:?}")))
                })
                .collect::<io::Result<Hardpoints>>()?;
            if !points.is_empty() {
                hardpoints.insert(guid, Arc::new(points));
            }
            if let Some(root) = raw.root_bone {
                let hardpoints = raw
                    .attachment_points
                    .into_iter()
                    .map(|(id, point)| {
                        parse_guid(&id)
                            .map(|id| {
                                (
                                    id,
                                    lucy_script::expr::ModelAttachmentPoint {
                                        bone: point.bone,
                                        translation: point.translation,
                                    },
                                )
                            })
                            .ok_or_else(|| invalid(format!("invalid attachment point {id:?}")))
                    })
                    .collect::<io::Result<std::collections::BTreeMap<_, _>>>()?;
                if !raw.bone_frames.contains_key(&root) {
                    return Err(invalid(format!("body {body} lacks its root bone {root}")));
                }
                let bones = raw
                    .bone_frames
                    .into_iter()
                    .map(|(id, frame)| {
                        (
                            id,
                            lucy_script::expr::EntityTransform::from_srt(
                                frame.rotation,
                                frame.scale,
                                frame.translation,
                            ),
                        )
                    })
                    .collect();
                model_frames.insert(
                    guid,
                    Arc::new(lucy_script::expr::ModelFrames::from_bones(
                        root, bones, hardpoints,
                    )),
                );
            }
        }
        Ok(Self {
            by_body,
            on_bones,
            hardpoints,
            model_frames,
        })
    }

    /// The body's shapes; `None` for a body without any, which keeps the
    /// capsule.
    pub fn for_body(&self, body: u64) -> Option<Arc<[HitShape]>> {
        self.by_body.get(&body).cloned()
    }

    /// The body's animated hit list on its bones; `None` for a body without
    /// one (a bot's is in [`crate::bot_animation`]).
    pub fn on_bones(&self, body: u64) -> Option<&[BoneShape]> {
        self.on_bones.get(&body).map(|shapes| &**shapes)
    }

    /// The body's model hardpoints in its frame; `None` for a body without
    /// any.
    pub fn hardpoints(&self, body: u64) -> Option<Arc<Hardpoints>> {
        self.hardpoints.get(&body).cloned()
    }

    pub(crate) fn model_frames(&self, body: u64) -> Option<Arc<lucy_script::expr::ModelFrames>> {
        self.model_frames.get(&body).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_spheres_capsules_and_hardpoints_and_skips_bodies_without_shapes() {
        let catalog = HitboxCatalog::from_json(
            r#"{
                "0x0400000000001403": {"name": "Training Bot", "model": "0x0D0000000000312E", "shapes": [
                    {"kind": "sphere", "centre": [0.0, 1.5, 0.0], "radius": 0.44, "critical": true},
                    {"kind": "capsule", "a": [0.5, 0.9, 0.0], "b": [0.5, 0.9, 0.8], "radius": 0.1, "critical": false}
                ], "hardpoints": {"0x0DC0000000000001": [0.0, 1.3, 0.1]}},
                "0x0400000000000001": {"name": "Tracer", "shapes": [], "hardpoints": {}}
            }"#,
        )
        .unwrap();
        let shapes = catalog.for_body(0x0400_0000_0000_1403).unwrap();
        assert_eq!(
            *shapes,
            [
                HitShape {
                    a: [0.0, 1.5, 0.0],
                    b: [0.0, 1.5, 0.0],
                    radius: 0.44,
                    critical: true,
                    fixed: true,
                },
                HitShape {
                    a: [0.5, 0.9, 0.0],
                    b: [0.5, 0.9, 0.8],
                    radius: 0.1,
                    critical: false,
                    fixed: true,
                },
            ]
        );
        assert!(catalog.for_body(0x0400_0000_0000_0001).is_none());
        assert!(catalog.for_body(0x0400_0000_0000_0002).is_none());
        assert_eq!(
            *catalog.hardpoints(0x0400_0000_0000_1403).unwrap(),
            Hardpoints::from([(0x0dc0_0000_0000_0001, [0.0, 1.3, 0.1])])
        );
        assert!(catalog.hardpoints(0x0400_0000_0000_0001).is_none());
    }
}

#[cfg(test)]
mod model_frame_tests {
    use super::*;
    use lucy_script::expr::EntityTransform;

    #[test]
    fn posed_bones_and_hardpoints_share_one_cached_definition_source() {
        let catalog = HitboxCatalog::from_json(
            r#"{
            "0x0400000000000024":{
                "shapes":[],"root_bone":7,
                "bone_frames":{"7":{"rotation":[0,0,0,1],
                    "scale":[2,3,4],"translation":[1,2,3]}},
                "attachment_points":{"0x0DC000000000002A":{
                    "bone":7,"translation":[0.5,1,1.5]}}
            }
        }"#,
        )
        .unwrap();
        let first = catalog.model_frames(0x0400_0000_0000_0024).unwrap();
        let second = catalog.model_frames(0x0400_0000_0000_0024).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let root = EntityTransform {
            translation: [10.0, 20.0, 30.0],
            ..EntityTransform::IDENTITY
        };
        assert_eq!(first.frame(root, None, None), Some(root));
        assert_eq!(first.frame(root, Some(0), None), Some(root));
        assert_eq!(
            first.frame(root, Some(7), None).unwrap().translation,
            [11.0, 22.0, 33.0]
        );
        assert_eq!(
            first
                .frame(root, None, Some(0x0dc0_0000_0000_002a))
                .unwrap()
                .translation,
            [12.0, 25.0, 39.0]
        );
    }
}
