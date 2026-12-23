//! Server world frames for retail build 104319.
//!
//! The wire layout and component fields come from the Python reference; frame
//! selection follows its ordered send budget.
//!
//! Client research (1.74). A kind-1 datagram's world frame, as the client
//! reads it (0x7FF7896DE110): var_a packet frame; ch0 the message channel;
//! ch3 `var_a ack, 4 bits clock flags, 1 bit "ping follows"` (the client
//! drops its commands below ack - 1); ch4 1 bit (1 = keep, 0 resets the
//! entity channel); ch5 the global map alive-byte delta list, terminated by
//! one zero bit; then 7 bits of
//! entity count, and per entity its id and one bit per channel in order (0
//! ends the entity, 1 runs that channel's reader, which has presence bits of
//! its own).
//!
//! The clock flags (ch3 reader 0x7FF7896D0630 → 0x7FF7896DADD0, kept at the
//! client clock's `+0xA0`) are retail's time dilation (GDC 2017, Ford): the
//! clock step 0x7FF789D28B10 scales each frame's real time by `1 - k` with
//! [`CLOCK_SLOWER`], by `1 + k` with [`CLOCK_FASTER`], and by the same with
//! `4k` again with [`CLOCK_STRONGER`] (`k` = the float at 0x7FF78BC536C0,
//! 0.00625 in the running 1.74 client: a frame of 16.1 ms or 15.9 ms),
//! so the client makes its commands slower or faster and the server's input
//! buffer shrinks or grows. Bit 4 resets the client's command ring
//! (0x7FF789B3D6A0); the server never sends it.
//!
//! The entity channel (ch4, reader 0x7FF78969BBC0) takes a 2-bit op: 1
//! create, 2 update, 3 destroy; a create or update carries 14 bits of length
//! and that many bits. A create (0x7FF78969C360, body 0x7FF78969DAB0): bit
//! from map: 1 -> 32 bits placeable index, 1 bit transform override (0), then
//! the update body (a server-owned placeable's entity id must be `0x80000000 |
//! n`); else the 003 definition's GUID index, 8 bits flags: 0x01 the skin
//! (with 0x40, 32 bits of a skin theme 0A6, bit 31 asking for a remap, and 1
//! bit for the theme's golden weapon; else a skin 076 GUID index); 0x08 3 f32
//! position and a quaternion (x y z w); 0x08 or 0x04 3 f32 scale; 0x02 a
//! movement-state block; then the update body. Flag 0x10 is the player's own
//! entity (command components added when 20302 named it), 0x20 adds component
//! 74; the transform floats are thrown away on that path.
//!
//! The update body (0x7FF78969E5D0 / 0x7FF78969B870): 8 bits count, then per
//! component its index, a pad to the next payload byte, a u8 mask length and
//! the mask (one bit per replicated field), then the set fields' values.
//! Scalars go as whole bytes; a u64 marked as an id is a byte mask and its
//! non-zero bytes (a 16-byte id as low, high, unpadded: 0x7FF78A76B500); a
//! teString is a u32 byte count and the bytes (0x7FF78AAF0300).
//!
//! Component notes: MPlayerComponentData (field records at 0x7FF78BFEAE50,
//! names from the PS4 data): m_lobbyPlayerID, m_battleTag, m_playerLevel, s32
//! audio locale, group token, party state, platform, m_rankedLevel,
//! m_heroicRank, m_rankedLevelTier (0-6), m_moderator. MECPossessorData:
//! current, view target, primary possessable. MECGameModeParticipant:
//! portrait frame, s16, slot, lfg role, u8, role queue role, can select a
//! hero, u8, u8. The health component (type 0x7FF78BFE8720): 16 health, 16
//! armour and 16 shield pools, then u32, u32, entity, u8, u8. A health pool
//! (type 0x7FF78BFE8660, 20 bytes): u32 id (0 = none), f32 max, f32 current,
//! u32 type (0 health, 1 armour, 2 shields; array t holds type t,
//! 0x7FF7894D0530), then four bytes. The HUD bar (0x7FF7894CCEE0) draws a pool
//! as its type only when byte 17 is 1 and byte 18 is 0, else as over-health in
//! another colour; 1 is the client's default for byte 17 (0x7FF78A1FFBD0).
//!
//! The movement-state block (0x7FF789B6F680) is a delta against a mostly-zero
//! reference state: command frame, flags, aim pitch, throttles and the last
//! command that had any, air ticks, gravity scale, last stand-up frame, Euler
//! angles, position, velocity, spring offsets and speed, gravity's part of the
//! velocity. After one bit (0 = against that reference) the same block is a
//! ch3 movement record; the client only interpolates between records and
//! keeps a state only when its command frame is newer than the entity's
//! newest (gate 0x7FF7896DA7D3). Another client animates a body from it
//! (0x7FF789B1EB10). Fields +16 to +40 (0x7FF789B6F80E to 0x7FF789B71E50) have
//! reference values +16 = 0, +20 = +40 = 0xFFFFFFFF, +24 = 0.0, +28 = 1.0
//! (move-speed scale), +32 to +35 = 0, +36 = 0xFFFFFFFF. +36 is the frame of
//! the last command with throttles: a 0 bit makes it the record's frame (+8);
//! the client reads +34/+35 only when +36 is not +8 (0x7FF789B71DF6), else it
//! copies +32/+33, so the record's own frame must go as the 0 bit without
//! +34/+35. An s8 throttle is 1 and its byte, or 0 for the reference's 0
//! (0x7FF789B71C50). Spring offsets +52/+56 are the reference's steps plus a
//! signed delta (0x7FF789B770B0); +60 spring speed; +0x360 parent entity,
//! +0x364 its scene-node matrix; +56, +384 and +832 are three optional raw
//! floats (0x7FF789B71CE0). After the velocity come nine flag blocks, each
//! a presence bit (0x7FF789B6C720 and its siblings, in this order: flags
//! 0x10, 0x1000, 0x400000, 0x80, 0x40, 0x20, 0x40000, 0x100, 0x200); only
//! [`MoveToRecord`] (flag [`MOVE_TO`]), the turn rate (flag [`TURNING`])
//! and [`NavPathRecord`] (flag [`NAV_PATH`]) are sent. A record's frame
//! counts back from its base (0x7FF789B76D00: the packet frame on ch3); a
//! create's movement state counts back from a fixed base (0x7FF78969DD3C).

use std::{borrow::Borrow, error::Error, fmt};

use crate::link::{HEADER_SIZE, MAX_DATAGRAM};
use crate::messages::{ChannelError, Encoded, MAX_PER_KIND, write_channel};
use lucy_core::bits::{BitError, BitWriter};

pub const MAX_ENTITY_RECORDS: usize = 127;
pub const MAX_PAYLOAD: usize = MAX_DATAGRAM - HEADER_SIZE;
pub const GAME_MODE_ENTITY: u32 = 0xd000_0010;

/// ch3 clock flags (see the module notes): the client runs its clock slower.
pub const CLOCK_SLOWER: u8 = 0x1;
/// The client runs its clock faster.
pub const CLOCK_FASTER: u8 = 0x2;
/// With [`CLOCK_SLOWER`] or [`CLOCK_FASTER`]: four times as much again.
pub const CLOCK_STRONGER: u8 = 0x8;

pub const WITH_SKIN: u8 = 0x01;
pub const WITH_MOVEMENT: u8 = 0x02;
pub const WITH_SCALE: u8 = 0x04;
pub const WITH_TRANSFORM: u8 = 0x08;
pub const PLAYER_PATH: u8 = 0x10;
pub const WITH_PARTICIPANT: u8 = 0x20;
pub const SKIN_THEME: u8 = 0x40;

pub const POOLS: usize = 16;
pub const HEALTH_POOL: usize = 0;
pub const ARMOUR_POOL: usize = 1;
pub const SHIELDS_POOL: usize = 2;

pub const NO_INPUT: u32 = u32::MAX;
/// The movement state's flag of a running mover behaviour of kind 1 (a
/// `MoveTo` move, set by its begin 0x7FF789B53CC0, cleared by its end
/// 0x7FF789B539B0); its record is [`MoveToRecord`].
pub const MOVE_TO: u32 = 0x10;
/// The movement state's flag of a running mover behaviour of kind 10 (the
/// path walk of Widowmaker's ledge pull `STU_1F5ED928`, set by its begin
/// 0x7FF789B53DE0, cleared by its end 0x7FF789B53A40); its record is
/// [`NavPathRecord`].
pub const NAV_PATH: u32 = 0x20;
/// The movement state's flag of a running mover behaviour of kind 7 (the
/// turn of Reinhardt's Charge `STU_C168636D`, set by its begin
/// 0x7FF789B53D80, cleared by its end 0x7FF789B53A10); its block is the
/// turn rate at `+0xD0` ([`Movement::turn_rate`]).
pub const TURNING: u32 = 0x40;
/// Continuous wall traversal (kind 3, `STU_798B41F4`), whose native begin
/// `0x7FF789B53E40` installs the record at movement state `+240`.
pub const WALL_CLIMB: u32 = 0x80;
/// The most points a [`NavPathRecord`] carries (a path in the query's
/// window of 5 × 7 × 5 units keeps fewer turns than this).
pub const NAV_PATH_POINTS: usize = 64;
pub const CREATE_BASE: u32 = u32::MAX;
/// A create's movement state counted back from [`CREATE_BASE`] by this many
/// frames sits at frame 0, older than every movement record of the entity
/// that follows, so the client's histories of it, which take a sample only
/// above the newest (component 24's spheres, `0x7FF789B80F70`), take them.
pub const FRAME_ZERO_BACK: u32 = CREATE_BASE;
pub const ANGLE_UNITS: f64 = 65536.0 / std::f64::consts::TAU;
pub const POSITION_UNITS: f64 = 1024.0;
pub const MOVEMENT_AXIS_BITS: usize = 24;
pub const MAX_MOVEMENT_AXIS: f64 = ((1 << (MOVEMENT_AXIS_BITS - 1)) - 1) as f64 / POSITION_UNITS;
pub const GMP_STATS_FIELDS: usize = 45;

#[derive(Debug)]
pub enum WorldError {
    Bits(BitError),
    Channel(ChannelError),
    UnknownComponent(u8),
    FieldCount { component: u8, count: usize },
    FieldType { component: u8, field: usize },
    LengthOverflow,
    InvalidQuantizedValue(f64),
    InputFrameNeedsRecordFrame,
    FutureMovement { frame: u32, tick: u32 },
    TooManyEntities,
    EntityRecordTooLong,
    ReliableMessageDoesNotFit,
    QueuedDataDoesNotFit,
    MapByteIndexOutOfRange(usize),
}

impl fmt::Display for WorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bits(error) => fmt::Display::fmt(error, f),
            Self::Channel(error) => fmt::Display::fmt(error, f),
            Self::UnknownComponent(index) => write!(f, "unknown world component {index}"),
            Self::FieldCount { component, count } => {
                write!(f, "component {component} does not have {count} fields")
            }
            Self::FieldType { component, field } => {
                write!(f, "component {component} field {field} has the wrong type")
            }
            Self::LengthOverflow => f.write_str("component value length does not fit in uint32"),
            Self::InvalidQuantizedValue(value) => {
                write!(f, "invalid movement value {value} on the 1/1024 grid")
            }
            Self::InputFrameNeedsRecordFrame => {
                f.write_str("a state with an input frame needs the record's frame")
            }
            Self::FutureMovement { frame, tick } => {
                write!(
                    f,
                    "a state of frame {frame} cannot go in packet frame {tick}"
                )
            }
            Self::TooManyEntities => write!(f, "at most {MAX_ENTITY_RECORDS} entities per frame"),
            Self::EntityRecordTooLong => f.write_str("an entity record is at most 16383 bits"),
            Self::ReliableMessageDoesNotFit => {
                f.write_str("oldest reliable message exceeds datagram budget")
            }
            Self::QueuedDataDoesNotFit => {
                f.write_str("oldest queued data exceeds datagram budget; fragmentation required")
            }
            Self::MapByteIndexOutOfRange(index) => {
                write!(f, "map alive byte index {index} does not fit in uint8")
            }
        }
    }
}

impl Error for WorldError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Bits(error) => Some(error),
            Self::Channel(error) => Some(error),
            _ => None,
        }
    }
}

impl From<BitError> for WorldError {
    fn from(value: BitError) -> Self {
        Self::Bits(value)
    }
}

impl From<ChannelError> for WorldError {
    fn from(value: ChannelError) -> Self {
        Self::Channel(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LeaseBlock {
    pub definition: u64,
    pub start: u32,
    pub stop: u32,
    pub first_id: u32,
    pub per_frame: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComponentValue {
    Id(u64),
    DbId(u64, u64),
    Entity(u32),
    Text(String),
    Blob20([u8; 20]),
    Leases(Vec<LeaseBlock>),
    U32Array(Vec<u32>),
    U8(u8),
    I8(i8),
    I16(i16),
    U16(u16),
    U32(u32),
    I32(i32),
    U64(u64),
    F32(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub index: u8,
    /// Ordered field values. Absent and omitted trailing fields clear their mask bits.
    pub fields: Vec<Option<ComponentValue>>,
}

#[derive(Clone, Copy)]
enum Field {
    Unsupported,
    Id,
    DbId,
    Entity,
    Text,
    Blob20,
    Leases,
    U32Array,
    U8,
    I8,
    I16,
    U16,
    U32,
    I32,
    U64,
    F32,
}

fn layout(index: u8) -> Result<&'static [Field], WorldError> {
    use Field::*;
    const HEALTH: [Field; 53] = {
        let mut fields = [Blob20; 53];
        fields[48] = U32;
        fields[49] = U32;
        fields[50] = Entity;
        fields[51] = U8;
        fields[52] = U8;
        fields
    };
    const STATS: [Field; GMP_STATS_FIELDS] = {
        let mut fields = [U8; GMP_STATS_FIELDS];
        let mut index = 0;
        while index < 35 {
            fields[index] = match index {
                // These nested fields have no writer in the reference.
                0..=4 => Unsupported,
                5..=18 => Id,
                _ => F32,
            };
            index += 1;
        }
        fields[35] = U16;
        fields
    };
    Ok(match index {
        26 | 123 => &[Id],
        29 => &[DbId, Text, U32, I32, I32, I32, I32, I16, I16, I8, U8],
        44 => &[Entity, Entity, Entity],
        51 => &HEALTH,
        64 => &STATS,
        // STUPetComponent mirror STU_AEF0D25F: m_B653A3A6 is teEntityID.
        72 => &[Entity],
        74 => &[Id, I16, I8, U8, U8, I8, U8, U8, U8],
        // A player's equipped wheel cosmetics, mirror `STU_61125755`
        // ([`WheelLoadout`]).
        65 => &[Id, Id, Id, Id, Id, Id, Id, Id, Id, Id, Id, Id, Id, U8],
        75 => &[Id; 6],
        // STUTargetTagComponent's mirror `STU_DFCEF231`: the tags added
        // (`m_15252ECF`, component +0x100) and the tags suppressed
        // (`m_090FD631`, +0x110); the client's tags are the authored ones
        // and the added ones, less the suppressed ones (0x7FF789AF2980).
        76 => &[U32Array, U32Array],
        90 => &[Leases],
        114 => &[
            U32Array, Id, Id, U64, U64, U64, U64, I32, F32, F32, U32, U8, U8, U8, U8, U8, U8, U8,
            U8, U8,
        ],
        _ => return Err(WorldError::UnknownComponent(index)),
    })
}

fn pad(out: &mut BitWriter, origin: usize) -> Result<(), BitError> {
    out.bits(0, origin.wrapping_add(out.bit_len()).wrapping_neg() & 7)
}

fn byte_mask(out: &mut BitWriter, value: u64) {
    let mut bytes = [0; 9];
    let mut length = 1;
    for (index, byte) in value.to_le_bytes().into_iter().enumerate() {
        if byte != 0 {
            bytes[0] |= 1 << index;
            bytes[length] = byte;
            length += 1;
        }
    }
    out.raw(&bytes[..length]);
}

fn write_count(out: &mut BitWriter, count: usize) -> Result<(), WorldError> {
    let count = u32::try_from(count).map_err(|_| WorldError::LengthOverflow)?;
    out.raw(&count.to_le_bytes());
    Ok(())
}

fn write_field(
    out: &mut BitWriter,
    origin: usize,
    field: Field,
    value: &ComponentValue,
) -> Result<bool, WorldError> {
    match (field, value) {
        (Field::Id, ComponentValue::Id(number)) => {
            pad(out, origin)?;
            byte_mask(out, *number);
        }
        (Field::DbId, ComponentValue::DbId(low, high)) => {
            byte_mask(out, *low);
            byte_mask(out, *high);
        }
        (Field::Text, ComponentValue::Text(text)) => {
            pad(out, origin)?;
            write_count(out, text.len())?;
            out.raw(text.as_bytes());
        }
        (Field::Blob20, ComponentValue::Blob20(data)) => out.raw(data),
        (Field::Leases, ComponentValue::Leases(blocks)) => {
            pad(out, origin)?;
            write_count(out, blocks.len())?;
            for block in blocks {
                out.raw(&block.definition.to_le_bytes());
                out.raw(&block.start.to_le_bytes());
                out.raw(&block.stop.to_le_bytes());
                out.raw(&block.first_id.to_le_bytes());
                out.raw(&[block.per_frame]);
            }
        }
        (Field::U32Array, ComponentValue::U32Array(numbers)) => {
            pad(out, origin)?;
            write_count(out, numbers.len())?;
            for number in numbers {
                out.raw(&number.to_le_bytes());
            }
        }
        (Field::Entity, ComponentValue::Entity(number))
        | (Field::U32, ComponentValue::U32(number)) => out.raw(&number.to_le_bytes()),
        (Field::U8, ComponentValue::U8(number)) => out.raw(&[*number]),
        (Field::I8, ComponentValue::I8(number)) => out.raw(&number.to_le_bytes()),
        (Field::I16, ComponentValue::I16(number)) => out.raw(&number.to_le_bytes()),
        (Field::U16, ComponentValue::U16(number)) => out.raw(&number.to_le_bytes()),
        (Field::I32, ComponentValue::I32(number)) => out.raw(&number.to_le_bytes()),
        (Field::U64, ComponentValue::U64(number)) => out.raw(&number.to_le_bytes()),
        (Field::F32, ComponentValue::F32(number)) => out.f32(*number),
        _ => return Ok(false),
    }
    Ok(true)
}

fn write_components(
    out: &mut BitWriter,
    origin: usize,
    components: &[Component],
) -> Result<(), WorldError> {
    out.bits(components.len() as u64, 8)?;
    for component in components {
        let fields = layout(component.index)?;
        if component.fields.len() > fields.len() {
            return Err(WorldError::FieldCount {
                component: component.index,
                count: component.fields.len(),
            });
        }
        let mut mask = vec![0; fields.len().div_ceil(8)];
        for (index, value) in component.fields.iter().enumerate() {
            if value.is_some() {
                mask[index / 8] |= 1 << (index % 8);
            }
        }
        out.bits(u64::from(component.index), 8)?;
        pad(out, origin)?;
        out.bits(mask.len() as u64, 8)?;
        out.raw(&mask);
        for (index, (&field, value)) in fields.iter().zip(&component.fields).enumerate() {
            let Some(value) = value else {
                continue;
            };
            if !write_field(out, origin, field, value)? {
                return Err(WorldError::FieldType {
                    component: component.index,
                    field: index,
                });
            }
        }
    }
    Ok(())
}

/// A single client health pool. Each of the three kinds has 16 slots.
pub fn pool(id: u32, kind: u32, most: f32, now: f32) -> [u8; 20] {
    let mut data = [0; 20];
    data[..4].copy_from_slice(&id.to_le_bytes());
    data[4..8].copy_from_slice(&most.to_le_bytes());
    data[8..12].copy_from_slice(&now.to_le_bytes());
    data[12..16].copy_from_slice(&kind.to_le_bytes());
    data[16..].copy_from_slice(&[0, 1, 0, 1]);
    data
}

/// Encode supplied pool fields at `kind * POOLS + slot`, omitting all others.
/// A zero ID clears a slot. Lucy writes an all-zero blob for a clear;
/// the client's ancillary bytes for a native clear have not been verified.
pub fn pool_component(slots: impl IntoIterator<Item = (usize, [u8; 20])>) -> Component {
    let mut fields = vec![None; 3 * POOLS];
    for (field, bytes) in slots {
        fields[field] = Some(ComponentValue::Blob20(bytes));
    }
    Component { index: 51, fields }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Movement {
    pub position: [f64; 3],
    pub yaw: i32,
    pub pitch: i32,
    /// The entity's own turn after the yaw, `Ry(yaw) · Rx(euler_pitch) ·
    /// Rz(euler_roll)`, 16-bit angles (positive pitch: nose down; the
    /// reader `0x7FF789B6FF00` → `0x7FF7895AE980`, refs `Payloads.md`
    /// "ModeGraph5 payload position" §2). `pitch` is the view's.
    pub euler_pitch: i32,
    pub euler_roll: i32,
    pub velocity: [f64; 3],
    pub flags: u32,
    /// Right, then forward.
    pub throttles: [i8; 2],
    /// Last command with throttles. None means this record's frame, NO_INPUT means never.
    pub input_frame: Option<u32>,
    pub input_throttles: [i8; 2],
    pub air_ticks: u32,
    pub gravity: f64,
    pub frame: Option<u32>,
    pub crouch_frame: Option<u32>,
    pub spring: [i32; 2],
    pub spring_speed: f64,
    pub fall: f32,
    /// The body's discontinuity counter (+12; ow1-preservation's movement
    /// "field 3", a teleport generation). The owner's client compares it
    /// with its own body's: equal, a different state is a correction it
    /// replays its later commands on; different, it takes the state as it
    /// is, without replay (`lucy_physics::mover::correction`). A create
    /// starts the body at 0.
    pub discontinuity: u32,
    /// The `MoveTo` move's record, present exactly while `flags` has
    /// [`MOVE_TO`].
    pub move_to: Option<MoveToRecord>,
    /// The turn's rate in radians a second (`+0xD0`), present exactly while
    /// `flags` has [`TURNING`]. The owner's client compares it exactly
    /// (0x7FF789B73E00). Its block (0x7FF789B6CBF0): a presence bit, a bit
    /// that is 1 for no reference, then the float (0x7FF789B71860: a 0 bit
    /// for the reference's, else a bit that is 1 for a raw f32 and 0 for
    /// steps of 0.0005 from the reference's).
    pub turn_rate: Option<f32>,
    /// The path walk's record, present exactly while `flags` has
    /// [`NAV_PATH`].
    pub nav_path: Option<NavPathRecord>,
    /// Continuous wall traversal's record (`+240`), not the ledge path at
    /// `+272`. Present while [`WALL_CLIMB`] is set.
    pub wall_climb: Option<WallClimbRecord>,
    /// The platform the body stands on (`+0x360` entity, `+0x364` node),
    /// when it rides one: then `position` and `velocity` are in its frame
    /// (`lucy_physics` mover platform notes). The owner's client compares
    /// both exactly.
    pub parent: Option<MovementParent>,
}

/// The parent block of a movement state: the entity a body rides and the
/// skeleton node of it whose frame its position is in (0 for the
/// entity's own).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MovementParent {
    pub entity: u32,
    pub node: u32,
}

/// What a running `MoveTo` move (mover behaviour of kind 1) keeps in the
/// movement state, at `+0xA0` (mover `+0xDE0`). The owner's client compares
/// it exactly (0x7FF789B6D470: the checkpoint's three axes, `still`, and a
/// phase that is not 0 on both sides) and restores it with a correction; a
/// state without [`MOVE_TO`] makes the replay's first tick begin the
/// behaviour again (0x7FF789B53C70), which starts it over from the feet.
/// The reader (0x7FF789B702F0, after a presence bit and a bit that is 1 for
/// no reference): 1 bit and 8 bits of phase, the checkpoint as three
/// optional raw floats (0x7FF789B71CE0), 1 bit and 16 bits of `still`; an
/// absent part is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MoveToRecord {
    /// `+0xA0`: the feet where the move last got `m_86EA271E` farther
    /// (its begin's feet at first).
    pub checkpoint: [f64; 3],
    /// `+0xB0`: the frames since then.
    pub still: u16,
    /// `+0xB4`: 1 moving, 2 blocked, 3 landing on its target, 4 arrived.
    pub phase: u8,
}

/// Kind 3's prediction state (`0x7FF789B71250` reader). Its three clocks
/// are relative to the enclosing decoder's base, not base - frame_back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallClimbRecord {
    pub normal: [f32; 3],
    pub phase: u8,
    pub side: u8,
    pub phase_frame: u32,
    pub start_frame: u32,
    pub facing_frame: u32,
    pub identifier: u32,
}

impl Default for WallClimbRecord {
    fn default() -> Self {
        // B76360: the inactive native record, before B53E40 supplies
        // phase=1 and the current phase/start frames.
        Self {
            normal: [0.0, 1.0, 0.0],
            phase: 0,
            side: 0,
            phase_frame: u32::MAX,
            start_frame: u32::MAX,
            facing_frame: u32::MAX,
            identifier: 0,
        }
    }
}

/// What a running path walk (mover behaviour of kind 10) keeps in the
/// movement state, at `+0x110` (mover `+0xE50`). The owner's client compares
/// it (0x7FF789B6D4B0: `state` not 0 on both sides and equal, `elapsed`,
/// `seconds`, `cap` and the float at `+32` within 0.004, `+12` equal, the
/// point at `+0` within 0.004 per axis, the same number of points each
/// within 0.0035 m) and restores it with a correction. The reader
/// (0x7FF789B6C800, after a presence bit and a bit that is 1 for no
/// reference): 1 bit and 8 bits of `state`; `seconds` (`+36`), `elapsed`
/// (`+40`) and `cap` (`+44`) each in 1/256 steps from 0 (0x7FF789B77260
/// with scale 256: a bit, then widths 8, 10 and 24 each behind a bit, else
/// 32); `+12` (0x7FF789B71B60: a bit, then an s8 behind a bit, else 32
/// bits); the point at `+0` (0x7FF789B773D0: a bit, then three such
/// steps); `+32` (0x7FF789B71860: a bit, then a raw float behind a bit);
/// the count as `+12`; each point as three optional raw floats
/// (0x7FF789B71CE0). Kind 10 leaves `+0`, `+12` and `+32` at 0 (its path
/// set-up 0x7FF789B578B0 zeroes them); they belong to the other behaviour
/// with this flag (vtable 0x7FF78B56A4B8).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavPathRecord {
    /// `+14`: 1 walking, 2 done (or no path).
    pub state: u8,
    /// Ledge traversal's last wall point (`+0`), in 1/256 metre steps.
    pub ledge: [f32; 3],
    /// Ledge traversal's facing (`+12`, signed turn units).
    pub yaw: i16,
    /// Ledge traversal's wall heading (`+32`, radians).
    pub heading: f32,
    /// `+36`: the seconds the walk takes (`m_710CF237`).
    pub seconds: f32,
    /// `+40`: the seconds walked.
    pub elapsed: f32,
    /// `+44`: the speed cap, the path's length over `seconds`.
    pub cap: f32,
    /// `+16`, `+24`: the polyline.
    pub points: [[f32; 3]; NAV_PATH_POINTS],
    pub count: u8,
}

impl Default for NavPathRecord {
    fn default() -> Self {
        Self {
            state: 0,
            ledge: [0.0; 3],
            yaw: 0,
            heading: 0.0,
            seconds: 0.0,
            elapsed: 0.0,
            cap: 0.0,
            points: [[0.0; 3]; NAV_PATH_POINTS],
            count: 0,
        }
    }
}

fn write_nav_path(out: &mut BitWriter, record: &NavPathRecord) -> Result<(), BitError> {
    let steps = |value: f32| (f64::from(value) * 256.0).round_ties_even() as i64;
    out.bit(true);
    out.bit(true); // Not against the reference state's record.
    out.bit(record.state != 0);
    if record.state != 0 {
        out.bits(u64::from(record.state), 8)?;
    }
    for value in [record.seconds, record.elapsed, record.cap] {
        delta(out, steps(value), &[8, 10, 24])?;
    }
    delta(out, i64::from(record.yaw), &[8])?;
    out.bit(record.ledge != [0.0; 3]);
    if record.ledge != [0.0; 3] {
        for axis in record.ledge {
            delta(out, steps(axis), &[8, 10, 24])?;
        }
    }
    out.bit(record.heading != 0.0);
    if record.heading != 0.0 {
        out.bit(true);
        out.f32(record.heading);
    }
    let count = i64::from(record.count);
    out.bit(count != 0);
    if count != 0 {
        out.bit(true);
        out.signed(count, 8)?;
    }
    for point in &record.points[..usize::from(record.count)] {
        let any = point.iter().any(|&axis| axis != 0.0);
        out.bit(any);
        if any {
            for &axis in point {
                out.bit(axis != 0.0);
                if axis != 0.0 {
                    out.f32(axis);
                }
            }
        }
    }
    Ok(())
}

fn write_wall_climb(
    out: &mut BitWriter,
    record: &WallClimbRecord,
    base: u32,
) -> Result<(), BitError> {
    out.bit(true);
    out.bit(true); // No reference record (B6CE90).
    for value in [record.phase, record.side] {
        out.bit(value != 0);
        if value != 0 {
            out.bits(u64::from(value), 8)?;
        }
    }
    for value in [record.phase_frame, record.start_frame, record.facing_frame] {
        delta(out, i64::from(value.wrapping_sub(base) as i32), &[4, 10])?;
    }
    delta(out, i64::from(record.identifier), &[3, 10])?;
    out.bit(record.normal != [0.0; 3]);
    if record.normal != [0.0; 3] {
        for axis in record.normal {
            delta(
                out,
                (f64::from(axis) * 1024.0).round_ties_even() as i64,
                &[8, 10, 24],
            )?;
        }
    }
    Ok(())
}

fn write_move_to(out: &mut BitWriter, record: &MoveToRecord) -> Result<(), BitError> {
    out.bit(true);
    out.bit(true); // Not against the reference state's record.
    out.bit(record.phase != 0);
    if record.phase != 0 {
        out.bits(u64::from(record.phase), 8)?;
    }
    let checkpoint = record.checkpoint.map(|axis| axis as f32);
    let any = checkpoint.iter().any(|&axis| axis != 0.0);
    out.bit(any);
    if any {
        for axis in checkpoint {
            out.bit(axis != 0.0);
            if axis != 0.0 {
                out.f32(axis);
            }
        }
    }
    out.bit(record.still != 0);
    if record.still != 0 {
        out.bits(u64::from(record.still), 16)?;
    }
    Ok(())
}

fn quantize(value: f64) -> Result<i64, WorldError> {
    let steps = (value * POSITION_UNITS).round_ties_even();
    if !(i64::MIN as f64..-(i64::MIN as f64)).contains(&steps) {
        return Err(WorldError::InvalidQuantizedValue(value));
    }
    Ok(steps as i64)
}

fn selector(out: &mut BitWriter, value: i64, index: usize, width: usize) -> Result<(), BitError> {
    out.bit(true);
    out.bits(0, index)?;
    out.bit(true);
    out.signed(value, width)
}

fn delta(out: &mut BitWriter, value: i64, widths: &[usize]) -> Result<(), BitError> {
    out.bit(value != 0);
    if value == 0 {
        return Ok(());
    }
    for &width in widths {
        let half = 1_i64 << (width - 1);
        let fits = (-half..half).contains(&value);
        out.bit(fits);
        if fits {
            return out.signed(value, width);
        }
    }
    out.signed(value, 32)
}

fn throttle(out: &mut BitWriter, value: i8) -> Result<(), BitError> {
    out.bit(value != 0);
    if value != 0 {
        out.signed(i64::from(value), 8)?;
    }
    Ok(())
}

fn input_fields(
    out: &mut BitWriter,
    state: &Movement,
    input_frame: Option<u32>,
    gravity: i64,
) -> Result<(), BitError> {
    delta(out, i64::from(state.air_ticks), &[4, 10])?;
    out.bit(false); // No timed movement event.
    delta(out, gravity, &[8, 10, 24])?;
    // The move-speed scale (+28) stays the reference's 1.0: the owner's
    // client predicts 1.0 under every mod 0 (Soldier: 76's sprint, Rocket
    // Punch's charge), and records saying the mod's scale made it take
    // corrections (HeroFixes, refs report ReinhardtCharge.md).
    out.bit(false);

    // Equal-to-record frames omit the historical throttles. The client copies
    // the current throttles in that case, and would consume the extras as angles.
    out.bit(input_frame.is_some());
    if let Some(frame) = input_frame {
        out.bit(frame != NO_INPUT);
        if frame != NO_INPUT {
            out.bit(false);
            out.bits(u64::from(frame), 32)?;
        }
    }
    out.bit(state.crouch_frame.is_some());
    if let Some(frame) = state.crouch_frame {
        out.bit(false);
        out.bits(u64::from(frame), 32)?;
    }
    for value in state.throttles {
        throttle(out, value)?;
    }
    if input_frame.is_some() {
        for value in state.input_throttles {
            throttle(out, value)?;
        }
    }
    Ok(())
}

/// Encode the movement state against the client's fixed reference state.
pub fn write_movement(
    out: &mut BitWriter,
    state: &Movement,
    frame_back: Option<u32>,
    base: Option<u32>,
    parent: Option<u32>,
) -> Result<(), WorldError> {
    let frame_back = frame_back.unwrap_or(0);
    let frame = base.map(|base| base.wrapping_sub(frame_back));
    if state.input_frame.is_some() && frame.is_none() {
        return Err(WorldError::InputFrameNeedsRecordFrame);
    }
    let input_frame = state.input_frame.filter(|&value| Some(value) != frame);
    let gravity = quantize(state.gravity)?;
    let speed = quantize(state.spring_speed)?;
    let [x, y, z] = state.position.map(quantize);
    let position = [x?, y?, z?];
    let [x, y, z] = state.velocity.map(quantize);
    let velocity = [x?, y?, z?];

    out.bit(state.flags != 0);
    if state.flags != 0 {
        for byte in state.flags.to_le_bytes() {
            out.bit(byte != 0);
            if byte != 0 {
                out.bits(u64::from(byte), 8)?;
            }
        }
    }
    out.bit(false); // 1/1024 grid.
    out.bit(frame_back != 0);
    if frame_back != 0 {
        let width = if frame_back < 16 {
            out.bit(true);
            4
        } else {
            out.bit(false);
            out.bit(frame_back < 1024);
            if frame_back < 1024 { 10 } else { 32 }
        };
        out.bits(u64::from(frame_back), width)?;
    }
    // +12: present, then one width bit (0: none, raw 32 bits follow), as
    // ow1-preservation decoded it in the 104319 client (field 3: "changed
    // bit, raw bit 0, u32"; 0xc61b60). Its short width is not known.
    out.bit(state.discontinuity != 0);
    if state.discontinuity != 0 {
        out.bit(false);
        out.bits(u64::from(state.discontinuity), 32)?;
    }
    let pitch = state.pitch as u16;
    if pitch != 0 {
        selector(out, i64::from(pitch), 2, 16)?;
    } else {
        out.bit(false);
    }
    input_fields(out, state, input_frame, gravity)?;
    let yaw = state.yaw as u16;
    if yaw != 0 {
        selector(out, i64::from(yaw), 2, 16)?;
    } else {
        out.bit(false);
    }
    for angle in [state.euler_pitch, state.euler_roll] {
        let angle = angle as u16;
        if angle != 0 {
            selector(out, i64::from(angle), 2, 16)?;
        } else {
            out.bit(false);
        }
    }
    for axis in position {
        selector(out, axis, 2, MOVEMENT_AXIS_BITS)?;
    }
    let has_velocity = velocity != [0; 3];
    out.bit(has_velocity);
    if has_velocity {
        for axis in velocity {
            if axis != 0 {
                selector(out, axis, 2, MOVEMENT_AXIS_BITS)?;
            } else {
                out.bit(false);
            }
        }
    }
    match &state.move_to {
        Some(record) => write_move_to(out, record)?,
        None => out.bit(false),
    }
    out.bits(0, 2)?; // Flags 0x1000, 0x400000.
    match &state.wall_climb {
        Some(record) => write_wall_climb(out, record, base.unwrap_or(0))?,
        None => out.bit(false),
    }
    out.bit(state.turn_rate.is_some());
    if let Some(rate) = state.turn_rate {
        out.bit(true); // Not against the reference state's.
        out.bit(true);
        out.bit(true); // A raw float.
        out.f32(rate);
    }
    match &state.nav_path {
        Some(record) => write_nav_path(out, record)?,
        None => out.bit(false),
    }
    out.bits(0, 3)?; // Flags 0x40000, 0x100, 0x200.
    let parent = state
        .parent
        .or(parent.map(|entity| MovementParent { entity, node: 0 }));
    out.bit(parent.is_some());
    if let Some(parent) = parent {
        out.bits(u64::from(parent.entity), 32)?;
        out.bits(u64::from(parent.node), 32)?;
    }
    delta(out, i64::from(state.spring[0]), &[8, 12, 17])?;
    delta(out, speed, &[8, 10, 24])?;
    delta(out, i64::from(state.spring[1]), &[8, 12, 17])?;
    // The animation block: without it the client tests shots on a pose that
    // lacks the target's gait, turn and requests, and so does
    // `BodyPose::hit_pose_of` in lucy-sim. Change both together.
    out.bit(false); // +384
    out.bit(state.fall != 0.0);
    if state.fall != 0.0 {
        out.bit(false);
        out.bit(true);
        out.f32(state.fall);
        out.bit(false);
    }
    Ok(())
}

/// A channel-3 movement record, including its own 12-bit length.
pub fn movement_record(state: &Movement, tick: Option<u32>) -> Result<BitWriter, WorldError> {
    let frame_back = match (state.frame, tick) {
        (Some(frame), Some(tick)) => Some(
            tick.checked_sub(frame)
                .ok_or(WorldError::FutureMovement { frame, tick })?,
        ),
        _ => None,
    };
    let mut body = BitWriter::new();
    body.bit(false);
    write_movement(&mut body, state, frame_back, tick, None)?;
    let mut out = BitWriter::new();
    out.bits((12 + body.bit_len()) as u64, 12)?;
    out.append(&body);
    Ok(out)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SkinTheme {
    pub guid: u64,
    pub golden: bool,
}

/// Component 65: what a player has equipped on the communication wheel
/// for his hero, four slots each, as `0A5` unlock GUIDs, 0 for an empty
/// slot (mirror `STU_61125755` at component `+0x58`, `python -m
/// tools.owindex comp65`, BotVoice.md "Client tools pass 2"). The client's
/// slot accessors read fields 0-3 `m_31609FC9` as the sprays
/// (0x7FF789ADC960), 5-8 `m_CD12DDE1` as the emotes (0x7FF789ADC930,
/// `Eval_STU_250DEABD`) and 9-12 `m_EB6C8032` as the voice lines
/// (0x7FF789ADC980, `Eval_STU_2977339D`, an `STUUnlock_VoiceLine`). With
/// no component 65 on the player, `STU_2977339D` falls back to the hero's
/// default lines. Field 4 `m_9AF2F23F` and field 13 `m_E37D86BD` (a u8)
/// have no reader found and stay unset.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WheelLoadout {
    pub sprays: [u64; 4],
    pub emotes: [u64; 4],
    pub voice_lines: [u64; 4],
}

impl WheelLoadout {
    pub const COMPONENT: u8 = 65;

    /// Its component 65, every slot set (an empty one to 0), so that a
    /// hero change clears what the last hero had.
    pub fn component(&self) -> Component {
        let slots = |guids: [u64; 4]| guids.map(|guid| Some(ComponentValue::Id(guid)));
        let mut fields = Vec::with_capacity(13);
        fields.extend(slots(self.sprays));
        fields.push(None);
        fields.extend(slots(self.emotes));
        fields.extend(slots(self.voice_lines));
        Component {
            index: Self::COMPONENT,
            fields,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Create {
    pub definition: u64,
    pub components: Vec<Component>,
    pub flags: u8,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub movement: Option<Movement>,
    pub frame: CreateFrame,
    pub skin: SkinTheme,
    pub movement_parent: Option<u32>,
}

/// The frame of a create's movement state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreateFrame {
    /// Counted back from [`CREATE_BASE`] by this many frames: 1 is the
    /// client's create default (0xFFFFFFFE), [`FRAME_ZERO_BACK`] frame 0.
    Back(u32),
    /// This many frames past the frame of the packet that carries the
    /// create, so that a resend stays as far ahead.
    PastPacket(u32),
}

impl CreateFrame {
    fn back(self, tick: u32) -> u32 {
        match self {
            Self::Back(back) => back,
            Self::PastPacket(lead) => CREATE_BASE.wrapping_sub(tick.wrapping_add(lead)),
        }
    }
}

impl Create {
    pub fn new(definition: u64, components: Vec<Component>) -> Self {
        Self {
            definition,
            components,
            flags: WITH_TRANSFORM | WITH_SCALE,
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            movement: None,
            frame: CreateFrame::Back(1),
            skin: SkinTheme::default(),
            movement_parent: None,
        }
    }
}

/// Create a definition-based entity. The origin is its bit offset in the
/// payload, `tick` the frame of the packet.
pub fn create(origin: usize, entity: &Create, tick: u32) -> Result<BitWriter, WorldError> {
    let mut flags = entity.flags;
    if entity.movement.is_some() {
        flags |= WITH_MOVEMENT;
    }
    if entity.skin.guid != 0 {
        flags |= WITH_SKIN | SKIN_THEME;
    }
    let mut out = BitWriter::new();
    out.bit(false);
    out.guid_index(entity.definition);
    out.bits(u64::from(flags), 8)?;
    if entity.skin.guid != 0 {
        out.bits(entity.skin.guid & 0x7fff_ffff, 32)?;
        out.bit(entity.skin.golden);
    }
    if flags & WITH_TRANSFORM != 0 {
        for value in entity.position.into_iter().chain(entity.rotation) {
            out.f32(value);
        }
    }
    if flags & (WITH_TRANSFORM | WITH_SCALE) != 0 {
        for _ in 0..3 {
            out.f32(1.0);
        }
    }
    if let Some(movement) = &entity.movement {
        write_movement(
            &mut out,
            movement,
            Some(entity.frame.back(tick)),
            Some(CREATE_BASE),
            entity.movement_parent,
        )?;
    }
    write_components(&mut out, origin, &entity.components)?;
    Ok(out)
}

/// A create of map placeable `index` with `components` as its update body
/// (applied before the entity's spawn callbacks run, as a full create's
/// are): at the map's transform, or, with `movement`, at the movement
/// state's (a bit after the index, then the state counted back from
/// [`CREATE_BASE`] by [`FRAME_ZERO_BACK`]: frame 0, as a bot's create;
/// the client's create `0x7FF78969C360` @`0x7FF78969C8BD` takes the
/// entity's transform from it and stores it into component 28, which
/// gives the transform of an entity with component 28 and no mover; refs
/// `Payloads.md` "ModeGraph5 payload position" §2, `MapEntities.md`
/// "MapAnim").
pub fn create_placeable(
    origin: usize,
    index: u32,
    components: &[Component],
    movement: Option<&Movement>,
) -> Result<BitWriter, WorldError> {
    let mut out = BitWriter::new();
    out.bit(true);
    out.bits(u64::from(index), 32)?;
    out.bit(movement.is_some());
    if let Some(movement) = movement {
        write_movement(
            &mut out,
            movement,
            Some(FRAME_ZERO_BACK),
            Some(CREATE_BASE),
            None,
        )?;
    }
    write_components(&mut out, origin, components)?;
    Ok(out)
}

pub fn update(origin: usize, components: &[Component]) -> Result<BitWriter, WorldError> {
    let mut out = BitWriter::new();
    write_components(&mut out, origin, components)?;
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    Create(Box<Create>),
    /// A map placeable's index, the components of its create and the
    /// movement state that places it ([`create_placeable`]).
    Placeable(u32, Vec<Component>, Option<Box<Movement>>),
    Update(Vec<Component>),
    Destroy,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityUpdate {
    pub entity: u32,
    pub operation: Option<Operation>,
    pub movement: Option<Movement>,
    pub chunk: Option<BitWriter>,
    pub ch2: Option<BitWriter>,
}

fn write_entity(out: &mut BitWriter, item: &EntityUpdate, tick: u32) -> Result<(), WorldError> {
    let after_ch1 = item.operation.is_some() || item.movement.is_some() || item.ch2.is_some();
    out.entity_id(Some(item.entity));
    out.bit(true); // Channel 0 reads nothing after its run bit.
    out.bit(after_ch1 || item.chunk.is_some());
    if !after_ch1 && item.chunk.is_none() {
        return Ok(());
    }
    out.bit(item.chunk.is_some());
    if let Some(chunk) = &item.chunk {
        out.bit(false); // Skipped by the client.
        out.append(chunk);
    }
    out.bit(after_ch1);
    if !after_ch1 {
        return Ok(());
    }
    if let Some(ch2) = &item.ch2 {
        out.append(ch2);
    } else {
        out.bits(0, 2)?; // No event or state on channel 2.
    }
    out.bit(true);
    out.bit(item.movement.is_some());
    if let Some(state) = &item.movement {
        out.append(&movement_record(state, Some(tick))?);
    }
    out.bit(item.operation.is_some());
    let Some(operation) = &item.operation else {
        return Ok(());
    };
    let opcode = match operation {
        Operation::Create(_) | Operation::Placeable(..) => 1,
        Operation::Update(_) => 2,
        Operation::Destroy => 3,
    };
    out.bits(opcode, 2)?;
    let origin = out.bit_len() + 14;
    let record = match operation {
        Operation::Create(entity) => Some(create(origin, entity, tick)?),
        Operation::Placeable(index, components, movement) => Some(create_placeable(
            origin,
            *index,
            components,
            movement.as_deref(),
        )?),
        Operation::Update(components) => Some(update(origin, components)?),
        Operation::Destroy => None,
    };
    if let Some(record) = record {
        if record.bit_len() >= 1 << 14 {
            return Err(WorldError::EntityRecordTooLong);
        }
        out.bits(record.bit_len() as u64, 14)?;
        out.append(&record);
    }
    out.bit(false); // No channel 5 payload.
    Ok(())
}

/// One complete global alive byte and the map revision of its last mutation.
/// Bytes only clear within a map; unrelated bits must be preserved by the producer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapByte {
    pub value: u8,
    pub changed: u64,
}

/// A borrowed current map state, not an entity component or replay full-state wrapper.
/// Revision 1 initializes every byte; delivery substitutes the peer's ACKed `since`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapBits<'a> {
    pub revision: u64,
    pub since: u64,
    pub bytes: &'a [MapByte],
}

/// Encode one kind-1 payload. Entity and message ordering belong to the
/// caller; `clock` is the ch3 clock flags.
pub fn frame(
    tick: u32,
    ack: u32,
    clock: u8,
    reliable: &[(u32, Encoded)],
    unreliable: &[Encoded],
    entities: &[&EntityUpdate],
) -> Result<Vec<u8>, WorldError> {
    frame_with(
        tick,
        ack,
        clock,
        reliable,
        unreliable,
        entities,
        None,
        &mut RecordBits::default(),
    )
}

/// The records [`select_frame`]'s attempts share: each record that reads
/// nothing of where it stands in the frame (no create or update) is
/// written once, then copied into each attempt.
#[derive(Default)]
struct RecordBits(Vec<(*const EntityUpdate, BitWriter)>);

#[allow(clippy::too_many_arguments)]
fn frame_with(
    tick: u32,
    ack: u32,
    clock: u8,
    reliable: &[(u32, Encoded)],
    unreliable: &[Encoded],
    entities: &[&EntityUpdate],
    map_bits: Option<MapBits<'_>>,
    records: &mut RecordBits,
) -> Result<Vec<u8>, WorldError> {
    if entities.len() > MAX_ENTITY_RECORDS {
        return Err(WorldError::TooManyEntities);
    }
    let mut out = BitWriter::new();
    out.var_a(tick);
    write_channel(&mut out, reliable, unreliable)?;
    out.var_a(ack);
    out.bits(u64::from(clock & 0xF), 4)?;
    out.bit(false); // No ping time.
    out.bit(true); // Keep channel 4.
    // Live global channel 5 (6DE110 -> 6F37C0 -> 6F3FF0):
    // no alignment or replay listener's present/full wrapper.
    if let Some(map) = map_bits.filter(|map| map.revision > map.since) {
        for (index, byte) in map.bytes.iter().enumerate() {
            if byte.changed > map.since {
                let index =
                    u8::try_from(index).map_err(|_| WorldError::MapByteIndexOutOfRange(index))?;
                out.bit(true);
                out.bits(u64::from(index), 8)?;
                out.bits(u64::from(byte.value), 8)?;
            }
        }
    }
    out.bit(false);
    out.bits(entities.len() as u64, 7)?;
    for &entity in entities {
        // A create's or update's record is laid out from its place in the
        // frame (`origin`).
        if !matches!(entity.operation, None | Some(Operation::Destroy)) {
            write_entity(&mut out, entity, tick)?;
            continue;
        }
        let key = std::ptr::from_ref(entity);
        match records.0.iter().find(|(kept, _)| std::ptr::eq(*kept, key)) {
            Some((_, bits)) => out.append(bits),
            None => {
                let mut bits = BitWriter::new();
                write_entity(&mut bits, entity, tick)?;
                out.append(&bits);
                records.0.push((key, bits));
            }
        }
    }
    Ok(out.into_bytes())
}

pub struct FrameCandidates<'a, Queued = EntityUpdate> {
    pub tick: u32,
    /// The ch3 clock flags.
    pub clock: u8,
    pub reliable: &'a [(u32, Encoded)],
    pub unreliable: &'a [Encoded],
    /// Optional global channel-5 state. `None` preserves the existing live header.
    pub map_bits: Option<MapBits<'a>>,
    pub queued: &'a [Queued],
    pub movements: &'a [EntityUpdate],
    /// The final movement, if present, corrects the owner: it gets its room
    /// before the records that don't fit beside it (at least the first
    /// record still goes).
    pub owner_correction: bool,
    pub reliable_only: bool,
}

#[derive(Debug)]
pub struct SelectedFrame<'a> {
    pub payload: Vec<u8>,
    pub reliable_count: usize,
    pub unreliable_count: usize,
    pub entities: Vec<&'a EntityUpdate>,
    /// The revision whose complete pending delta list was actually encoded.
    pub map_revision: Option<u64>,
}

/// Fit candidates in channel priority order. This only selects a payload.
/// Queue removal, resend bookkeeping and correction commits belong to the
/// session and must happen after its datagram is sent successfully.
pub fn select_frame<'a, Queued: Borrow<EntityUpdate>>(
    candidates: FrameCandidates<'a, Queued>,
    ack_for_records: impl Fn(&[&EntityUpdate]) -> u32,
) -> Result<SelectedFrame<'a>, WorldError> {
    let FrameCandidates {
        tick,
        clock,
        reliable,
        unreliable,
        map_bits,
        queued,
        movements,
        owner_correction,
        reliable_only,
    } = candidates;
    let mut reliable = &reliable[..reliable.len().min(MAX_PER_KIND)];
    let mut unreliable = if reliable_only {
        &[]
    } else {
        &unreliable[..unreliable.len().min(MAX_PER_KIND)]
    };
    let mut map_bits = map_bits.filter(|map| {
        !reliable_only
            && map.revision > map.since
            && map.bytes.iter().any(|byte| byte.changed > map.since)
    });
    let had_queued_data = !reliable.is_empty() || !unreliable.is_empty() || !queued.is_empty();
    let mut entities: Vec<_> = if reliable_only {
        Vec::new()
    } else {
        queued
            .iter()
            .map(Borrow::borrow)
            .chain(movements)
            .take(MAX_ENTITY_RECORDS)
            .collect()
    };
    // Each attempt below writes the frame again: its records once.
    let mut written = RecordBits::default();
    let mut encode = |reliable: &[(u32, Encoded)],
                      unreliable: &[Encoded],
                      records: &[&EntityUpdate],
                      map_bits: Option<MapBits<'_>>| {
        frame_with(
            tick,
            ack_for_records(records),
            clock,
            reliable,
            unreliable,
            records,
            map_bits,
            &mut written,
        )
    };
    let mut payload = encode(reliable, unreliable, &entities, map_bits)?;
    if payload.len() > MAX_PAYLOAD {
        if !unreliable.is_empty() || !entities.is_empty() {
            payload = encode(reliable, &[], &[], map_bits)?;
        }
        while payload.len() > MAX_PAYLOAD {
            if reliable.len() <= 1 {
                // Reliable messages have priority. Defer the entire map list,
                // never ACK a partially encoded revision.
                if map_bits.take().is_none() {
                    return Err(WorldError::ReliableMessageDoesNotFit);
                }
            } else {
                reliable = &reliable[..reliable.len() / 2];
            }
            payload = encode(reliable, &[], &[], map_bits)?;
        }
        while !unreliable.is_empty() {
            let attempt = encode(reliable, unreliable, &[], map_bits)?;
            if attempt.len() <= MAX_PAYLOAD {
                payload = attempt;
                break;
            }
            unreliable = &unreliable[..unreliable.len() / 2];
        }
        while !entities.is_empty() {
            let attempt = encode(reliable, unreliable, &entities, map_bits)?;
            if attempt.len() <= MAX_PAYLOAD {
                payload = attempt;
                break;
            }
            entities.truncate(entities.len() / 2);
        }
    }
    let own = if owner_correction && !reliable_only {
        movements.last()
    } else {
        None
    };
    // The owner's correction goes before the records that don't fit with
    // it: the records keep their order and the packet keeps as many of them
    // as fit beside it, at least the first (so a burst still drains a record
    // a packet; without room for both, the record goes). With the
    // correction last, a Workshop burst after a checkpoint's teleport held
    // the teleport back for ~0.5 s and the owner's client went on from where
    // it was (refs report `Doomfist.md` §18).
    if let Some(own) = own
        && !entities.iter().any(|record| std::ptr::eq(*record, own))
    {
        let least = usize::from(!entities.is_empty());
        let mut keep = entities.len().min(MAX_ENTITY_RECORDS - 1);
        loop {
            let mut records = entities[..keep].to_vec();
            records.push(own);
            let Ok(attempt) = encode(reliable, unreliable, &records, map_bits) else {
                break; // Preserve the already validated packet.
            };
            if attempt.len() <= MAX_PAYLOAD {
                entities = records;
                payload = attempt;
                break;
            }
            if keep <= least {
                break;
            }
            keep = (keep / 2).max(least);
        }
    }
    if !reliable_only
        && had_queued_data
        && reliable.is_empty()
        && unreliable.is_empty()
        && entities.is_empty()
        && map_bits.is_none()
    {
        return Err(WorldError::QueuedDataDoesNotFit);
    }
    Ok(SelectedFrame {
        payload,
        reliable_count: reliable.len(),
        unreliable_count: unreliable.len(),
        entities,
        map_revision: map_bits.map(|map| map.revision),
    })
}

#[cfg(test)]
mod tests;
