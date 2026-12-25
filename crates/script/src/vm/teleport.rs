//! A teleport (`STU_746F8777`: Translocator `0C19` st8/st61, Meteor
//! Strike's landing `0C51` st3) and the search for a free place that feeds
//! the Translocator's (`STU_C3CA88AA`, `0C19` st7).
//!
//! Client (image base 0x7FF788F10000; `refs/reports/Doomfist.md`, last
//! sections, and `refs/evidence/PharahEmote/translocator-free-place-asm.txt`).
//!
//! The teleport moves the body at once, not over its duration: the begin
//! `0x7FF78980D3C0` reads its values (`0x7FF789BB3350`) and posts event 1
//! without a delay, which puts the body at `m_AF774F7D` at rest, facing
//! `m_E3779CD0` degrees when that is set (`0x7FF7897F46B0`). The state then
//! lasts `m_2B98273A` seconds, at least a frame, for the camera.
//!
//! The search (begin `0x7FF789BA32C0`, update `0x7FF789BC7820`) looks again
//! only once its source `m_69232622` has moved by `m_5154A0FD` metres. It
//! keeps the last free place (`m_CC27E08A`, feet), and says from the first
//! one on that it has one (`m_264326B3`).

use super::*;
use crate::weapons::profile_reference;
use lucy_physics::{
    contact::math::{Vec3, add, dot, scale, sub},
    mover::trial::{PlacedCapsule, length_of},
};
use placement::{PlacementCast, PlacementOverlap};

const SEARCH: &str = "STU_C3CA88AA";
const PLACE: &str = "m_CC27E08A";
const FOUND: &str = "m_264326B3";
/// The rays stop this short of what they meet.
const GAP: f32 = 0.01;
/// The square of the least move of the source that starts a new search.
const LEAST_MOVE: f32 = 0.004;
/// A destination this far out (squared) is none.
const TOO_FAR: f32 = 1e10;
/// A teleport lasts at least a frame.
const FRAME_SECONDS: f32 = 0.016;

/// What a search found last. Bits, so that states compare exactly.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FreePlace {
    /// The square of the move of the source it waits for.
    spacing: u32,
    /// The source it last searched from.
    source: Option<[u32; 3]>,
    place: [u32; 3],
    found: bool,
}

impl FreePlace {
    fn outputs(self) -> [(&'static str, Value); 2] {
        [
            (PLACE, vector(self.place)),
            (FOUND, Value::Bool(self.found)),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Teleport {
    position: [u32; 3],
    /// Where the body stood when it began: the owner's camera flies from
    /// there. Her client reads it as known (`+0x1C0`, flag `+0x34D`,
    /// `0x7FF7897F4520`), so zero sent the camera to the map's origin.
    start: [u32; 3],
    /// In movement units; None: the body keeps its own.
    yaw: Option<i32>,
    pub(crate) end_ms: u64,
}

impl Teleport {
    pub(crate) fn position(self) -> [f64; 3] {
        self.position.map(|lane| f64::from(f32::from_bits(lane)))
    }

    pub(crate) fn start(self) -> [f64; 3] {
        self.start.map(|lane| f64::from(f32::from_bits(lane)))
    }

    pub(super) fn motion(self) -> Motion {
        Motion::Teleport {
            position: self.position(),
            yaw: self.yaw,
        }
    }
}

/// What a search asks of the world.
struct Room {
    capsule: PlacedCapsule,
    profile: Option<u64>,
    ignore: [u32; 1],
}

fn vector(bits: [u32; 3]) -> Value {
    Value::Vector(bits.map(|lane| f64::from(f32::from_bits(lane))))
}

fn up(height: f32) -> Vec3 {
    [0.0, height, 0.0]
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn begin_free_place(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        for unread in ["m_3F349C3F", "m_1A230E11"] {
            if configured(node, unread) {
                let site = self.site(key.instance, node);
                self.assume(site, &format!("{SEARCH} {unread}"), "is not read");
            }
        }
        let least = self.teleport_number(key.instance, node, "m_5154A0FD");
        let result = self.search_place(
            key,
            node,
            FreePlace {
                spacing: LEAST_MOVE.max(least * least).to_bits(),
                ..FreePlace::default()
            },
        );
        self.state_mut(key).expect("search").kind = StateKind::FreePlace(result);
        for (slot, (name, value)) in result.outputs().into_iter().enumerate() {
            self.bind_ray_output(key, node, name, slot as u8, value, depth)?;
        }
        self.register_tick(key, self.machine.now_ms);
        Ok(())
    }

    pub(super) fn update_free_place(
        &mut self,
        key: StateKey,
        node: &Node,
        last: FreePlace,
    ) -> Result<(), InitFault> {
        let result = self.search_place(key, node, last);
        self.state_mut(key).expect("search").kind = StateKind::FreePlace(result);
        for ((name, value), (_, old)) in result.outputs().into_iter().zip(last.outputs()) {
            if value != old {
                self.set_ray_output(key, node, name, value)?;
            }
        }
        Ok(())
    }

    /// The search once more, if the source moved enough since `last`.
    fn search_place(&mut self, key: StateKey, node: &Node, last: FreePlace) -> FreePlace {
        let id = key.instance;
        let Some(Value::Vector(source)) =
            self.evaluate_quietly(id, node, field(&node.fields, "m_69232622"))
        else {
            return last;
        };
        let source = source.map(|lane| lane as f32);
        if source.iter().any(|lane| !lane.is_finite()) {
            return last;
        }
        let bits = source.map(f32::to_bits);
        let mut result = FreePlace {
            source: Some(bits),
            ..last
        };
        match last.source {
            Some(from) => {
                let moved = sub(from.map(f32::from_bits), source);
                if dot(moved, moved) < f32::from_bits(last.spacing) {
                    return last;
                }
            }
            None => result.place = bits,
        }
        let radius = self.teleport_number(id, node, "m_69DB3949");
        let height = self.teleport_number(id, node, "m_21A537D3");
        let offset = self.teleport_number(id, node, "m_D30B4E6C");
        let filter = field(field(&node.fields, "m_castFilter"), "m_C1903771");
        let profile = profile_reference(Some(filter), |config| {
            Ok(self
                .evaluate_quietly(id, node, config)
                .unwrap_or(Value::Null))
        });
        let site = self.site(id, node);
        let room = Room {
            capsule: PlacedCapsule {
                foot: radius + offset,
                length: height - radius - radius,
                radius,
            },
            profile,
            ignore: [site.entity],
        };
        let push_out = self.flag_or(id, node, "m_0BFDFD06");
        match self.free_place(site, &room, source, push_out) {
            Some(Some(place)) => {
                let feet = sub(add(up(room.capsule.foot), place), up(radius));
                result.place = feet.map(f32::to_bits);
                result.found = true;
            }
            Some(None) => (),
            None => self.assume(site, &format!("{SEARCH} world"), "keeps its last place"),
        }
        result
    }

    /// A place near `source` where the capsule fits; Some(None) when there
    /// is none, None when the world can't tell.
    fn free_place(
        &self,
        site: Site,
        room: &Room,
        source: Vec3,
        push_out: bool,
    ) -> Option<Option<Vec3>> {
        let (mut place, mut open) = (source, true);
        if !self.blocked(room, &mut place, &mut open)? {
            return Some(Some(place));
        }
        if !push_out || !open {
            return Some(None);
        }
        open = false;
        let Some(moved) = self
            .world
            .make_room(site, place, room.capsule, room.profile)?
        else {
            return Some(None);
        };
        let blocked = self.blocked(room, &mut { moved }, &mut open)?;
        Some((!blocked).then_some(moved))
    }

    /// `0x7FF789BC3800`: whether something is in the capsule at `place`: a
    /// ray from the place up through its top, one down through its foot,
    /// then the capsule itself. The first test (`open`) moves the place to
    /// just below what the upward ray meets, or its end, and says whether a
    /// sphere of half the radius fits there.
    fn blocked(&self, room: &Room, place: &mut Vec3, open: &mut bool) -> Option<bool> {
        let rays = self.world.map_rays()?;
        let PlacedCapsule {
            foot,
            length,
            radius,
        } = room.capsule;
        let half = radius * 0.5;
        let back = if *open { half + GAP } else { GAP };
        let start = *place;
        let a = add(up(foot), start);
        let b = add(a, up(length));
        let cast = |end| {
            rays.placement_cast(&PlacementCast {
                start,
                end,
                radius: 0.0,
                profile: room.profile,
                ignore: &room.ignore,
            })
        };
        let overlaps = |a, b, radius| {
            let hit = rays.placement_overlap(&PlacementOverlap {
                a,
                b,
                radius,
                profile: room.profile,
                ignore: &room.ignore,
            })?;
            Some(hit.is_some())
        };
        let end = add(up(back + radius), b);
        let ceiling = cast(end)?;
        let reached = ceiling.map_or(end, |hit| hit.point);
        let way = sub(reached, start);
        let squared = dot(way, way);
        if squared >= back * back {
            *place = sub(
                reached,
                scale(way.map(|lane| lane / length_of(squared)), back),
            );
        }
        let blocked =
            ceiling.is_some() || cast(sub(a, up(radius)))?.is_some() || overlaps(a, b, radius)?;
        if blocked && *open {
            *open = !overlaps(*place, *place, half)?;
        }
        Some(blocked)
    }

    fn teleport_number(&mut self, id: u16, node: &Node, name: &str) -> f32 {
        self.config_number(id, node, field(&node.fields, name))
            .unwrap_or(0.0) as f32
    }

    pub(super) fn begin_teleport(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let target = field(&node.fields, "m_target");
        if !target.is_null()
            && self.evaluate(id, node, target, None) != Some(Value::Entity(site.entity))
        {
            self.report(site, Issue::UnsupportedField("Teleport m_target"));
            return self.post(id, Event::Finish(key.raw));
        }
        let position = match self.evaluate(id, node, field(&node.fields, "m_AF774F7D"), None) {
            Some(Value::Vector(position)) => position.map(|lane| lane as f32),
            _ => [f32::NAN; 3],
        };
        // Not a number, or too far: the state ends at once.
        if dot(position, position)
            .partial_cmp(&TOO_FAR)
            .is_none_or(std::cmp::Ordering::is_ge)
        {
            return self.post(id, Event::Finish(key.raw));
        }
        let facing = field(&node.fields, "m_E3779CD0");
        let yaw = (!facing.is_null())
            .then(|| self.config_number(id, node, facing))
            .flatten()
            .map(|degrees| {
                i32::from((degrees * (65_536.0 / 360.0)).round_ties_even() as i64 as i16)
            });
        let seconds = self
            .teleport_number(id, node, "m_2B98273A")
            .max(FRAME_SECONDS);
        let duration = (seconds * 1000.0).round() as u64;
        let end_ms = self.machine.now_ms.saturating_add(duration);
        // The client's own answer without a usable start (0x7FF789814057).
        let start = self
            .world
            .entity_position(site, site.entity)
            .map_or(position, |start| start.map(|lane| lane as f32));
        self.state_mut(key).expect("teleport").kind = StateKind::Teleport(Teleport {
            position: position.map(f32::to_bits),
            start: start.map(f32::to_bits),
            yaw,
            end_ms,
        });
        self.post(id, Event::Timer(key.raw, 1))?;
        self.post_after(id, duration, Event::Finish(key.raw))
    }
}
