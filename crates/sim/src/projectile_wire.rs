//! Build 104319 projectile confirmation, launch and release records.
//!
//! Client research (1.74): the release reader chain is ch2 0x7FF789A4A490 ->
//! state 0x7FF789A34600 -> record 0x7FF789C78980 (blank baseline
//! 0x7FF789A348DD). A ch2 projectile state for a frame ahead of the rocket's,
//! alive, with an impact count, in the same entity block as the destroy, makes
//! the destructor play the explosion at the client's own impact point; a count
//! above the client's consumed count plays one more at the state's position
//! (0x7FF789A42960, projectiles.py `RELEASE_POS`). Zero is a quiet lifecycle
//! completion and cannot force that extra explosion. Other
//! clients see a SHOTS_AND_PROJECTILES volley's projectile as a server entity
//! that a shot record starts (reader 0x7FF789C91F80): in ch2 of the shooter's
//! entity block (events bit, per event a bit, the frame (first a var_b, then
//! steps), the record; a 0 bit; then no projectile state, 0x7FF789A50130).
//! The record: shot counter, spread bit, form 2 (bit 0): instance w16, state
//! w16, activation counter (6 bits), volley counter (a 1 bit for 1), a w16;
//! origin (3 raw f32, world), yaw16 and pitch16 (value ^ 0x8000, pitch up,
//! 0x7FF789CC1360), and the projectile ids (bit, w16 count, first id, then
//! steps). Codes: w16 0x7FF78A76B9E0 (0 + 4 bits, 10 + 8, 11 + 16); counter
//! 0x7FF78A76BB90 (0 + 4 bits, 1 + 8 bits below 0xFF, 1 + 0xFF + 32 bits);
//! entity 0x7FF789CC0F00 (2 type bits, then 0 + 8 bits, 1 + 16 bits below
//! 0xFFFF, 1 + 0xFFFF + 32 bits). The client starts the projectile only while
//! it holds the shooter's volley record of that key: entity, instance id,
//! state index and volley counter (key 0x7FF789C95180; the volley's begin
//! 0x7FF789C71950 takes the instance's id +0x18 and the state's +0x70, the
//! m_states index the state constructor 0x7FF78AAA1460 stores).
//!
//! Ported from ow174/game/projectiles.py. The caller owns entity lifetime,
//! acknowledgement gates and frame selection.

use std::io;

use lucy_core::bits::{BitError, BitWriter};
use lucy_physics::static_ray::Vec3;
use lucy_wire::entity::{Create, EntityUpdate, Movement, Operation, SkinTheme};

use crate::{projectiles::FIELD_ENTITY, scene::filter_component};

/// Where a projectile the client did not fly is made, and where a release
/// whose count is above the client's plays its extra explosion out of sight.
pub const HIDDEN_POSITION: [f32; 3] = [0.0, -1000.0, 0.0];
const NO_BASELINE: u32 = u32::MAX;

pub fn confirmation(entity: u32, definition: u64) -> EntityUpdate {
    let mut create = Create::new(definition, Vec::new());
    create.position = HIDDEN_POSITION;
    EntityUpdate {
        entity,
        operation: Some(Operation::Create(Box::new(create))),
        ..EntityUpdate::default()
    }
}

/// Movement state +0 bit 24: the block keeps its own rotation, not the
/// parent's (`KEEP_ROTATION` in ow174/game/projectiles.py).
pub const KEEP_ROTATION: u32 = 0x0100_0000;

/// The Biotic Field entity's (03DC.003) create (`field_create` in
/// ow174/game/projectiles.py). With a parent (the owner's canister) it
/// carries a movement block at the origin that keeps its own rotation and
/// names the parent; without one it is placed at `at`. Both take the
/// caster's skin theme, never the golden flag. `team_bit` (its caster's,
/// `scene::player_team_bit`) goes in its filter bits (component 26):
/// without them the client files the field under no team (component 25
/// `+0x58` bits 23-27; a create's own word is `0x20000000`, HitPredict.md),
/// and every client, its caster's included, drew it in the enemy colour.
/// Python sent none.
pub fn field_create(
    entity: u32,
    parent: Option<u32>,
    at: [f64; 3],
    skin: SkinTheme,
    team_bit: Option<u64>,
) -> EntityUpdate {
    let components = team_bit.map(filter_component).into_iter().collect();
    let mut create = Create::new(FIELD_ENTITY, components);
    create.skin = SkinTheme {
        guid: skin.guid,
        golden: false,
    };
    match parent {
        Some(parent) => {
            create.movement = Some(Movement {
                flags: KEEP_ROTATION,
                ..Movement::default()
            });
            create.movement_parent = Some(parent);
        }
        None => create.position = at.map(|value| value as f32),
    }
    EntityUpdate {
        entity,
        operation: Some(Operation::Create(Box::new(create))),
        ..EntityUpdate::default()
    }
}

/// Release an acknowledged predicted projectile at its client impact point.
/// The count-only state uses a blank baseline and a frame ahead of its flight.
/// `position` is where an impact the client hasn't had yet plays (the state's
/// position, +16): [`HIDDEN_POSITION`] keeps it out of sight.
/// `impacts == 0` completes quietly: native A42960 only adds an explosion
/// when the received count exceeds the consumed count. The canonical hidden
/// position remains valid count-only state, not a claimed collision point.
pub fn release(frame: u32, impacts: u32, position: [f32; 3]) -> Result<BitWriter, BitError> {
    let mut out = BitWriter::new();
    out.bit(false); // no shot events
    out.bit(true); // one projectile state
    out.var_b(NO_BASELINE);
    out.var_b(frame.wrapping_add(1));
    out.bits(0, 2)?; // alive, no optional field at +260
    for value in position {
        out.f32(value);
    }
    out.bits(0, 5)?; // unchanged velocity, +88 and three lists
    out.bit(true); // impact count
    if impacts < 16 {
        out.bit(true);
        out.bits(u64::from(impacts), 4)?;
    } else {
        out.bit(false);
        out.bit(impacts < 256);
        out.bits(u64::from(impacts), if impacts < 256 { 8 } else { 32 })?;
    }
    out.bits(0, 6)?; // the remaining fields match the blank state
    Ok(out)
}

/// Channel-2 launch from a body whose viewer has the corresponding volley.
#[derive(Clone, Copy, Debug)]
pub struct ShotRecord<'a> {
    pub frame: u32,
    pub instance: u16,
    pub state: u16,
    pub activation: u16,
    pub ordinal: u32,
    pub volleys: u16,
    pub origin: [f32; 3],
    pub direction: Vec3,
    pub entities: &'a [u32],
}

pub fn shot_events(shots: &[ShotRecord<'_>]) -> io::Result<BitWriter> {
    let mut shots: Vec<_> = shots.iter().collect();
    shots.sort_by_key(|shot| shot.frame);
    let mut out = BitWriter::new();
    out.bit(true);
    let mut last = None;
    for shot in shots {
        out.bit(true);
        if let Some(previous) = last {
            let step = shot.frame - previous;
            out.bit(step >= 16);
            if step < 16 {
                out.bits(u64::from(step), 4).map_err(io::Error::other)?;
            } else {
                out.bit(step >= 256);
                out.bits(u64::from(step), if step < 256 { 8 } else { 32 })
                    .map_err(io::Error::other)?;
            }
        } else {
            out.var_b(shot.frame);
        }
        write_shot(&mut out, shot)?;
        last = Some(shot.frame);
    }
    out.bit(false); // no more events
    out.bit(false); // no projectile state
    Ok(out)
}

fn write_shot(out: &mut BitWriter, shot: &ShotRecord<'_>) -> io::Result<()> {
    let count = u16::try_from(shot.entities.len())
        .map_err(|_| invalid("too many projectile IDs for a shot record"))?;
    if !shot.origin.into_iter().all(f32::is_finite)
        || !shot.direction.into_iter().all(f64::is_finite)
        || shot.direction == [0.0; 3]
    {
        return Err(invalid("invalid projectile launch transform"));
    }
    escaped(out, shot.ordinal, 4, 8).map_err(io::Error::other)?;
    out.bit(false); // no spread
    out.bit(false); // volley form
    out.w_u16(shot.instance);
    out.w_u16(shot.state);
    out.bits(u64::from(shot.activation & 63), 6)
        .map_err(io::Error::other)?;
    out.bit(shot.volleys == 1);
    if shot.volleys != 1 {
        out.w_u16(shot.volleys);
    }
    out.w_u16(0);
    for position in shot.origin {
        out.f32(position);
    }
    for angle in direction16(shot.direction) {
        out.bits(u64::from(angle), 16).map_err(io::Error::other)?;
    }
    let Some(&first) = shot.entities.first() else {
        out.bit(false);
        return Ok(());
    };
    out.bit(true);
    out.w_u16(count);
    // Channel 2 uses an escape value in the 16-bit tier rather than
    // the regular entity selector used by the rest of the world frame.
    out.bits(u64::from((first >> 29) & 3), 2)
        .map_err(io::Error::other)?;
    escaped(out, first & 0x1fff_ffff, 8, 16).map_err(io::Error::other)?;
    for ids in shot.entities.windows(2) {
        let step = i64::from(ids[1]) - i64::from(ids[0]);
        out.bit(step == 1);
        if step != 1 {
            out.bit(step < 0);
            escaped(out, step.unsigned_abs() as u32, 4, 8).map_err(io::Error::other)?;
        }
    }
    Ok(())
}

fn escaped(out: &mut BitWriter, value: u32, small: usize, middle: usize) -> Result<(), BitError> {
    let fits_small = value < 1 << small;
    out.bit(!fits_small);
    if fits_small {
        return out.bits(u64::from(value), small);
    }
    let escape = (1 << middle) - 1;
    out.bits(u64::from(value.min(escape)), middle)?;
    if value >= escape {
        out.bits(u64::from(value), 32)?;
    }
    Ok(())
}

fn direction16([x, y, z]: Vec3) -> [u16; 2] {
    let units = |angle: f64, scale: f64| {
        let value = (angle * (scale / std::f64::consts::PI))
            .round()
            .clamp(-32768.0, 32767.0);
        (value as i16 as u16) ^ 0x8000
    };
    let yaw = if x == 0.0 && z == 0.0 {
        0.0
    } else {
        x.atan2(z)
    };
    [
        units(yaw, 32768.0),
        units(y.clamp(-1.0, 1.0).asin(), 65536.0),
    ]
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    fn check(payload: &BitWriter, bits: usize, expected: &str) {
        let hex = payload
            .as_bytes()
            .iter()
            .fold(String::new(), |mut out, value| {
                write!(out, "{value:02x}").unwrap();
                out
            });
        assert_eq!((payload.bit_len(), hex.as_str()), (bits, expected));
    }

    #[test]
    fn confirmation_and_release_match_the_python_wire_bytes() {
        let update = confirmation(0xa090_0400, 0x0400_0000_0000_072c);
        assert_eq!(update.entity, 0xa090_0400);
        let Some(Operation::Create(definition)) = update.operation else {
            panic!("projectile create")
        };
        check(
            &lucy_wire::entity::create(0, &definition, 0).unwrap(),
            350,
            "b21c030000000000801e31000000000000000000000000000000000000e00f0000e00f0000e00f0000e00f00",
        );
        for (count, bits, bytes) in [
            (0, 169, "feffffff9f0e0c0000000000007ac400000000600000"),
            (1, 169, "feffffff9f0e0c0000000000007ac400000000e00000"),
            (15, 169, "feffffff9f0e0c0000000000007ac400000000e00700"),
            (16, 174, "feffffff9f0e0c0000000000007ac400000000a01000"),
            (255, 174, "feffffff9f0e0c0000000000007ac400000000a0ff00"),
            (
                256,
                198,
                "feffffff9f0e0c0000000000007ac400000000200001000000",
            ),
        ] {
            check(
                &release(12345, count, HIDDEN_POSITION).unwrap(),
                bits,
                bytes,
            );
        }
    }

    #[test]
    fn observer_launches_match_python_at_frame_counter_and_entity_escapes() {
        let yaw = std::f64::consts::FRAC_PI_4;
        let pitch = std::f64::consts::FRAC_PI_8;
        let shots = [
            ShotRecord {
                frame: 1000,
                instance: 11,
                state: 10,
                activation: 65,
                ordinal: 0,
                volleys: 1,
                origin: [1.25, 2.5, -3.75],
                direction: [0.0, 0.0, 1.0],
                entities: &[0xa00c_0000, 0xa00c_0001, 0xa00b_0000],
            },
            ShotRecord {
                frame: 1005,
                instance: 256,
                state: 19,
                activation: 3,
                ordinal: 255,
                volleys: 3,
                origin: [-1.0, 10.0, 0.0],
                direction: [0.0, 1.0, 0.0],
                entities: &[0xa000_ffff],
            },
            ShotRecord {
                frame: 1030,
                instance: 1,
                state: 1,
                activation: 2,
                ordinal: 16,
                volleys: 2,
                origin: [0.0; 3],
                direction: [
                    yaw.sin() * pitch.cos(),
                    -pitch.sin(),
                    yaw.cos() * pitch.cos(),
                ],
                entities: &[],
            },
            ShotRecord {
                frame: 2000,
                instance: 1,
                state: 4,
                activation: 0,
                ordinal: 1,
                volleys: 1,
                origin: [0.0; 3],
                direction: [1.0, 0.0, 0.0],
                entities: &[0xa000_0004],
            },
        ];
        let payload = shot_events(&[shots[2], shots[0], shots[3], shots[1]]).unwrap();
        check(
            &payload,
            946,
            concat!(
                "873e00b034080000407f000040800000e080010001009bfeff03003000f47f00400040f5ff1f00008001029a1818000000f80b000012040000000000f8ff5ff4ffffff1f",
                "0060192110424000000000000000000000000000002800982b0f000008040202000000000000000000000000006000c0220400"
            ),
        );
    }

    #[test]
    fn field_creates_match_the_python_wire_bytes() {
        let skin = SkinTheme {
            guid: 0x0a60_0000_0000_0123,
            golden: true,
        };
        for (parent, at, skin, bits, expected) in [
            (
                None,
                [1.5, -2.25, 30.0],
                skin,
                383,
                "724fd3480000000000e01f000008600000f8200000000000000000000000000000c01f0000c01f0000c01f0000c01f00",
            ),
            (
                Some(0xa090_0401),
                [1.5, -2.25, 30.0],
                skin,
                580,
                "72cfd3480000000000000000000000000000000000000000000000000000000000c01f0000c01f0000c01f0000c09f18e000000900009000000009000000c000024850000000000000",
            ),
            (
                None,
                [0.0; 3],
                SkinTheme::default(),
                350,
                "720f030000000000000000000000000000000000000000000000000000e00f0000e00f0000e00f0000e00f00",
            ),
        ] {
            let update = field_create(0xa008_0000, parent, at, skin, None);
            assert_eq!(update.entity, 0xa008_0000);
            let Some(Operation::Create(definition)) = update.operation else {
                panic!("field create")
            };
            check(
                &lucy_wire::entity::create(0, &definition, 0).unwrap(),
                bits,
                expected,
            );
        }
        // With its caster's team the field carries that team's filter bits
        // and is otherwise the same create.
        let team = crate::scene::team_bit(1).unwrap();
        let with = |team_bit| match field_create(1, None, [1.0; 3], skin, team_bit).operation {
            Some(Operation::Create(definition)) => *definition,
            _ => panic!("field create"),
        };
        let (plain, teamed) = (with(None), with(Some(team)));
        assert_eq!(teamed.components, [filter_component(0x0100_0000)]);
        assert_eq!(
            Create {
                components: Vec::new(),
                ..teamed
            },
            plain
        );
    }
}
