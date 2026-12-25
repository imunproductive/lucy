//! Damage and ballistics read from authored weapon volley nodes in build 104319.

use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::Path,
    sync::Arc,
};

use serde::Deserialize;
use serde_json::Value as Json;

use crate::{
    expr::{EvalError, to_float, truthy},
    graph::{Node, asset_guid, field_at},
    vitals::PoolKinds,
    vm::Site,
    wire::{Value, Variables},
};

/// What a direct hit does to a breakable map prop, apart from the health it
/// takes: its volley's `STU_00D9C7E1` `m_1DB42474` and `m_66D29548`, which
/// the client compiles beside the health change (`0x7FF789C97AF0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalImpact {
    pub magnitude: f32,
    pub severity: i32,
}

impl PhysicalImpact {
    /// A hit that authors neither field.
    pub const NONE: Self = Self {
        magnitude: 0.0,
        severity: 3,
    };
}

#[derive(Clone, Debug, PartialEq)]
pub struct HitDefinition {
    pub amount: f64,
    pub physical: PhysicalImpact,
    pub loadout: Option<u64>,
    pub critical: f64,
    pub falloff: Option<DamageFalloff>,
    /// The health change's damage tags, which the struck body's damage
    /// message carries.
    pub tags: DamageTags,
    /// Whether the hit may strike allies (`m_50C84E9E`).
    pub allies: bool,
    /// `m_93CDFD2F`: false is healing only, never enemy damage.
    pub damage: bool,
    /// The authored predicate's location in its source volley.
    pub filter: Option<HitFilterPath>,
    /// The aura delivered by this health hit, even when its amount is zero.
    pub aura: Option<u64>,
    /// Shared by every pellet of a volley; rings are evaluated only once.
    pub knockback: Option<Arc<DirectHitForce>>,
}

/// The most damage tags an authored health change lists in build 104319.
const MAX_DAMAGE_TAGS: usize = 8;

/// The tag of damage that reaches shields alone. [INFERENCE] One node lists
/// it, Sombra's EMP on a body (`0B32` rid8, 10000), which empties shields
/// and leaves health and armour (`RulesNotes.md` 137). No graph tests it and
/// the client has no code for it, so only the retail server can have read
/// it; the node's other tags have readers of their own (refs report
/// `EmpDamage.md`).
const SHIELDS_ONLY: u64 = 0x0d80_0000_0000_2910;

/// The damage tags of an authored health change (`STUStatescriptModifyHealth`
/// `m_148F3152`, each an `STUStatescriptModifyHealthTag` whose `m_EE3055BD`
/// names an identifier `01C`): what kind of hit it is. The struck body's
/// graphs test them; the Training Bot's flinch (`0E8C` rid 0 to 31) picks
/// its strength by `03EF`, `0302`, `09AB` and `09A1` to `09A7`, and a hit
/// with `078D` (splash) plays its knockback anim. In order, at most 8 (the
/// most any 104319 graph lists).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DamageTags {
    ids: [u64; MAX_DAMAGE_TAGS],
    len: u8,
}

impl DamageTags {
    /// No tags.
    pub const NONE: Self = Self {
        ids: [0; MAX_DAMAGE_TAGS],
        len: 0,
    };

    /// The tags of `modify` (an `STUStatescriptModifyHealth`), each read
    /// with `evaluate`; a tag that doesn't read as an identifier is left out.
    pub fn from_authored(
        modify: &Json,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Self {
        let mut tags = Self::default();
        let listed = modify
            .get("m_148F3152")
            .and_then(Json::as_array)
            .map_or(&[][..], Vec::as_slice);
        for tag in listed {
            let Some(config) = tag.get("m_EE3055BD").filter(|value| !value.is_null()) else {
                continue;
            };
            if let Ok(Value::Asset(id)) = evaluate(config) {
                tags.push(id);
            }
        }
        tags
    }

    /// Add a tag; one past the eighth is dropped.
    pub(crate) fn push(&mut self, id: u64) {
        if let Some(slot) = self.ids.get_mut(usize::from(self.len)) {
            *slot = id;
            self.len += 1;
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.ids[..usize::from(self.len)].iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The kinds of pool damage with these tags reaches: every one, or the
    /// shields alone with [`SHIELDS_ONLY`].
    pub fn pools(&self) -> PoolKinds {
        if self.iter().any(|tag| tag == SHIELDS_ONLY) {
            PoolKinds::SHIELDS
        } else {
            PoolKinds::ALL
        }
    }

    /// As a message parameter: an array of identifiers.
    pub fn to_value(&self) -> Value {
        Value::Array(self.iter().map(Value::Asset).collect())
    }
}

impl FromIterator<u64> for DamageTags {
    fn from_iter<I: IntoIterator<Item = u64>>(ids: I) -> Self {
        let mut tags = Self::default();
        for id in ids {
            tags.push(id);
        }
        tags
    }
}

/// A relative path into the original volley. Predicates remain in the graph;
/// flights retain their original ShotEvent instead of copying JSON.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HitFilterPath {
    Direct,
    Blast,
    ExpiryDirect,
    ExpiryBlast,
}

impl HitFilterPath {
    pub fn config(self, node: &Node) -> Option<&Json> {
        node.field(match self {
            Self::Direct => "m_6396149F.m_DBAC4DDB",
            Self::Blast => "m_D2D11CE9.m_DBAC4DDB",
            Self::ExpiryDirect => "m_747ECB51.m_volley.m_6396149F.m_DBAC4DDB",
            Self::ExpiryBlast => "m_747ECB51.m_volley.m_D2D11CE9.m_DBAC4DDB",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageFalloff {
    pub start: f64,
    pub end: f64,
    pub floor: f64,
}

/// The critical multiplier of a hit definition that names none
/// (`m_A872C70E` absent). Read from the 104319 volleys (no client code
/// read): the hits that leave it out are those of the weapons that score
/// headshots, Cassidy's Peacekeeper (`01D2`), Tracer's pistols, Hanzo's
/// arrows, Genji's shuriken, Mei's icicle, Torbjörn's rivets and the rest;
/// the ones that can't (Pharah's rockets, Junkrat's grenades, the Helix
/// Rockets, Fan the Hammer, Ana's darts, Moira's orbs) set it to 1. Every
/// hero body's head zone says 2 (`hitboxes.rs`), as do the hits that name
/// it (Soldier: 76's rifle outside Tactical Visor). Python fell back to 1,
/// and to 2 for Cassidy's primary and Mei's icicle alone (leafall903/ORPHEUS
/// (MIT) `combat.py` `hit_def`, `mccree.py` `critical_default`).
pub const DEFAULT_CRITICAL: f64 = 2.0;

/// The hit definition field that scales its critical multiplier when it
/// is above 0: 0 on every 104319 hit but Widowmaker's scoped shot (`001B`),
/// 1.25, which makes its headshot the public 2.5 times (assumption: read
/// from that one use).
const CRITICAL_SCALE: &str = "m_BC54C84B";

impl HitDefinition {
    pub fn from_authored(
        config: &Json,
        evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        Self::from_config(config, evaluate, true)
    }

    fn from_config(
        config: &Json,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
        direct: bool,
    ) -> Result<Option<Self>, EvalError> {
        if !config.is_object() {
            return Ok(None);
        }
        let mut field = |config: &Json, key: &str| {
            config
                .get(key)
                .filter(|value| !value.is_null())
                .map(&mut evaluate)
                .transpose()
        };
        let number = |value: Option<Value>| match value {
            Some(Value::Null) | None => None,
            Some(value) => Some(to_float(&value)).filter(|value| value.is_finite()),
        };
        let modify = &config["m_modifyHealth"];
        let amount = number(field(modify, "m_amount")?).unwrap_or(0.0);
        let loadout = match field(modify, "m_loadout")? {
            Some(Value::Asset(guid)) => Some(guid),
            _ => None,
        };
        let falloff = match (
            number(field(config, "m_EAD7F104")?),
            number(field(config, "m_157E5BC5")?),
            number(field(config, "m_72A81154")?),
        ) {
            (Some(start), Some(end), Some(floor)) if start < end => {
                Some(DamageFalloff { start, end, floor })
            }
            _ => None,
        };
        let scale = number(field(config, CRITICAL_SCALE)?)
            .filter(|scale| *scale > 0.0)
            .unwrap_or(1.0);
        let critical = number(field(config, "m_A872C70E")?).unwrap_or(DEFAULT_CRITICAL) * scale;
        let aura = match field(modify, "m_277A4ECA")? {
            Some(Value::Asset(aura)) if aura != 0 => Some(aura),
            _ => None,
        };
        let physical = PhysicalImpact {
            magnitude: number(field(config, "m_1DB42474")?)
                .map_or(PhysicalImpact::NONE.magnitude, |value| value as f32),
            severity: number(field(config, "m_66D29548")?)
                .map_or(PhysicalImpact::NONE.severity, |value| value as i32),
        };
        Ok(Some(Self {
            amount,
            physical,
            loadout,
            critical,
            falloff,
            tags: DamageTags::from_authored(modify, &mut evaluate),
            allies: config.get("m_50C84E9E").and_then(Json::as_u64) == Some(1),
            damage: modify.get("m_93CDFD2F").and_then(Json::as_u64) != Some(0),
            filter: config
                .get("m_DBAC4DDB")
                .filter(|filter| !filter.is_null())
                .map(|_| HitFilterPath::Direct),
            aura,
            knockback: if direct {
                DirectHitForce::from_authored(modify, &mut evaluate)?.map(Arc::new)
            } else {
                None
            },
        }))
    }

    /// The amount this hit gives an allied target; healing does not use
    /// critical zones or damage falloff.
    pub fn ally_heal(&self) -> f64 {
        if self.allies { self.amount } else { 0.0 }
    }

    pub fn admits_relation(&self, enemy: bool) -> bool {
        if enemy { self.damage } else { self.allies }
    }

    pub fn damage_at(&self, distance: f64, head: bool) -> f64 {
        if !self.damage {
            return 0.0;
        }
        let scale = self.falloff.map_or(1.0, |falloff| {
            if distance <= falloff.start {
                1.0
            } else if distance >= falloff.end {
                falloff.floor
            } else {
                1.0 + (falloff.floor - 1.0) * (distance - falloff.start)
                    / (falloff.end - falloff.start)
            }
        });
        self.amount * scale * if head { self.critical } else { 1.0 }
    }
}

const DEFAULT_LIFETIME: f64 = 5.0;
const RING_EPSILON: f64 = 1e-9;
/// The projectile motion class of an arc: `m_599AB8D7` is its downward
/// acceleration in m/s² (9.8 for Hanzo's arrows, Junkrat's grenades and
/// Torbjörn's rivets; Tracer's Pulse Bomb sets its variable `1CDD` to 30).
/// With `m_D0C4CF49` set it pulls nothing in flight: the client's motion
/// step (`0x7FF789C81A70`) skips a motion whose `+0x24` (that field, filled
/// by `0x7FF789C97AF0`) is set while the projectile's `+0x24C` is 0
/// (assumption: a count of its bounces or hits; only Echo's Sticky Bombs,
/// `1C36`, set the field, and they stick at their first hit, so it is 0
/// for their whole flight).
const GRAVITY_MOTION: &str = "STU_E1A5B579";
/// Authoritative contact widths (`C97AF0` contact +28/+30): enemy
/// `m_57DAE1B5` and ally `m_61CD1F5B`. The alternate enemy width
/// `m_71A4B759` (+2C) is selected for nonlocal shooters by `A33D50`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ActorRadii {
    pub enemy: f64,
    pub ally: f64,
}

impl ActorRadii {
    pub fn from_authored(
        contact: &Json,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Self, EvalError> {
        let mut radius = |field| -> Result<f64, EvalError> {
            let value = authored_number(contact.get(field), 0.0, &mut evaluate)?;
            Ok(if value.is_finite() {
                value.max(0.0)
            } else {
                0.0
            })
        };
        Ok(Self {
            enemy: radius("m_57DAE1B5")?,
            ally: radius("m_61CD1F5B")?,
        })
    }
}

/// The independent map sphere width, copied to native contact +34.
pub fn contact_map_radius(
    contact: &Json,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<f64, EvalError> {
    let radius = authored_number(contact.get("m_1FFD8312"), 0.0, &mut evaluate)?;
    Ok(if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    })
}

/// Native sticky contact policy (`m_55E8761C`, setup +98;
/// C88B50/C8EEB0). Dead-target release is not an explosion fuse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stick {
    pub surfaces: [bool; 3],
    pub body: bool,
    /// Unmodelled attachment-only flag. None preserves a failed native
    /// evaluation; it must never be substituted with false or reject a shot.
    pub modifier_2829d9bf: Option<bool>,
    pub max_attachments: u32,
    pub release_threshold: u32,
    pub pause_lifetime: bool,
    pub lifetime_cap: f64,
    pub hold: f64,
    pub map_normal_offset: f64,
    pub direction_offset: f64,
    pub release_on_dead: bool,
    pub align_normal: bool,
    pub ceiling_normal: f64,
    pub floor_normal: f64,
}

impl Stick {
    fn from_authored(
        fields: &Json,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
        unmodelled: &mut Vec<String>,
    ) -> Result<Option<Self>, EvalError> {
        let Some(config) = fields.get("m_55E8761C").filter(|value| value.is_object()) else {
            return Ok(None);
        };
        // These attachment modifiers require native bone/model witnesses or
        // response flags the current body kernels do not expose. Keep them
        // visible rather than inventing their semantics.
        for name in ["m_C176AA10", "m_5A05F629", "m_EBCED433", "m_12654E6E"] {
            if authored_number(config.get(name), 0.0, &mut evaluate)? != 0.0 {
                unmodelled.push(name.to_owned());
            }
        }
        let modifier_2829d9bf = authored_number(config.get("m_2829D9BF"), 0.0, &mut evaluate)
            .ok()
            .map(|value| value != 0.0);
        if modifier_2829d9bf == Some(true) {
            unmodelled.push("m_2829D9BF".to_owned());
        }
        Ok(Some(Self {
            surfaces: [
                authored_number(config.get("m_FAEB0057"), 0.0, &mut evaluate)? != 0.0,
                authored_number(config.get("m_BE271EB6"), 0.0, &mut evaluate)? != 0.0,
                authored_number(config.get("m_1A15C84F"), 0.0, &mut evaluate)? != 0.0,
            ],
            body: authored_number(config.get("m_283B8D7D"), 0.0, &mut evaluate)? != 0.0,
            modifier_2829d9bf,
            max_attachments: authored_number(config.get("m_E02616D1"), 1.0, &mut evaluate)?.max(0.0)
                as u32,
            release_threshold: authored_number(config.get("m_89D71A4D"), 0.0, &mut evaluate)?
                .max(0.0) as u32,
            pause_lifetime: authored_number(config.get("m_24EAC676"), 1.0, &mut evaluate)? != 0.0,
            lifetime_cap: authored_number(config.get("m_F969FA7A"), 0.0, &mut evaluate)?,
            hold: authored_number(config.get("m_BCC78F70"), 0.0, &mut evaluate)?,
            map_normal_offset: authored_number(config.get("m_C01C5D2E"), 0.0, &mut evaluate)?,
            direction_offset: authored_number(config.get("m_BF8E828A"), 0.0, &mut evaluate)?,
            release_on_dead: authored_number(config.get("m_47999E82"), 0.0, &mut evaluate)? != 0.0,
            align_normal: authored_number(config.get("m_147777B3"), 0.0, &mut evaluate)? != 0.0,
            ceiling_normal: authored_number(fields.get("m_7E3AEA51"), -SURFACE_COS, &mut evaluate)?,
            floor_normal: authored_number(fields.get("m_B752FBAE"), SURFACE_COS, &mut evaluate)?,
        }))
    }

    pub fn meets_surface(self, normal: [f64; 3]) -> bool {
        let kind = if normal[1] <= self.ceiling_normal {
            0
        } else if normal[1] >= self.floor_normal {
            2
        } else {
            1
        };
        self.surfaces[kind]
    }
}

/// The entity a projectile leaves where it lands (`m_49CBA3BC`, data class
/// `STU_78BF9026`), evaluated once in its firing state: its definition
/// (`m_entityDefinition`), the graph it plays on it with that graph's
/// overrides (`m_410BF8BD`), and the 20 other options, kept as they are.
/// The class has no client registration, so what the retail server did
/// with them is not known; nothing here gives them a meaning
/// (`refs/reports/Deployables.md` "Impact-spawn migration").
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectileImpactSpawn {
    pub source: Site,
    pub definition: u64,
    pub graph: Option<u32>,
    pub variables: Variables,
    pub native_fields: BTreeMap<u32, Value>,
}

impl ProjectileImpactSpawn {
    /// The 20 options other than the definition and the graph, by hash.
    const OPTIONS: [(u32, &str); 20] = [
        (0xe299_0e7c, "m_E2990E7C"),
        (0x40cd_1657, "m_40CD1657"),
        (0x6e3b_6397, "m_6E3B6397"),
        (0xf73f_9d67, "m_F73F9D67"),
        (0x698a_7b7f, "m_698A7B7F"),
        (0x953f_f192, "m_953FF192"),
        (0x9ea7_1dcc, "m_9EA71DCC"),
        (0x4fe1_1ee9, "m_4FE11EE9"),
        (0xc176_aa10, "m_C176AA10"),
        (0xeb03_e1c2, "m_EB03E1C2"),
        (0x52fe_7b8e, "m_52FE7B8E"),
        (0x4dcf_fc1a, "m_4DCFFC1A"),
        (0x262d_ee2f, "m_262DEE2F"),
        (0x62d8_0e40, "m_62D80E40"),
        (0x21b0_9bfc, "m_21B09BFC"),
        (0xc298_d18c, "m_C298D18C"),
        (0x3f87_88f4, "m_3F8788F4"),
        (0x5aaf_f322, "m_5AAFF322"),
        (0x8a07_6920, "m_8A076920"),
        (0x9a52_02cb, "m_9A5202CB"),
    ];

    /// None when the volley leaves nothing (a null `m_49CBA3BC`).
    pub fn from_authored(
        config: &Json,
        source: Site,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        if config.is_null() {
            return Ok(None);
        }
        if config.get("$").and_then(Json::as_str) != Some("STU_78BF9026") {
            return Err(EvalError::UnsupportedConfig("impact spawn".into()));
        }
        let field = |name| config.get(name).unwrap_or(&Json::Null);
        let Value::Asset(definition) = evaluate(field("m_entityDefinition"))? else {
            return Err(EvalError::MalformedConfig("impact spawn definition"));
        };
        if definition >> 48 != 0x0400 {
            return Err(EvalError::MalformedConfig("impact spawn definition"));
        }
        let mut graph = None;
        let mut variables = Variables::new();
        match evaluate(field("m_410BF8BD"))? {
            // No reference, or an empty one (Torbjörn's turret, `16C5`
            // pos3: the zero asset).
            Value::Null | Value::Asset(0) => {}
            Value::Asset(guid) => graph = Some(guid),
            // A graph with overrides: the graph under 0x4065, then the
            // overridden variables.
            Value::Map(entries) => {
                for (key, value) in entries {
                    match (key, value) {
                        (Value::Integer(0x4065), Value::Asset(guid)) => graph = Some(guid),
                        (Value::Integer(key), value) => {
                            let key = u32::try_from(key)
                                .map_err(|_| EvalError::MalformedConfig("impact spawn override"))?;
                            variables.insert(key, value);
                        }
                        _ => return Err(EvalError::MalformedConfig("impact spawn graph")),
                    }
                }
                if graph.is_none() {
                    return Err(EvalError::MalformedConfig("impact spawn graph"));
                }
            }
            _ => return Err(EvalError::MalformedConfig("impact spawn graph")),
        }
        if graph.is_some_and(|guid| guid >> 48 != 0x0580) {
            return Err(EvalError::MalformedConfig("impact spawn graph"));
        }
        let mut native_fields = BTreeMap::new();
        for (key, name) in Self::OPTIONS {
            native_fields.insert(key, evaluate(field(name))?);
        }
        Ok(Some(Self {
            source,
            definition,
            graph: graph.map(|guid| guid as u32),
            variables,
            native_fields,
        }))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectileBallistics {
    pub speed: f64,
    /// Seconds it flies at most (`m_projectileLifetime`).
    pub lifetime: f64,
    /// Metres it flies at most, along its path (`m_FEC435C6`; None when 0):
    /// the client's step (`0x7FF789C82C80`) adds each step's chord to the
    /// projectile's `+0x50` and cuts the step that would pass the range at
    /// it, as it cuts the one that would pass the lifetime. An arc's or a
    /// bounce's path is longer than its straight line, and a projectile its
    /// graphs slow takes longer over it. Assumption: 0 is no limit (six
    /// volleys author 0.0, Echo's Sticky Bombs `1C36` and Torbjörn's rivets
    /// `16C5` among them, which fly; the code read would stop them dead, so
    /// something not found replaces it).
    pub range: Option<f64>,
    pub definition: Option<u64>,
    pub direct: Option<HitDefinition>,
    pub blast: Option<Blast>,
    /// Relation-specific actor widths, evaluated at launch.
    pub actor_radii: ActorRadii,
    /// SERVER-POLICY INFERENCE: apply the authored body continuation budget
    /// (`m_6396149F.m_B4454CD7`) only to straight volleys without authored
    /// bounce, stick or impact-spawn stages. Retail confirms piercing for
    /// Fire Strike, Dragonstrike and Mei/Moira sprays; complex stages need
    /// actor-graph response before further travel. C89F00 ends when actual
    /// count > budget, so zero ends on the first body. This is unrelated
    /// to `m_66D29548`, which is physical impact severity, not piercing.
    pub body_continuations: u32,
    /// The radius in metres swept against map surfaces, independently of
    /// [`Self::actor_radii`]: the contact block's `m_1FFD8312`
    /// (`m_6396149F`, `STU_00D9C7E1`), 0 when unset. Native setup
    /// `0x7FF789C97AF0` copies it to contact runtime +0x34, which
    /// `0x7FF789C85500` uses for the map sphere query. Junkrat's grenades
    /// (`022B` rid29) and Sigma's Hyperspheres (`187F`) set 0.1;
    /// Roadhog's Scrap Gun shell (`01C6`) leaves it unset.
    pub map_radius: f64,
    /// The arc's downward acceleration in m/s²: the sum of the volley's
    /// gravity motions (`m_projectileMotions`) that pull in flight
    /// ([`GRAVITY_MOTION`]); 0 flies straight.
    pub gravity: f64,
    /// Authored body/surface attachment and remaining-lifetime policy.
    pub stick: Option<Stick>,
    /// How it bounces off the map's surfaces (`m_E365DB20`); none ends it
    /// at the first surface it hits.
    pub bounce: Option<Bounce>,
    /// The speed-gated landing timer (`m_8236947A`, `STU_20C861FB`).
    pub landing: Option<Landing>,
    /// The volley's motion classes the flight doesn't model, which it flies
    /// as if they weren't there (Pharah's `STU_7A5DFFF8`), and the bounce
    /// fields it ignores ([`Bounce::from_authored`]).
    pub unmodelled: Vec<String>,
    /// The volley's ray profile ([`ray_profile`]), or
    /// [`DEFAULT_PROJECTILE_PROFILE`] when unset, whose map mask its sweep
    /// meets the map with.
    pub ray_profile: Option<u64>,
}

/// A native child volley emitted at projectile expiry (`STU_DB5FDC79`,
/// `m_747ECB51.m_756187FA`). The client evaluates it when the parent is
/// fired (`0x7FF789C97AF0`), not when it expires (`0x7FF789C84EC0` ->
/// `0x7FF789C89250`). Surface-triggered uses of this block are separate.
#[derive(Clone, Debug, PartialEq)]
pub struct ExpiryVolley {
    pub ballistics: ProjectileBallistics,
    pub count: u8,
    pub rings: Option<PelletRings>,
    pub fan: Option<(f32, f32)>,
    pub lift: f64,
    /// The child's additional shot cone, radians (block `+0x54`).
    pub cone: f32,
    /// Uniform ranges of the parent's forward, right, up and world-up
    /// contributions to the child's aim (block `+0x34..+0x50`).
    pub aim: [[f32; 2]; 4],
    /// Uniform range of the parent's velocity added to each child's
    /// launch velocity (block `+0x2C..+0x30`).
    pub inherit_velocity: [f32; 2],
}

impl ExpiryVolley {
    pub fn from_authored(
        node: &Node,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Box<Self>>, EvalError> {
        let Some(config) = node.field("m_747ECB51").filter(|config| config.is_object()) else {
            return Ok(None);
        };
        if authored_number(config.get("m_756187FA"), 0.0, &mut evaluate)? == 0.0 {
            return Ok(None);
        }
        let Some(child) = config.get("m_volley").filter(|child| child.is_object()) else {
            return Ok(None);
        };
        let Some(mut ballistics) = ProjectileBallistics::from_fields(child, &mut evaluate)? else {
            return Ok(None);
        };
        if let Some(hit) = &mut ballistics.direct
            && hit.filter.is_some()
        {
            hit.filter = Some(HitFilterPath::ExpiryDirect);
        }
        if let Some(blast) = &mut ballistics.blast
            && blast.hit.filter.is_some()
        {
            blast.hit.filter = Some(HitFilterPath::ExpiryBlast);
        }
        let count = authored_number(child.get("m_numProjectilesPerShot"), 1.0, &mut evaluate)?
            .clamp(0.0, MAX_PELLETS) as u8;
        let rings = pellet_rings_fields(child, &mut evaluate)?;
        let fan = pellet_fan_fields(child, &mut evaluate)?;
        let lift = authored_number(field_at(child, "m_5EC1EB38.m_22CE7F30"), 0.0, &mut evaluate)?;
        let cone = authored_number(config.get("m_spread"), 0.0, &mut evaluate)? as f32
            * RADIANS_PER_DEGREE;
        let mut aim = [[0.0; 2]; 4];
        // The setup copier maps these pairs to the native burst block's
        // +0x34, +0x3C, +0x44 and +0x4C. Unset floats default to zero.
        for (range, names) in aim.iter_mut().zip([
            ["m_0E10C877", "m_774BACB7"],
            ["m_A1F5B528", "m_6F8895DC"],
            ["m_F8BCDB0D", "m_4ADF90EA"],
            ["m_9BD8268A", "m_51DC4874"],
        ]) {
            for (bound, name) in range.iter_mut().zip(names) {
                *bound = authored_number(config.get(name), 0.0, &mut evaluate)? as f32;
            }
        }
        let inherit_velocity = [
            authored_number(config.get("m_0C1511C3"), 0.0, &mut evaluate)? as f32,
            authored_number(config.get("m_FE864313"), 0.0, &mut evaluate)? as f32,
        ];
        Ok(Some(Box::new(Self {
            ballistics,
            count,
            rings,
            fan,
            lift,
            cone,
            aim,
            inherit_velocity,
        })))
    }
}

/// What the side of a surface a projectile hits is, by the up part of the
/// surface's normal toward the projectile: a ceiling at or below the
/// volley's `m_7E3AEA51` (−cos 45° when unset), a floor at or above its
/// `m_B752FBAE` (cos 45°), a wall between (the client's projectile hit
/// `0x7FF789C85110` compares the hit's `+0x84` with the projectile setup's
/// `+0x58` and `+0x54`, which `0x7FF789C97AF0` reads from those volley
/// fields). Assumption: that `+0x84` of the hit is the normal's up part;
/// the ±45° defaults suggest it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    Ceiling,
    Wall,
    Floor,
}

/// A projectile's bounces (`m_E365DB20`, `STU_3FE1A93B`, data only), as
/// the client's projectile hit `0x7FF789C85110` and its bounce
/// `0x7FF789C87B80` read the block the projectile setup `0x7FF789C97AF0`
/// fills from it (an unset field: 0 or false, the restitution 1; refs
/// report `BioticOrb.md` "Bounce"). A hit on a surface whose kind bounces
/// takes the velocity's part into the surface back out, scaled by the
/// restitution (`v − (1 + e)(v·n)n`), and counts a bounce; the hit after
/// the last bounce, or on a surface that doesn't bounce or whose end flag
/// is set, ends the projectile there. Moira's Biotic Orbs (`10E4` rid18,
/// rid19) bounce 99 times off every surface at full speed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounce {
    /// `m_360294F0` (block `+0x20`): the bounces it makes.
    pub count: u32,
    /// Whether a ceiling, a wall or a floor bounces it (`m_D9EFD182`,
    /// `m_E94D94BA`, `m_8BCA0BAF`; block `+0x24` to `+0x26`).
    pub bounces: [bool; 3],
    /// Whether a bounce off a ceiling, a wall or a floor ends it all the
    /// same (`m_511E9659`, `m_02C525AF`, `m_BEBAF24B`; `+0x29` to `+0x2B`).
    pub ends: [bool; 3],
    /// `m_0D20DAFD` (`+0x30`): how much of its speed into the surface it
    /// keeps, reversed; 1 when unset.
    pub restitution: f64,
    /// Tangential speed lost per second at a bounce (`m_CE33458D`,
    /// block +0x34), applied for one 16 ms simulation frame.
    pub tangent_deceleration: f64,
    /// Tangential speed retained after that loss (`m_C29D35E8`, +0x44).
    pub tangent_scale: f64,
    /// The up parts of a surface's normal at and below which it is a
    /// ceiling, and at and above which a floor ([`Surface`]).
    pub ceiling: f64,
    pub floor: f64,
}

/// The bounce block's fields the server reads, in the block's order.
const BOUNCE_FLAGS: [&str; 6] = [
    "m_D9EFD182",
    "m_E94D94BA",
    "m_8BCA0BAF",
    "m_511E9659",
    "m_02C525AF",
    "m_BEBAF24B",
];

/// The bounce block's fields the server doesn't model, with the value an
/// unset one has: `m_C176AA10` (`+0x28`, a bounce rule for hits the
/// collision marks `+0x3E` bit 0), `m_113221E0` and `m_E4405A7C` (`+0x2C`,
/// `+0x2D`, for hits on bodies), `m_8CFC1C4D` (`+0x2E`: the bounce leaves
/// along the normal), the three component slowdowns `+0x38` to `+0x40`
/// and scales `+0x48` to `+0x50`. A set one is ignored
/// (recorded in [`ProjectileBallistics::unmodelled`]). `m_DF0FE3D5`
/// (`+0x27`) is read by neither function.
const BOUNCE_UNMODELLED: [(&str, f64); 10] = [
    ("m_C176AA10", 0.0),
    ("m_113221E0", 0.0),
    ("m_E4405A7C", 0.0),
    ("m_8CFC1C4D", 0.0),
    ("m_F28BB504", 0.0),
    ("m_7D58A06F", 0.0),
    ("m_446C07E6", 0.0),
    ("m_2F054D7D", 1.0),
    ("m_A28234C2", 1.0),
    ("m_DD899B9D", 1.0),
];

impl Bounce {
    /// The volley `node`'s bounces, if it names a bounce block; each field
    /// it sets that the server ignores goes to `unmodelled`.
    fn from_authored(
        node: &Json,
        evaluate: &mut impl FnMut(&Json) -> Result<Value, EvalError>,
        unmodelled: &mut Vec<String>,
    ) -> Result<Option<Self>, EvalError> {
        let Some(block) = node.get("m_E365DB20").filter(|block| block.is_object()) else {
            return Ok(None);
        };
        let mut flags = [false; 6];
        for (flag, name) in flags.iter_mut().zip(BOUNCE_FLAGS) {
            *flag = authored_number(block.get(name), 0.0, evaluate)? != 0.0;
        }
        for (name, unset) in BOUNCE_UNMODELLED {
            let value = authored_number(block.get(name), unset, evaluate)?;
            if (value - unset).abs() > BOUNCE_EPSILON {
                unmodelled.push(format!("STU_3FE1A93B {name}"));
            }
        }
        let count = authored_number(block.get("m_360294F0"), 0.0, evaluate)?;
        let restitution = authored_number(block.get("m_0D20DAFD"), 1.0, evaluate)?;
        let tangent_deceleration = authored_number(block.get("m_CE33458D"), 0.0, evaluate)?;
        let tangent_scale = authored_number(block.get("m_C29D35E8"), 1.0, evaluate)?;
        let ceiling = authored_number(node.get("m_7E3AEA51"), -SURFACE_COS, evaluate)?;
        let floor = authored_number(node.get("m_B752FBAE"), SURFACE_COS, evaluate)?;
        if ![
            count,
            restitution,
            tangent_deceleration,
            tangent_scale,
            ceiling,
            floor,
        ]
        .iter()
        .all(|value| value.is_finite())
        {
            return Ok(None);
        }
        Ok(Some(Self {
            count: count.clamp(0.0, f64::from(u32::MAX)) as u32,
            bounces: [flags[0], flags[1], flags[2]],
            ends: [flags[3], flags[4], flags[5]],
            restitution,
            tangent_deceleration,
            tangent_scale,
            ceiling,
            floor,
        }))
    }

    /// The kind of surface a hit with this normal (toward the projectile)
    /// meets.
    pub fn surface(&self, normal: [f64; 3]) -> Surface {
        if normal[1] <= self.ceiling {
            Surface::Ceiling
        } else if normal[1] >= self.floor {
            Surface::Floor
        } else {
            Surface::Wall
        }
    }

    /// Whether the `bounce`th bounce (from 1) off `surface` happens and
    /// the projectile flies on: the surface bounces it, it has bounces
    /// left and the surface doesn't end it (`0x7FF789C87B80`).
    pub fn flies_on(&self, surface: Surface, bounce: u32) -> bool {
        let side = surface as usize;
        self.bounces[side] && bounce <= self.count && !self.ends[side]
    }
}

/// cos 45°, the client's default bounds of a floor's and a ceiling's
/// normal (`0x3F3504F2`).
const SURFACE_COS: f64 = f32::from_bits(0x3F35_04F2) as f64;
/// The client's tolerance for a bounce scale that is 1 (`0.004`).
const BOUNCE_EPSILON: f64 = 0.004;

/// A low-speed collision can arm a shorter lifetime. The copier
/// `0x7FF789C97AF0` places `STU_20C861FB` at setup +0xA0;
/// `0x7FF789C85110` chooses its ceiling/wall/floor flags, and
/// `0x7FF789C83CB0` tests the post-bounce speed before arming it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Landing {
    pub surfaces: [bool; 3],
    pub speed: f64,
    pub lifetime: f64,
    pub minimum_age: f64,
}

/// The class of a volley's literal ray profile reference (`m_C1903771`).
const RAY_PROFILE_REFERENCE: &str = "STU_20DB8AB5";

/// A weapon volley's ray profile (`m_C1903771`: a `097`, `STU_8EFC337B`),
/// which says what map collision its shots and projectiles meet and whether
/// they meet the bodies. A variable (Sombra's `0C19`, Moira's `10E4`,
/// Torbjörn's `16C5`, Baptiste's `1761`: `#8518`, the owner's team's
/// profile) reads as the asset it holds. None when it names none, as nearly
/// every hitscan volley does, when its reference is empty (Junkrat's
/// `09BA`), or when the variable holds no asset.
pub fn ray_profile(
    node: &Node,
    evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Option<u64> {
    profile_reference(node.field("m_C1903771"), evaluate)
}

/// A ray profile config (`m_C1903771`, `m_8DA39175`): a literal reference,
/// or a config var that holds the asset; None for none or an empty one.
pub(crate) fn profile_reference(
    config: Option<&Json>,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Option<u64> {
    let config = config.filter(|config| !config.is_null())?;
    let guid = if config.get("$").and_then(Json::as_str) == Some(RAY_PROFILE_REFERENCE) {
        config.get("m_C1903771").and_then(asset_guid)
    } else {
        match evaluate(config) {
            Ok(Value::Asset(guid)) => Some(guid),
            _ => None,
        }
    };
    guid.filter(|guid| *guid != 0)
}

/// The ray profile a projectile sweeps with when `m_C1903771` names none
/// (`002.097`, the fallback at `0x7FF789C9CC09`).
pub const DEFAULT_PROJECTILE_PROFILE: u64 = 0x0690_0000_0000_0002;

/// The ray profile an explosion's sight test casts with when its
/// `m_8DA39175` names none (`019.097`, the default `0x7FF789C97AF0` writes).
pub const BLAST_SIGHT_PROFILE: u64 = 0x0690_0000_0000_0019;

#[derive(Clone, Debug, PartialEq)]
pub struct Blast {
    pub hit: HitDefinition,
    pub rings: Vec<(f64, f64)>,
    /// Explode when the flight reaches its range or lifetime:
    /// `m_EEB99E41`, setup blast +0x28, tested by `0x7FF789C84EC0`.
    pub on_expiry: bool,
    /// The share of the explosion's damage its shooter takes where it
    /// reaches him: `m_8A3E3883` (none: 0). Read as the self-damage scale
    /// (assumption): 0.5 on Soldier: 76's Helix Rockets (`0254`), Pharah's
    /// rockets (`0023`), Zarya's (`0241`), Echo's (`1C36`) and Junkrat's
    /// `022A`, 0.25 on Bastion (`024F`) and Sigma (`187F`), and 0 on the
    /// Junkrat volleys that, by the public rule, don't hurt him (`022B`
    /// node 29, `096A`).
    pub self_damage: f64,
    /// The push of the explosion's ModifyHealth, if it has one.
    pub knockback: Option<Knockback>,
    /// The aura its ModifyHealth puts on each body it reaches
    /// (`m_277A4ECA`): Biotic Grenade's (`0B97` st0) names `0267`, whose
    /// graphs deal its damage (60, `0C72`) and its heal (100, `0B99`).
    /// An explosion with an aura deals none of its own amount (the
    /// grenade's 50): the aura takes it ([`crate::graph::Aura`]
    /// `takes_amount`), and no other explosion has one. It reaches
    /// every living body in its rings, allies, enemies and its shooter.
    pub aura: Option<u64>,
    /// The ray profile of the sight test that decides whether the explosion
    /// reaches a body: `m_8DA39175`, else [`BLAST_SIGHT_PROFILE`]; None when
    /// its `m_2A970629` turns the test off (no 1.74 explosion does). The
    /// client's own-push code (`0x7FF789A433F0`) tests it so before it
    /// pushes the shooter (`lucy_sim::projectile_flight`).
    pub sight: Option<u64>,
    /// How much of the explosion's push its shooter takes: `m_2FE97560`
    /// when its `m_49F60FB8` is set, else none (0). The client's own push
    /// (`0x7FF789A433F0`, run by the explosion handler `0x7FF789A3BB10` for
    /// the projectile's owner alone) gives nothing unless the flag (blob
    /// `+0x2C`) is set and the scale (blob `+0x44`) isn't 0, and hands the
    /// scale to the push's builder `0x7FF789C7DC70`. Pharah's rockets
    /// (`0023`) 1.875, Soldier's Helix Rockets (`0254`) and Junkrat's
    /// Concussion Mine (`096A`) 1, his grenades (`022B`) and Zarya's
    /// (`0241`) 0.5; Bastion (`024F`), Sigma (`187F`) and `1BBB` none.
    pub self_knockback: f64,
}

/// The push a ModifyHealth gives a body (`m_modifyHealth`; an explosion's,
/// or a graph's with knockback rings), as the client computes it
/// (`0x7FF789C7B3C0`, fed by `0x7FF789C7DC70` from the ModifyHealth's
/// runtime record that `0x7FF789C953A0` fills;
/// `D:/Work/Coding/refs/reports/OwnerPrediction.md` "BotsFixes"):
/// `m_E33EFEE1` metres a second away along the ground, `m_10399AE7` times
/// the vertical part of the unit line from the push's origin to the body
/// upward, at least `m_583C208B` upward, each scaled by the knockback rings
/// (`m_knockbackRings`, `STUStatescriptModifyHealthKnockbackRing`:
/// `m_579D7CFF` away, `m_10399AE7` upward; the client never reads
/// `m_9102DA3F`) at the body's distance.
#[derive(Clone, Debug, PartialEq)]
pub struct Knockback {
    /// `m_E33EFEE1`.
    pub away: f64,
    /// `m_10399AE7`.
    pub upward: f64,
    /// `m_583C208B`: the least upward speed, while the upward ring scale
    /// is above 0 (Concussion Mine `096A`: 15 away and 15 up).
    pub lift: f64,
    /// Each ring's radius and its scale of the push away, `m_579D7CFF`, by
    /// radius.
    pub away_rings: Vec<(f64, f64)>,
    /// Each ring's radius and its upward scale, `m_10399AE7`, by radius.
    pub upward_rings: Vec<(f64, f64)>,
}

/// An authored ModifyHealth origin, resolved against the hit's world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForceOrigin {
    Point([f64; 3]),
    Entity(u32),
}

/// Direct-hit force data. An explicit vector replaces the radial vector,
/// not its ring attenuation (`C7B3C0`); Coach Gun authors both.
#[derive(Clone, Debug, PartialEq)]
pub struct DirectHitForce {
    pub origin: Option<ForceOrigin>,
    pub vector: Option<[f64; 3]>,
    pub radial: Option<Knockback>,
    pub speed_cap: f64,
    /// ModifyHealth `m_9B350209`, runtime record byte 113.
    pub flag_9b350209: bool,
}

impl DirectHitForce {
    fn from_authored(
        modify: &Json,
        evaluate: &mut impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        let vector = match modify.get("m_1376B4DF").filter(|value| !value.is_null()) {
            Some(config) => match evaluate(config)? {
                Value::Vector(vector) if vector.iter().all(|part| part.is_finite()) => Some(vector),
                _ => None,
            },
            None => None,
        };
        let away = authored_number(modify.get("m_E33EFEE1"), 0.0, evaluate)?;
        let upward = authored_number(modify.get("m_10399AE7"), 0.0, evaluate)?;
        // C953A0 uses -FLT_MAX for an unset lift, not the legacy blast
        // parser's zero. Direct hits without rings still have ring scales 1.
        let lift = authored_number(modify.get("m_583C208B"), -f64::from(f32::MAX), evaluate)?;
        let radial = if vector.is_some() || away.abs() > PUSH_GATE || upward.abs() > PUSH_GATE {
            Some(Knockback {
                away,
                upward,
                lift,
                away_rings: authored_rings(
                    modify.get("m_knockbackRings"),
                    "m_579D7CFF",
                    1.0,
                    evaluate,
                )?,
                upward_rings: authored_rings(
                    modify.get("m_knockbackRings"),
                    "m_10399AE7",
                    1.0,
                    evaluate,
                )?,
            })
        } else {
            None
        };
        if vector.is_none() && radial.is_none() {
            return Ok(None);
        }
        let origin = match modify.get("m_C0139FA6").filter(|value| !value.is_null()) {
            Some(config) => match evaluate(config)? {
                Value::Vector(point) if point.iter().all(|part| part.is_finite()) => {
                    Some(ForceOrigin::Point(point))
                }
                Value::Entity(entity) if crate::expr::valid_entity(entity) => {
                    Some(ForceOrigin::Entity(entity))
                }
                _ => None,
            },
            None => None,
        };
        let speed_cap = authored_number(modify.get("m_8394CF8C"), f64::from(f32::MAX), evaluate)?;
        let flag_9b350209 = match modify.get("m_9B350209").filter(|value| !value.is_null()) {
            Some(config) => truthy(&evaluate(config)?),
            None => false,
        };
        Ok(Some(Self {
            origin,
            vector,
            radial,
            speed_cap,
            flag_9b350209,
        }))
    }

    /// `C7B3C0`: ring attenuation, explicit-vector override and minimum lift.
    pub fn push(&self, line: [f64; 3], distance: f64) -> Option<[f64; 3]> {
        let radial = self.radial.as_ref();
        let push = if let Some(vector) = self.vector {
            let away = radial.map_or(1.0, |radial| {
                ring_scale_or_one(&radial.away_rings, distance)
            });
            let rise = radial.map_or(1.0, |radial| {
                ring_scale_or_one(&radial.upward_rings, distance)
            });
            let upward = vector[1] * rise;
            let upward = if rise > 0.0 {
                upward.max(radial.map_or(-f64::from(f32::MAX), |radial| radial.lift))
            } else {
                upward
            };
            [vector[0] * away, upward, vector[2] * away]
        } else {
            radial?.push(line, distance, 1.0)?
        };
        (push != [0.0; 3] && push.iter().all(|part| part.is_finite())).then_some(push)
    }

    /// `C83830`: limit added speed along the force's direction. With an
    /// existing velocity the allowance cannot be negative; at rest it is min.
    pub fn cap(push: [f64; 3], velocity: [f64; 3], cap: f64) -> [f64; 3] {
        let length = push.iter().map(|part| part * part).sum::<f64>().sqrt();
        if length == 0.0 {
            return push;
        }
        let direction = push.map(|part| part / length);
        let along = direction
            .iter()
            .zip(velocity)
            .map(|(a, b)| a * b)
            .sum::<f64>();
        let allowed = if velocity == [0.0; 3] {
            length.min(cap)
        } else {
            length.min(cap - along).max(0.0)
        };
        direction.map(|part| part * allowed)
    }
}

fn ring_scale_or_one(rings: &[(f64, f64)], distance: f64) -> f64 {
    if rings.is_empty() {
        1.0
    } else {
        ring_scale(rings, distance)
    }
}

/// Below this a speed pushes nothing (the client's push needs
/// `|m_E33EFEE1|` or `|m_10399AE7|` above it, `0x7FF789C7B439`;
/// `m_583C208B` alone never pushes).
const PUSH_GATE: f64 = 0.004;

impl Knockback {
    /// The push on a body `distance` from the origin along the unit `line`
    /// (origin to body), times `scale` (the explosion's knockback scale; 1
    /// for a graph's ModifyHealth), as the client's `0x7FF789C7B3C0`:
    /// away × ring along the line's ground part, `line.y` × `m_10399AE7` ×
    /// ring upward, both times `scale`, then upward at least `m_583C208B`
    /// (`fmaxf`, unscaled) where the upward ring scale is above 0. Rings
    /// are taken between as an explosion's damage (the client's
    /// interpolation); none past the last ring.
    pub fn push(&self, line: [f64; 3], distance: f64, scale: f64) -> Option<[f64; 3]> {
        let away = self.away * ring_scale_or_one(&self.away_rings, distance) * scale;
        let rise = ring_scale_or_one(&self.upward_rings, distance);
        let flat = line[0].hypot(line[2]);
        let [x, z] = if flat > 0.0 {
            [line[0] / flat, line[2] / flat]
        } else {
            [0.0, 0.0]
        };
        let mut upward = line[1] * rise * self.upward * scale;
        if rise > 0.0 {
            upward = upward.max(self.lift);
        }
        let push = [away * x, upward, away * z];
        (push != [0.0; 3]).then_some(push)
    }

    /// The push of a ModifyHealth `modify` with knockback rings: none
    /// without rings, when a speed isn't finite, or when neither
    /// `m_E33EFEE1` nor `m_10399AE7` reaches [`PUSH_GATE`] (Sigma's `187F`
    /// pull, −0.75 away, pushes). A ring's absent scale is 1 (assumption).
    pub(crate) fn from_authored(
        modify: &Json,
        evaluate: &mut impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        let away = authored_number(modify.get("m_E33EFEE1"), 0.0, evaluate)?;
        let upward = authored_number(modify.get("m_10399AE7"), 0.0, evaluate)?;
        let lift = authored_number(modify.get("m_583C208B"), 0.0, evaluate)?;
        if ![away, upward, lift].iter().all(|speed| speed.is_finite())
            || (away.abs() <= PUSH_GATE && upward.abs() <= PUSH_GATE)
        {
            return Ok(None);
        }
        let rows = modify.get("m_knockbackRings");
        let away_rings = authored_rings(rows, "m_579D7CFF", 1.0, evaluate)?;
        let upward_rings = authored_rings(rows, "m_10399AE7", 1.0, evaluate)?;
        Ok((!away_rings.is_empty()).then_some(Self {
            away,
            upward,
            lift,
            away_rings,
            upward_rings,
        }))
    }
}

impl ProjectileBallistics {
    pub fn from_authored(
        node: &Node,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        Self::from_fields(&node.fields, &mut evaluate)
    }

    fn from_fields(
        fields: &Json,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        let field = |path| field_at(fields, path);
        let speed = authored_number(field("m_projectileSpeed"), 0.0, &mut evaluate)?;
        if !speed.is_finite() || speed <= 0.0 {
            return Ok(None);
        }
        let mut lifetime = authored_number(
            field("m_projectileLifetime"),
            DEFAULT_LIFETIME,
            &mut evaluate,
        )?;
        if lifetime == 0.0 {
            lifetime = DEFAULT_LIFETIME;
        }
        let range = authored_number(field("m_FEC435C6"), 0.0, &mut evaluate)?;
        if !lifetime.is_finite() || lifetime <= 0.0 || !range.is_finite() || range < 0.0 {
            return Ok(None);
        }
        let range = (range > 0.0).then_some(range);
        let definition = match field("m_projectileEntity.m_entityDef") {
            Some(config) => match evaluate(config)? {
                Value::Asset(definition) => Some(definition),
                _ => None,
            },
            None => None,
        };
        let direct = HitDefinition::from_authored(
            field("m_6396149F").unwrap_or(&Json::Null),
            &mut evaluate,
        )?;
        let actor_radii =
            ActorRadii::from_authored(field("m_6396149F").unwrap_or(&Json::Null), &mut evaluate)?;
        let simple_contact = ["m_E365DB20", "m_55E8761C", "m_49CBA3BC"]
            .into_iter()
            .all(|name| field(name).is_none_or(Json::is_null))
            && field("m_projectileMotions").is_none_or(|motions| {
                motions.is_null() || motions.as_array().is_some_and(Vec::is_empty)
            });
        let body_continuations = if simple_contact {
            authored_number(field("m_6396149F.m_B4454CD7"), 0.0, &mut evaluate)?.max(0.0) as u32
        } else {
            0
        };
        let map_radius =
            contact_map_radius(field("m_6396149F").unwrap_or(&Json::Null), &mut evaluate)?;
        let config = field("m_D2D11CE9").unwrap_or(&Json::Null);
        let blast = if let Some(mut hit) = HitDefinition::from_config(config, &mut evaluate, false)?
        {
            if hit.filter.is_some() {
                hit.filter = Some(HitFilterPath::Blast);
            }
            let rings = authored_rings(config.get("m_0D30E40C"), "m_B399CACB", 0.0, &mut evaluate)?;
            let self_damage = authored_number(config.get("m_8A3E3883"), 0.0, &mut evaluate)?;
            let self_knockback = if flag(config.get("m_49F60FB8")) {
                authored_number(config.get("m_2FE97560"), 0.0, &mut evaluate)?
            } else {
                0.0
            };
            let sight = (!flag(config.get("m_2A970629"))).then(|| {
                profile_reference(config.get("m_8DA39175"), &mut evaluate)
                    .unwrap_or(BLAST_SIGHT_PROFILE)
            });
            let aura = hit.aura;
            Some(Blast {
                hit,
                on_expiry: authored_number(config.get("m_EEB99E41"), 0.0, &mut evaluate)? != 0.0,
                rings,
                self_damage: if self_damage.is_finite() {
                    self_damage.max(0.0)
                } else {
                    0.0
                },
                knockback: Knockback::from_authored(&config["m_modifyHealth"], &mut evaluate)?,
                aura,
                sight,
                self_knockback: if self_knockback.is_finite() {
                    self_knockback.max(0.0)
                } else {
                    0.0
                },
            })
        } else {
            None
        };
        // Beyond Python, which flew every projectile straight and ended it
        // where it hit (ow174/game/combat.py `_fly`): the volley's arc and
        // whether it sticks.
        let mut gravity = 0.0;
        let mut unmodelled = Vec::new();
        if let Some(motions) = field("m_projectileMotions").and_then(Json::as_array) {
            for motion in motions.iter().filter(|motion| motion.is_object()) {
                match motion.get("$").and_then(Json::as_str) {
                    Some(GRAVITY_MOTION) => {
                        let pull = authored_number(motion.get("m_599AB8D7"), 0.0, &mut evaluate)?;
                        if authored_number(motion.get("m_D0C4CF49"), 0.0, &mut evaluate)? == 0.0 {
                            gravity += pull;
                        }
                    }
                    class => unmodelled.push(class.unwrap_or("?").to_owned()),
                }
            }
        }
        if !gravity.is_finite() {
            return Ok(None);
        }
        let stick = Stick::from_authored(fields, &mut evaluate, &mut unmodelled)?;
        let bounce = Bounce::from_authored(fields, &mut evaluate, &mut unmodelled)?;
        let landing = if let Some(config) = field("m_8236947A").filter(|config| config.is_object())
        {
            Some(Landing {
                surfaces: [
                    flag(config.get("m_C5B4A50A")),
                    flag(config.get("m_C29C25F2")),
                    flag(config.get("m_8E31802B")),
                ],
                speed: authored_number(config.get("m_B3F821A8"), 0.0, &mut evaluate)?,
                lifetime: authored_number(config.get("m_9655ED90"), 0.0, &mut evaluate)?,
                minimum_age: authored_number(config.get("m_BECDD49B"), 0.0, &mut evaluate)?,
            })
        } else {
            None
        };
        Ok(Some(Self {
            speed,
            lifetime,
            range,
            definition,
            direct,
            blast,
            actor_radii,
            body_continuations,
            map_radius,
            gravity,
            stick,
            bounce,
            landing,
            unmodelled,
            ray_profile: Some(
                profile_reference(field("m_C1903771"), &mut evaluate)
                    .unwrap_or(DEFAULT_PROJECTILE_PROFILE),
            ),
        }))
    }

    /// Lifetime bound, including a hold that pauses the original clock.
    pub fn bound(&self) -> f64 {
        self.lifetime
            + self
                .stick
                .filter(|stick| stick.pause_lifetime)
                .map_or(0.0, |stick| stick.hold.max(0.0))
    }
}

/// A u8 flag of an authored block (`STU_4AA6CA44.m_49F60FB8`): set when 1
/// (a bool in hand-written data).
fn flag(value: Option<&Json>) -> bool {
    value.is_some_and(|value| value.as_u64().is_some_and(|value| value != 0) || value == true)
}

/// The lift a volley's launch adds to each shot's direction: `m_22CE7F30`
/// of its launch (`m_5EC1EB38`, on the base `STUStatescriptWeaponVolleyLaunch`,
/// so every launch class has it), 0 when unset. The projectile setup
/// `0x7FF789C97AF0` evaluates it into the launch's `+0x8`; the client's
/// shot direction (`0x7FF789C6EBA0`, every projectile's and pellet's) adds
/// it to the direction's up part after the launch's spread and rings, then
/// normalizes: 0.05 on Cassidy's `01E9`, 0.1 on `025F`, `064A`, `09BA`,
/// `1BBB`, 0.07 on Ashe's `14FD`, 0.015 on Torbjörn's `1683`, a variable
/// on Junkrat's grenades (`022B`) and Concussion Mine (`096A`), Zarya's
/// (`0241`), Baptiste's `1932` and Tracer's Pulse Bomb (`0034`); none on
/// the Training Bots' rockets (`0BA3`).
pub fn launch_lift(
    node: &Node,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<f64, EvalError> {
    let lift = authored_number(node.field("m_5EC1EB38.m_22CE7F30"), 0.0, &mut evaluate)?;
    Ok(if lift.is_finite() { lift } else { 0.0 })
}

impl ProjectileBallistics {
    /// Whether it does damage where it hits or explodes (combat.py `_shoot`:
    /// `damaging`).
    pub fn damaging(&self) -> bool {
        self.direct
            .as_ref()
            .is_some_and(|hit| hit.amount > 0.0 || hit.aura.is_some())
            || self
                .blast
                .as_ref()
                .is_some_and(|blast| blast.hit.amount > 0.0 || blast.aura.is_some())
    }
}

/// The derived tunables file, in the runtime `data` folder: every tunable
/// value (type `130`, `STU_A0E5F3ED`) in the install, its `m_3E5360A1` by
/// GUID (the `lucy-assets` derivation `game_tunables`).
pub const TUNABLES_FILE: &str = "game_tunables_174.json";

/// The tunable values the graphs read through `STU_082FA44E`, by tunable
/// GUID. One read decides play: Tracer's Pulse Bomb damage, graph `0034`
/// node 51, sets variable `01DC` to 450 in the modes whose mode variable
/// `3460` is set, else to tunable `0130:015D`, 350.
#[derive(Debug, Default)]
pub struct Tunables {
    values: HashMap<u64, f64>,
}

#[derive(Deserialize)]
struct RawTunables {
    tunables: HashMap<String, f64>,
}

impl Tunables {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let data = fs::read(path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        Self::from_json(&data)
    }

    pub fn from_json(data: &[u8]) -> io::Result<Self> {
        let invalid = |error: String| io::Error::new(io::ErrorKind::InvalidData, error);
        let raw: RawTunables =
            serde_json::from_slice(data).map_err(|error| invalid(error.to_string()))?;
        let values = raw
            .tunables
            .into_iter()
            .map(|(guid, value)| {
                asset_guid(&Json::String(guid.clone()))
                    .map(|guid| (guid, value))
                    .ok_or_else(|| invalid(format!("invalid tunable GUID {guid:?}")))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self { values })
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// `STU_082FA44E` (a float config): the authored value of its tunable
    /// (`m_DBF61E9A`); none for a tunable the install lacks. Its entity
    /// operand (`m_entity`) could scale the value by something of that
    /// entity's; no asset says how, so it is left out (assumption).
    pub fn value(&self, config: &Json) -> Option<f64> {
        let guid = config
            .get("m_DBF61E9A")?
            .get("m_DBF61E9A")
            .and_then(asset_guid)?;
        self.values.get(&guid).copied()
    }
}

impl Blast {
    pub fn multiplier(&self, distance: f64) -> f64 {
        ring_scale(&self.rings, distance)
    }
}

/// A ring's scale at `distance`: the first ring's within its radius, then
/// straight between each ring and the next, none past the last.
pub(crate) fn ring_scale(rings: &[(f64, f64)], distance: f64) -> f64 {
    let Some(&(mut previous, mut scalar)) = rings.first() else {
        return 0.0;
    };
    if distance <= previous {
        return scalar;
    }
    for &(radius, next) in &rings[1..] {
        if distance <= radius {
            let share = (distance - previous) / (radius - previous).max(RING_EPSILON);
            return scalar + (next - scalar) * share;
        }
        previous = radius;
        scalar = next;
    }
    0.0
}

/// Ring rows: each one's `m_radius` and its `scale` field (absent:
/// `default`), the finite ones, by radius.
pub(crate) fn authored_rings(
    rows: Option<&Json>,
    scale: &str,
    default: f64,
    evaluate: &mut impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Vec<(f64, f64)>, EvalError> {
    let mut rings = Vec::new();
    for row in rows
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row.is_object())
    {
        let radius = authored_number(row.get("m_radius"), 0.0, evaluate)?;
        let scalar = authored_number(row.get(scale), default, evaluate)?;
        if radius.is_finite() && scalar.is_finite() {
            rings.push((radius, scalar));
        }
    }
    rings.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    Ok(rings)
}

/// The client's degrees to radians (`0x7FF78B51FC98`), float32.
pub const RADIANS_PER_DEGREE: f32 = 0.017_453_292;

/// The launch class whose `m_0D30E40C` rows lay a shot's projectiles out
/// in rings (`STU_B101467F`: `m_6425FFB9` the ring's share of the spread,
/// `m_B19BD35D` its pellets).
const RING_LAUNCH: &str = "STU_613BDDB0";
/// The most pellets the server flies for one shot (upstream's limit of
/// its collision work, `projectiles.py` `MAX_PELLETS`).
const MAX_PELLETS: f64 = 64.0;
/// The launch class whose spread grows with the shots (`m_AC20B1C1` the
/// ramp; `m_7F0FED02` and `m_429A6C85` the cone in degrees at no and full
/// spread).
const SPREAD_LAUNCH: &str = "STU_239B571E";

/// A ring launch (`STU_613BDDB0`) as the client's projectile setup
/// `0x7FF789C97AF0` evaluates it into the launch runtime
/// (`@0x7ff789c98713`..`@0x7ff789c988bd`, `@0x7ff789c98a7a`); its layout
/// is `weapon_spread::ring_directions` (`0x7FF789C90310`).
#[derive(Clone, Debug, PartialEq)]
pub struct PelletRings {
    /// `m_spread`, degrees (runtime `+0x28`).
    pub spread: f32,
    /// `m_92308789`, degrees (`+0x2C`): each pellet's random turn, at most
    /// this much, toward and across its ring; the rings shrink by it.
    pub jitter: f32,
    /// `m_391F15AF` in radians in [0, 2π) (`+0x30`): the turn of every
    /// ring's first pellet around the aim; none (the client's −1) when
    /// unset: drawn per shot.
    pub roll: Option<f32>,
    /// The rows `m_0D30E40C` in authored order (`+0x38`): each ring's share
    /// of the spread (`m_6425FFB9`) and its pellets (`m_B19BD35D`).
    pub rows: Vec<(f32, i32)>,
    /// The launch's own `m_6425FFB9` (`+0xC`, default 1): below 1 the
    /// layout's vertical part shrinks by it, above 1 its horizontal part.
    pub aspect: f32,
}

/// The pellet rings of a volley that fires several projectiles a shot
/// (`m_numProjectilesPerShot` 2 to 64; upstream 7cb4018 laid out rings for
/// such volleys alone, a launch of one projectile stays along its aim
/// here): Doomfist's Hand Cannon (`0D0A` st2), Reaper's Hellfire Shotguns
/// (`0019`), Roadhog's Scrap Gun (`01C6` st9, st14), Ashe's Coach Gun
/// (`1513`), Wrecking Ball's Minefield (`1517`), Torbjörn's secondary
/// (`1683`), Echo's Tri-Shot (`19E5`). None for another launch. Values
/// as the client reads them: an unset float is 0, an unset roll none, an
/// unset aspect 1.
pub fn pellet_rings(
    node: &Node,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<PelletRings>, EvalError> {
    pellet_rings_fields(&node.fields, &mut evaluate)
}

fn pellet_rings_fields(
    node: &Json,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<PelletRings>, EvalError> {
    let launch = match node.get("m_5EC1EB38") {
        Some(launch) if launch.get("$").and_then(Json::as_str) == Some(RING_LAUNCH) => launch,
        _ => return Ok(None),
    };
    let count = authored_number(node.get("m_numProjectilesPerShot"), 1.0, &mut evaluate)?;
    if !(2.0..=MAX_PELLETS).contains(&count) {
        return Ok(None);
    }
    let spread = authored_number(launch.get("m_spread"), 0.0, &mut evaluate)? as f32;
    let jitter = authored_number(launch.get("m_92308789"), 0.0, &mut evaluate)? as f32;
    let roll = match launch.get("m_391F15AF").filter(|roll| !roll.is_null()) {
        Some(roll) => {
            // `@0x7ff789c9877b`..`@0x7ff789c987b4`: wrapped into [0, 2π).
            let roll = authored_number(Some(roll), 0.0, &mut evaluate)? as f32 * RADIANS_PER_DEGREE;
            Some(if roll < 0.0 {
                roll - (roll * 0.159_154_94) as i32 as f32 * std::f32::consts::TAU
                    + std::f32::consts::TAU
            } else {
                roll
            })
        }
        None => None,
    };
    let mut rows = Vec::new();
    for row in launch
        .get("m_0D30E40C")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        let share = authored_number(row.get("m_6425FFB9"), 0.0, &mut evaluate)? as f32;
        let pellets = authored_number(row.get("m_B19BD35D"), 0.0, &mut evaluate)? as i32;
        rows.push((share, pellets));
    }
    let aspect = authored_number(launch.get("m_6425FFB9"), 1.0, &mut evaluate)? as f32;
    Ok(Some(PelletRings {
        spread,
        jitter,
        roll,
        rows,
        aspect,
    }))
}

/// The launch class that lays a shot's projectiles out in a fan
/// (`m_spread` the fan's width, `m_A2A9890A` its turn about the aim, both
/// in degrees): Genji's Fan of Blades (`0304` st11, 3 a shot), the only
/// one in 1.74.
const FAN_LAUNCH: &str = "STU_1145C42E";

/// A fan launch's layout, in radians as float32: its width, the cone the
/// client gives the shot direction (`0x7FF789C6EAA0`: the launch runtime's
/// slot `+0x20`, `m_spread` for a fan, × π/180), and its turn about the
/// aim (`m_A2A9890A` × π/180, the runtime's `+0x2C`; the projectile setup
/// `0x7FF789C97AF0` evaluates both, `@0x7ff789c98947`, `@0x7ff789c98978`).
/// None for another launch. The layout itself:
/// `weapon_spread::fan_directions`.
pub fn pellet_fan(
    node: &Node,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<(f32, f32)>, EvalError> {
    pellet_fan_fields(&node.fields, &mut evaluate)
}

fn pellet_fan_fields(
    node: &Json,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<(f32, f32)>, EvalError> {
    let launch = match node.get("m_5EC1EB38") {
        Some(launch) if launch.get("$").and_then(Json::as_str) == Some(FAN_LAUNCH) => launch,
        _ => return Ok(None),
    };
    let width = authored_number(launch.get("m_spread"), 0.0, &mut evaluate)? as f32;
    let turn = authored_number(launch.get("m_A2A9890A"), 0.0, &mut evaluate)? as f32;
    Ok(Some((
        width * RADIANS_PER_DEGREE,
        turn * RADIANS_PER_DEGREE,
    )))
}

/// The cone of a growing spread at `normalized` (0 to 1): `m_7F0FED02`
/// degrees plus `normalized` of the way to `m_429A6C85`, in radians, at
/// float32 steps. None when the launch isn't `STU_239B571E`. Ported from
/// leafall903/ORPHEUS (MIT) `mccree.py` `fan_direction`, commit c239a84.
/// A launch's `m_23C72C36` replaces the shots' `normalized`
/// (0x7FF789C6FF60): 0.075 on the only two that have one, Bastion's Recon
/// rifle (`012E`, 0.09° of its 1.2°) and Soldier: 76's (`0254`, whose cone
/// is 0).
pub fn spread_cone(
    node: &Node,
    normalized: f64,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<f32>, EvalError> {
    let launch = match node.field("m_5EC1EB38") {
        Some(launch) if launch.get("$").and_then(Json::as_str) == Some(SPREAD_LAUNCH) => launch,
        _ => return Ok(None),
    };
    let normalized = authored_number(launch.get("m_23C72C36"), normalized, &mut evaluate)?;
    let low = authored_number(launch.get("m_7F0FED02"), 0.0, &mut evaluate)?;
    let high = authored_number(launch.get("m_429A6C85"), 0.0, &mut evaluate)?;
    let degrees = (f64::from((high - low) as f32) * normalized) as f32 + low as f32;
    Ok(Some(degrees * (std::f64::consts::PI / 180.0) as f32))
}

/// The direction a volley's shots leave in, in place of the aim, when its
/// launch (`m_5EC1EB38`) sets one in `m_E2FD6F04`, normalized. A zero
/// vector (or none) keeps the aim: Soldier: 76's rifle aims at its Tactical
/// Visor's target's hardpoint `0DC.0001` from his eye while the visor has
/// one (`0254` st10: `count(#2337e) > 0 ? norm(STU_FC99C77E(#2337e[0]) -
/// STU_21A13145(owner())) : (0, 0, 0)`). Others: the Biotic Field
/// canister's throw ahead and 5 m down (`0257` rid4), straight down or up
/// (`022A`, `1517`), a random spread (`0044`).
pub fn launch_direction(
    node: &Node,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<[f64; 3]>, EvalError> {
    let Some(direction) = node
        .field("m_5EC1EB38")
        .and_then(|launch| launch.get("m_E2FD6F04"))
        .filter(|direction| !direction.is_null())
    else {
        return Ok(None);
    };
    let Value::Vector(direction) = evaluate(direction)? else {
        return Ok(None);
    };
    let length = direction.iter().map(|part| part * part).sum::<f64>().sqrt();
    Ok((length > 1e-6 && length.is_finite()).then(|| direction.map(|part| part / length)))
}

pub fn authored_number(
    config: Option<&Json>,
    default: f64,
    evaluate: &mut impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<f64, EvalError> {
    let Some(config) = config.filter(|value| !value.is_null()) else {
        return Ok(default);
    };
    let value = evaluate(config)?;
    Ok(if value == Value::Null {
        default
    } else {
        to_float(&value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::{Context, EmptyContext, evaluate};
    use serde_json::json;

    #[test]
    fn impact_spawn_keeps_its_graph_overrides_and_every_other_option() {
        let source = Site {
            entity: 0xa000_0101,
            instance: 3,
            graph: 0x09ba,
            node: Some(7),
        };
        let config = json!({
            "$":"STU_78BF9026",
            "m_entityDefinition":{"$":"STU_8556841E","m_entityDef":"0x040000000000103A"},
            "m_410BF8BD":{"$":"STU_9DB46B98","m_6525E98B":{
                "m_graph":"0x05800000000009BB",
                "m_1EB5A024":[{"m_0D09D2D9":"0x0A40000000000044",
                    "m_value":{"$":"STUConfigVarInt","m_value":321}}]
            }},
            "m_E2990E7C":{"$":"STUConfigVarBool","m_value":false},
            "m_4DCFFC1A":{"$":"STUConfigVarFloat","m_value":0.25}
        });
        let mut context = EmptyContext;
        let captured = ProjectileImpactSpawn::from_authored(&config, source, |field| {
            evaluate(field, &mut context)
        })
        .unwrap()
        .unwrap();
        assert_eq!(captured.source, source);
        assert_eq!(captured.definition, 0x0400_0000_0000_103a);
        assert_eq!(captured.graph, Some(0x09bb));
        assert_eq!(
            captured.variables,
            Variables::from([(0x44, Value::Integer(321))])
        );
        assert_eq!(captured.native_fields.len(), 20);
        assert_eq!(captured.native_fields[&0xe299_0e7c], Value::Bool(false));
        assert_eq!(captured.native_fields[&0x4dcf_fc1a], Value::Float(0.25));
        assert_eq!(captured.native_fields[&0x52fe_7b8e], Value::Null);
    }

    #[test]
    fn impact_spawn_reads_an_empty_graph_as_none_and_refuses_one_that_is_not_a_graph() {
        let source = Site {
            entity: 0xa000_0101,
            instance: 1,
            graph: 0x1761,
            node: Some(21),
        };
        let mut context = EmptyContext;
        assert_eq!(
            ProjectileImpactSpawn::from_authored(&Json::Null, source, |field| evaluate(
                field,
                &mut context
            )),
            Ok(None)
        );
        let empty = json!({"$":"STU_78BF9026",
            "m_entityDefinition":{"$":"STU_8556841E","m_entityDef":"0x04000000000028B7"},
            "m_410BF8BD":{"$":"STU_105E1BCC","m_graph":null}});
        let turret = ProjectileImpactSpawn::from_authored(&empty, source, |field| {
            evaluate(field, &mut context)
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            (turret.definition, turret.graph),
            (0x0400_0000_0000_28b7, None)
        );
        let config = json!({"$":"STU_78BF9026",
            "m_entityDefinition":{"$":"STU_8556841E","m_entityDef":"0x04000000000029A9"},
            "m_410BF8BD":{"$":"STUConfigVarInt","m_value":17}});
        assert_eq!(
            ProjectileImpactSpawn::from_authored(&config, source, |field| evaluate(
                field,
                &mut context
            )),
            Err(EvalError::MalformedConfig("impact spawn graph"))
        );
    }

    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn authored_coach_level_aim_vector_keeps_its_upward_component_and_midrange_lift() {
        struct LevelAim;
        impl Context for LevelAim {
            fn owner(&mut self) -> Value {
                Value::Entity(0xa000_0101)
            }
            fn entity_facing(&mut self, _: u32) -> Option<[i32; 2]> {
                Some([0, 0])
            }
            fn variable(&mut self, variable: crate::expr::Variable) -> Value {
                if variable.id == 17408 {
                    Value::Float(1.0)
                } else {
                    Value::Null
                }
            }
        }
        let graphs = crate::graph::GraphStore::load_runtime(
            lucy_testkit::runtime_dir().join("data"),
            "game_graphs_174.json.gz",
        )
        .unwrap();
        let graph = graphs.graph(0x1513).unwrap();
        // rid42/pos45 derives #9275 before rid38/pos41 fires the volley:
        // clamp(norm(aim + (0,.5,0)), norm(groundFacing + (0,1,0)),
        // yaw90, pitch25) * 20 * rules. At level aim the clamp changes nothing.
        let derive = graph.nodes.iter().find(|node| node.pos == 45).unwrap();
        let Value::Vector(vector) =
            evaluate(derive.field("m_value").unwrap(), &mut LevelAim).unwrap()
        else {
            panic!("Coach Gun #9275 must be a vector");
        };
        assert_eq!(vector[0], 0.0);
        assert!((vector[1] - 8.94427190999916).abs() < 0.00002);
        assert!((vector[2] - 17.88854381999832).abs() < 0.00002);
        let volley = graph.nodes.iter().find(|node| node.pos == 41).unwrap();
        let hit = HitDefinition::from_authored(volley.field("m_6396149F").unwrap(), |config| {
            if config["$"] == "STUConfigVarDynamic" && config["m_identifier"] == 9275 {
                Ok(Value::Vector(vector))
            } else {
                evaluate(config, &mut LevelAim)
            }
        })
        .unwrap()
        .unwrap();
        assert_eq!(hit.amount, 6.0);
        assert_eq!(hit.loadout, Some(0x0b90_0000_0000_020d));
        assert_eq!(
            hit.tags.iter().collect::<Vec<_>>(),
            [
                0x0d80_0000_0000_03bf,
                0x0d80_0000_0000_09a2,
                0x0d80_0000_0000_095e,
                0x0d80_0000_0000_447f,
                0x0d80_0000_0000_4488,
                0x0d80_0000_0000_4d2b,
            ]
        );
        let force = hit.knockback.unwrap();
        assert_eq!(force.vector, Some(vector));
        let near = force.push([1.0, 0.0, 0.0], 0.0).unwrap();
        assert_eq!(near, vector);
        let near = DirectHitForce::cap(near, [0.0; 3], force.speed_cap);
        assert!((near.iter().map(|part| part * part).sum::<f64>().sqrt() - 20.0).abs() < 0.00002);
        let middle = force.push([1.0, 0.0, 0.0], 11.5).unwrap();
        assert_eq!(middle, [0.0, 5.0, vector[2] * 0.5]);
        assert!(
            (middle.iter().map(|part| part * part).sum::<f64>().sqrt() - 10.246950765959598).abs()
                < 0.00002
        );
        assert_eq!(force.push([1.0, 0.0, 0.0], 15.0), None);
    }

    #[test]
    fn direct_hit_vector_keeps_rings_lift_and_native_unset_defaults() {
        let number = |value| json!({"$":"STUConfigVarFloat","m_value":value});
        let config = json!({"m_modifyHealth":{
            "m_amount":number(6.0),
            "m_C0139FA6":{"$":"origin"},
            "m_1376B4DF":{"$":"vector"},
            "m_E33EFEE1":number(20.0),
            "m_583C208B":number(5.0),
            "m_8394CF8C":number(20.0),
            "m_9B350209":{"$":"STUConfigVarBool","m_value":true},
            "m_knockbackRings":[
                {"m_radius":number(8.0),"m_579D7CFF":number(1.0),"m_10399AE7":number(1.0)},
                {"m_radius":number(15.0),"m_579D7CFF":number(0.0),"m_10399AE7":number(0.0)}
            ]
        }});
        let read = |value: &Json| match value["$"].as_str() {
            Some("origin") => Ok(Value::Entity(0xa000_0101)),
            Some("vector") => Ok(Value::Vector([0.0, -2.0, 20.0])),
            _ => evaluate(value, &mut EmptyContext),
        };
        let hit = HitDefinition::from_authored(&config, read)
            .unwrap()
            .unwrap();
        let force = hit.knockback.as_ref().unwrap();
        assert_eq!(hit.amount, 6.0);
        assert_eq!(force.origin, Some(ForceOrigin::Entity(0xa000_0101)));
        assert!(force.flag_9b350209);
        // Explicit vector replaces radial +x, but keeps ring attenuation and lift.
        assert_eq!(force.push([1.0, 0.0, 0.0], 0.0), Some([0.0, 5.0, 20.0]));
        assert_eq!(force.push([1.0, 0.0, 0.0], 11.5), Some([0.0, 5.0, 10.0]));
        assert_eq!(force.push([1.0, 0.0, 0.0], 15.0), None);
        let config = json!({"m_modifyHealth":{
            "m_amount":number(1.0),"m_1376B4DF":{"$":"vector"}
        }});
        let force = HitDefinition::from_authored(&config, read)
            .unwrap()
            .unwrap()
            .knockback
            .unwrap();
        assert_eq!(force.speed_cap, f64::from(f32::MAX));
        assert_eq!(force.radial.as_ref().unwrap().lift, -f64::from(f32::MAX));
        assert_eq!(force.push([1.0, 0.0, 0.0], 200.0), Some([0.0, -2.0, 20.0]));
    }

    #[test]
    fn direct_hit_cap_limits_projection_not_total_existing_speed() {
        let push = [20.0, 0.0, 0.0];
        assert_eq!(DirectHitForce::cap(push, [0.0; 3], 0.0), [0.0; 3]);
        assert_eq!(DirectHitForce::cap(push, [0.0; 3], 14.0), [14.0, 0.0, 0.0]);
        assert_eq!(
            DirectHitForce::cap(push, [8.0, 90.0, 0.0], 14.0),
            [6.0, 0.0, 0.0]
        );
        assert_eq!(DirectHitForce::cap(push, [15.0, 0.0, 0.0], 14.0), [0.0; 3]);
        assert_eq!(DirectHitForce::cap(push, [-8.0, 0.0, 0.0], 14.0), push);
        // The native zero-existing-velocity branch does not clamp negative caps.
        assert_eq!(DirectHitForce::cap(push, [0.0; 3], -2.0), [-2.0, 0.0, 0.0]);
    }

    #[test]
    fn direct_hit_rings_are_not_truncated_at_three() {
        let number = |value| json!({"$":"STUConfigVarFloat","m_value":value});
        let rings: Vec<_> = (1..=5)
            .map(|radius| {
                json!({
                    "m_radius":number(radius as f64),"m_579D7CFF":number(1.0)
                })
            })
            .collect();
        let config = json!({"m_modifyHealth":{
            "m_amount":number(1.0),"m_E33EFEE1":number(12.0),"m_knockbackRings":rings
        }});
        let hit = HitDefinition::from_authored(&config, |value| evaluate(value, &mut EmptyContext))
            .unwrap()
            .unwrap();
        let force = hit.knockback.unwrap();
        assert_eq!(force.radial.as_ref().unwrap().away_rings.len(), 5);
        assert_eq!(force.push([1.0, 0.0, 0.0], 4.5), Some([12.0, 0.0, 0.0]));
        assert_eq!(force.push([1.0, 0.0, 0.0], 5.1), None);
    }

    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn authored_coach_and_whole_hog_keep_force_on_every_pellet() {
        struct ShotContext;
        impl Context for ShotContext {
            fn owner(&mut self) -> Value {
                Value::Entity(0xa000_0101)
            }
            fn variable(&mut self, variable: crate::expr::Variable) -> Value {
                match variable.id {
                    9275 => Value::Vector([20.0, 0.0, 0.0]),
                    17408 | 10619 => Value::Float(1.0),
                    _ => Value::Null,
                }
            }
            fn related_entity(&mut self, _: crate::expr::EntityRelation, _: u32) -> Option<u32> {
                Some(0xa000_0100)
            }
            fn controller_is_ai(&mut self, _: u32) -> Option<bool> {
                Some(false)
            }
        }
        let graphs = crate::graph::GraphStore::load_runtime(
            lucy_testkit::runtime_dir().join("data"),
            "game_graphs_174.json.gz",
        )
        .unwrap();
        for (index, pos, pellets, amount, away, up, lift, cap, rings) in [
            (
                0x1513,
                41,
                15,
                6.0,
                20.0,
                0.0,
                5.0,
                20.0,
                vec![(8.0, 1.0), (15.0, 0.0)],
            ),
            (
                0x01c6,
                33,
                16,
                7.0,
                14.0,
                10.0,
                f64::from(1.8_f32),
                14.0,
                vec![(5.0, 1.0), (20.0, 1.0), (100.0, f64::from(0.1_f32))],
            ),
        ] {
            let graph = graphs.graph(index).unwrap();
            let node = graph.nodes.iter().find(|node| node.pos == pos).unwrap();
            let count = authored_number(node.field("m_numProjectilesPerShot"), 0.0, &mut |value| {
                evaluate(value, &mut ShotContext)
            })
            .unwrap();
            assert_eq!(count, f64::from(pellets));
            let hit = HitDefinition::from_authored(node.field("m_6396149F").unwrap(), |value| {
                evaluate(value, &mut ShotContext)
            })
            .unwrap()
            .unwrap();
            assert_eq!(hit.amount, amount);
            let force = hit.knockback.as_ref().unwrap();
            assert!(force.flag_9b350209);
            assert_eq!(force.origin, Some(ForceOrigin::Entity(0xa000_0101)));
            assert_eq!(force.vector.is_some(), index == 0x1513);
            let radial = force.radial.as_ref().unwrap();
            assert_eq!(
                (radial.away, radial.upward, radial.lift, force.speed_cap),
                (away, up, lift, cap)
            );
            assert_eq!(radial.away_rings, rings);
            let shots = vec![hit.clone(); pellets as usize];
            assert!(
                shots
                    .iter()
                    .all(|pellet| Arc::ptr_eq(pellet.knockback.as_ref().unwrap(), force))
            );
            assert!(
                shots
                    .iter()
                    .all(|pellet| pellet.amount == amount && pellet.tags == hit.tags)
            );
        }
        let graph = graphs.graph(0x01c6).unwrap();
        for pos in [26, 29] {
            let node = graph.nodes.iter().find(|node| node.pos == pos).unwrap();
            let hit = HitDefinition::from_authored(node.field("m_6396149F").unwrap(), |value| {
                evaluate(value, &mut ShotContext)
            })
            .unwrap()
            .unwrap();
            assert!(
                hit.knockback.is_none(),
                "ordinary primary/alt shell at {pos}"
            );
        }
    }

    #[test]
    fn expiry_volley_captures_the_nested_shot_config() {
        let float = |value| json!({"$":"STUConfigVarFloat", "m_value":value});
        let fields = json!({
            "m_747ECB51": {
                "$":"STU_DB5FDC79",
                "m_756187FA":{"$":"STUConfigVarBool","m_value":true},
                "m_0E10C877":float(180.0), "m_774BACB7":float(180.0),
                "m_volley": {
                    "m_projectileEntity":{"m_entityDef":{
                        "$":"STU_8556841E","m_entityDef":"0x040000000000029A"
                    }},
                    "m_projectileSpeed":float(80.0), "m_projectileLifetime":float(5.0),
                    "m_FEC435C6":float(100.0),
                    "m_numProjectilesPerShot":{"$":"STUConfigVarInt","m_value":25},
                    "m_6396149F":{
                        "m_EAD7F104":float(15.0), "m_157E5BC5":float(30.0),
                        "m_72A81154":float(0.3),
                        "m_modifyHealth":{
                            "m_amount":{"$":"STUConfigVarDynamic","m_identifier":476},
                            "m_loadout":{"$":"STUConfigVarLoadout","m_loadout":"0x0B9000000000007B"},
                            "m_148F3152":[
                                {"m_EE3055BD":{"$":"STUConfigVarIdentifier","m_identifier":"0x0D800000000009A2"}},
                                {"m_EE3055BD":{"$":"STUConfigVarIdentifier","m_identifier":"0x0D80000000002D57"}}
                            ]
                        }
                    },
                    "m_5EC1EB38":{
                        "$":"STU_613BDDB0", "m_spread":float(5.0),
                        "m_92308789":float(0.6), "m_391F15AF":float(0.0),
                        "m_0D30E40C":[
                            {"m_6425FFB9":float(0.0),"m_B19BD35D":float(1.0)},
                            {"m_6425FFB9":float(0.3),"m_B19BD35D":float(5.0)},
                            {"m_6425FFB9":float(0.6),"m_B19BD35D":float(10.0)},
                            {"m_6425FFB9":float(1.0),"m_B19BD35D":float(9.0)}
                        ]
                    }
                }
            }
        });
        let read = |config: &Json| {
            if config.get("m_identifier").and_then(Json::as_u64) == Some(476) {
                Ok(Value::Float(6.6))
            } else {
                evaluate(config, &mut EmptyContext)
            }
        };
        let burst = ExpiryVolley::from_authored(&volley(fields.clone()), read)
            .unwrap()
            .unwrap();
        assert_eq!(burst.count, 25);
        assert_eq!(
            (burst.ballistics.speed, burst.ballistics.lifetime),
            (80.0, 5.0)
        );
        assert_eq!(burst.ballistics.definition, Some(0x0400_0000_0000_029a));
        let direct = burst.ballistics.direct.as_ref().unwrap();
        assert_eq!(direct.amount, 6.6);
        assert_eq!(
            direct.falloff,
            Some(DamageFalloff {
                start: 15.0,
                end: 30.0,
                // STUConfigVarFloat evaluates through IEEE-754 f32.
                floor: f64::from(0.3_f32)
            })
        );
        assert_eq!(direct.loadout, Some(0x0b90_0000_0000_007b));
        assert_eq!(direct.critical, 2.0);
        assert_eq!(
            direct.tags.iter().collect::<Vec<_>>(),
            [0x0d80_0000_0000_09a2, 0x0d80_0000_0000_2d57]
        );
        assert_eq!(burst.ballistics.range, Some(100.0));
        assert_eq!(burst.aim, [[180.0, 180.0], [0.0; 2], [0.0; 2], [0.0; 2]]);
        assert_eq!(burst.inherit_velocity, [0.0; 2]);
        assert_eq!((burst.cone, burst.lift), (0.0, 0.0));
        let rings = burst.rings.as_ref().unwrap();
        assert_eq!(rings.rows, [(0.0, 1), (0.3, 5), (0.6, 10), (1.0, 9)]);
        assert_eq!(
            (rings.spread, rings.jitter, rings.roll),
            (5.0, 0.6, Some(0.0))
        );
        let mut disabled = fields;
        disabled["m_747ECB51"]["m_756187FA"] = float(0.0);
        assert!(
            ExpiryVolley::from_authored(&volley(disabled), read)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn evaluates_authored_hit_config_with_the_shared_expression_engine() {
        let int = |value| json!({"$": "STUConfigVarInt", "m_value": value});
        let config = json!({
            "m_modifyHealth": {
                "m_amount": int(20),
                "m_loadout": {"$": "STUConfigVarLoadout", "m_loadout": "0x0B9000000000008D"},
                "m_148F3152": [
                    {"$": "STUStatescriptModifyHealthTag", "m_EE3055BD":
                        {"$": "STUConfigVarIdentifier", "m_identifier": "0x0D800000000003BF"}},
                    {"$": "STUStatescriptModifyHealthTag", "m_EE3055BD": int(7)},
                    {"$": "STUStatescriptModifyHealthTag", "m_EE3055BD":
                        {"$": "STUConfigVarIdentifier", "m_identifier": "0x0D800000000009A2"}}
                ]
            },
            // Soldier: 76's rifle (`0254` st10) authors these two.
            "m_1DB42474": {"$": "STUConfigVarFloat", "m_value": 10.0},
            "m_66D29548": int(2),
            "m_EAD7F104": int(30),
            "m_157E5BC5": int(50),
            "m_72A81154": {"$": "STUConfigVarFloat", "m_value": 0.3},
            "m_A872C70E": int(2)
        });
        let hit = HitDefinition::from_authored(&config, |value| evaluate(value, &mut EmptyContext))
            .unwrap()
            .unwrap();
        assert_eq!(hit.amount, 20.0);
        let physical = PhysicalImpact {
            magnitude: 10.0,
            severity: 2,
        };
        assert_eq!(hit.physical, physical);
        assert_eq!(hit.loadout, Some(0x0b90_0000_0000_008d));
        assert_eq!(hit.critical, 2.0);
        assert_eq!(hit.damage_at(10.0, false), 20.0);
        assert!((hit.damage_at(40.0, false) - 13.0).abs() < 1e-6);
        assert!((hit.damage_at(60.0, true) - 12.0).abs() < 1e-6);
        // The identifiers in order; a tag that isn't one is left out.
        assert_eq!(
            hit.tags.iter().collect::<Vec<_>>(),
            [0x0d80_0000_0000_03bf, 0x0d80_0000_0000_09a2]
        );
        let defaults = HitDefinition::from_authored(&json!({}), |_| panic!("no fields"))
            .unwrap()
            .unwrap();
        assert_eq!(defaults.physical, PhysicalImpact::NONE);
        assert_eq!(
            (
                defaults.amount,
                defaults.loadout,
                defaults.critical,
                defaults.falloff,
                defaults.tags
            ),
            (0.0, None, DEFAULT_CRITICAL, None, DamageTags::default())
        );
        // A hit that can't score a headshot says 1; the scale above 0 (the
        // scoped Widow's Kiss) multiplies the multiplier, named or not.
        let critical = |config| {
            HitDefinition::from_authored(&config, |value| evaluate(value, &mut EmptyContext))
                .unwrap()
                .unwrap()
                .critical
        };
        let scale = |value| json!({"$": "STUConfigVarFloat", "m_value": value});
        assert_eq!(
            critical(json!({"m_A872C70E": int(1), "m_BC54C84B": scale(0.0)})),
            1.0
        );
        assert_eq!(critical(json!({"m_BC54C84B": scale(1.25)})), 2.5);
    }

    #[test]
    fn health_only_hits_preserve_operation_null_filter_and_direct_aura() {
        let config = json!({"m_50C84E9E":1,"m_DBAC4DDB":null,"m_modifyHealth":{
            "m_amount":{"$":"STUConfigVarFloat","m_value":3.5},"m_93CDFD2F":0,
            "m_277A4ECA":{"$":"STU_0E766B33","m_A76A8CF6":"0x04A00000000002C8"}}});
        let hit = HitDefinition::from_authored(&config, |value| evaluate(value, &mut EmptyContext))
            .unwrap()
            .unwrap();
        assert!(hit.allies);
        assert!(!hit.damage);
        assert_eq!(hit.filter, None);
        assert_eq!(hit.aura, Some(0x04a0_0000_0000_02c8));
        assert_eq!(hit.ally_heal(), 3.5);
        assert_eq!(hit.damage_at(0.0, false), 0.0);
        assert_eq!(hit.damage_at(100.0, true), 0.0);
        assert!(hit.admits_relation(false));
        assert!(!hit.admits_relation(true));
        let mut filtered = config;
        filtered["m_DBAC4DDB"] = json!({"$":"STUConfigVarFilter","m_condition":{
            "$":"STU_AC829876"}});
        let hit =
            HitDefinition::from_authored(&filtered, |value| evaluate(value, &mut EmptyContext))
                .unwrap()
                .unwrap();
        // Parsing records a location, never probes an imaginary ally or
        // attempts to evaluate this deliberately incomplete native predicate.
        assert_eq!(hit.filter, Some(HitFilterPath::Direct));
    }

    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn support_weapon_hits_retain_native_operation_and_filter() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            crate::graph::GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap();
        for (graph, state, amount, damage, filtered, aura) in [
            (0x0f76, 6, 3.5, false, false, Some(0x04a0_0000_0000_02c8)),
            (0x1932, 26, 20.0, false, true, None),
            (0x0b94, 5, 70.0, true, true, Some(0x04a0_0000_0000_0266)),
        ] {
            let node = graphs.graph(graph).unwrap().state(state).unwrap();
            let config = node.field("m_6396149F").unwrap();
            let hit = HitDefinition::from_authored(config, |value| {
                if value.get("$").and_then(Json::as_str) == Some("STUConfigVarDynamic") {
                    Ok(Value::Float(amount))
                } else {
                    evaluate(value, &mut EmptyContext)
                }
            })
            .unwrap()
            .unwrap();
            assert_eq!(
                (
                    hit.amount,
                    hit.damage,
                    hit.allies,
                    hit.filter.is_some(),
                    hit.aura
                ),
                (amount, damage, true, filtered, aura),
                "graph {graph:04X}"
            );
        }
    }

    /// Preserve the whole-catalog survey: capability and operation are
    /// authored metadata; predicates stay attached to the original volley.
    /// Dynamic amounts read as zero here and are checked above in context.
    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn ally_capable_volley_survey_preserves_authored_target_predicates() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            crate::graph::GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap();
        let mut striking = Vec::new();
        for index in graphs.graph_indexes() {
            let graph = graphs.graph(index).unwrap();
            for node in &graph.nodes {
                for field in ["m_6396149F", "m_D2D11CE9"] {
                    let Some(config) = node.field(field) else {
                        continue;
                    };
                    let Ok(Some(hit)) = HitDefinition::from_authored(config, |value| {
                        evaluate(value, &mut EmptyContext)
                    }) else {
                        continue;
                    };
                    if hit.allies {
                        striking.push((
                            index,
                            node.pos,
                            field,
                            hit.damage,
                            hit.filter,
                            hit.ally_heal(),
                        ));
                    }
                }
            }
        }
        striking.sort_by_key(|&(index, pos, ..)| (index, pos));
        assert_eq!(
            striking,
            [
                (
                    0x0b94,
                    7,
                    "m_6396149F",
                    true,
                    Some(HitFilterPath::Direct),
                    70.0
                ),
                (
                    0x0b94,
                    88,
                    "m_6396149F",
                    true,
                    Some(HitFilterPath::Direct),
                    70.0
                ),
                (
                    0x0b97,
                    1,
                    "m_6396149F",
                    true,
                    Some(HitFilterPath::Direct),
                    0.0
                ),
                (0x0b9e, 4, "m_6396149F", true, None, 0.0),
                (0x0f76, 19, "m_6396149F", false, None, 0.0),
                (0x10e4, 20, "m_6396149F", true, None, 0.0),
                (0x10e4, 21, "m_6396149F", true, None, 100.0),
                (
                    0x1932,
                    58,
                    "m_6396149F",
                    false,
                    Some(HitFilterPath::Direct),
                    0.0
                ),
            ]
        );
    }

    /// The direct hits' critical multipliers in the install, by graph and
    /// node: Cassidy's Peacekeeper (`01D2` node 31) names none, so it scores
    /// 2 times on the head, and Fan the Hammer (node 37) says 1;
    /// Widowmaker's scoped shot scores 2.5 and her automatic fire 2
    /// (`001B`); Hanzo's arrows score 2 (`00B9`); Soldier: 76's rifle scores
    /// 2 outside Tactical Visor (`0254` node 25: `842 ? 1 : 2`, the visor's
    /// variable reads nothing here); Pharah's rocket (`0023`), the Helix
    /// Rocket (`0254` node 38) and Ana's darts (`0B94`) say 1.
    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn direct_hits_take_their_critical_multiplier_from_the_data() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            crate::graph::GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap();
        let multipliers = |index| {
            let graph = graphs.graph(index).unwrap();
            let mut found: Vec<_> = graph
                .nodes
                .iter()
                .filter_map(|node| {
                    let config = node.field("m_6396149F")?;
                    let hit = HitDefinition::from_authored(config, |value| {
                        Ok(evaluate(value, &mut EmptyContext).unwrap_or(Value::Null))
                    })
                    .unwrap()?;
                    Some((node.pos, hit.critical))
                })
                .collect();
            found.sort_by_key(|&(pos, _)| pos);
            found
        };
        assert_eq!(multipliers(0x01d2), [(31, 2.0), (37, 1.0)]);
        assert_eq!(multipliers(0x001b), [(9, 2.0), (19, 2.5)]);
        assert_eq!(multipliers(0x00b9), [(5, 2.0), (114, 2.0)]);
        assert_eq!(multipliers(0x0023), [(8, 1.0)]);
        assert_eq!(multipliers(0x0254), [(25, 2.0), (38, 1.0)]);
        assert_eq!(multipliers(0x0b94), [(7, 1.0), (88, 1.0)]);
    }

    #[test]
    fn only_simple_straight_contacts_use_authored_continuation_budget() {
        let read = |fields: &Json| {
            ProjectileBallistics::from_fields(fields, |value| evaluate(value, &mut EmptyContext))
                .unwrap()
                .unwrap()
        };
        let simple = json!({"m_projectileSpeed":125.0,
            "m_6396149F":{"m_modifyHealth":{"m_amount":100.0},
                "m_B4454CD7":{"$":"STUConfigVarInt","m_value":999}}});
        assert_eq!(read(&simple).body_continuations, 999);
        for name in ["m_E365DB20", "m_55E8761C", "m_49CBA3BC"] {
            let mut fields = simple.clone();
            // Even an authored block our current parser cannot model must
            // not turn a complex collision stage into a simple piercer.
            fields[name] = json!({});
            assert_eq!(read(&fields).body_continuations, 0, "{name}");
            fields[name] = Json::Null;
            assert_eq!(read(&fields).body_continuations, 999);
        }
        let mut motion = simple.clone();
        motion["m_projectileMotions"] = json!([{"$":"STU_E1A5B579","m_599AB8D7":9.8}]);
        assert_eq!(read(&motion).body_continuations, 0);
        motion["m_projectileMotions"] = json!([]);
        assert_eq!(read(&motion).body_continuations, 999);
    }

    #[test]
    fn an_unknown_attachment_modifier_does_not_discard_the_projectile() {
        let fields = json!({
            "m_projectileSpeed":125.0,
            "m_6396149F":{"m_modifyHealth":{"m_amount":70.0}},
            "m_55E8761C":{"m_283B8D7D":true,
                "m_2829D9BF":{"$":"STU_FA710F16"}}
        });
        let read = |fields: &Json| {
            ProjectileBallistics::from_fields(fields, |value| evaluate(value, &mut EmptyContext))
        };
        let projectile = read(&fields).unwrap().unwrap();
        assert_eq!(projectile.speed, 125.0);
        assert_eq!(projectile.direct.unwrap().amount, 70.0);
        assert_eq!(projectile.stick.unwrap().modifier_2829d9bf, None);
        for value in [false, true] {
            let mut fields = fields.clone();
            fields["m_55E8761C"]["m_2829D9BF"] = json!(value);
            assert_eq!(
                read(&fields)
                    .unwrap()
                    .unwrap()
                    .stick
                    .unwrap()
                    .modifier_2829d9bf,
                Some(value)
            );
        }
        let mut unsupported_speed = fields;
        unsupported_speed["m_projectileSpeed"] = json!({"$":"STU_FA710F16"});
        assert!(read(&unsupported_speed).is_err());
    }

    #[test]
    fn projectile_actor_and_map_radii_are_independent() {
        let float = |value: f64| json!({"$":"STUConfigVarFloat","m_value":value});
        let read = |contact: Option<Json>| {
            let mut fields = json!({"m_projectileSpeed":float(50.0)});
            if let Some(contact) = contact {
                fields["m_6396149F"] = contact;
            }
            ProjectileBallistics::from_fields(&fields, |value| evaluate(value, &mut EmptyContext))
                .unwrap()
                .unwrap()
        };
        // Dynamic ally widths are evaluated independently of the alternate enemy width.
        for width in [0.3_f32, 0.4_f32] {
            let contact = json!({
                "m_57DAE1B5":float(0.0),
                "m_71A4B759":float(9.0),
                "m_61CD1F5B":{"$":"STUConfigVarDynamic", "m_identifier":10601}
            });
            let radii = ActorRadii::from_authored(&contact, |value| {
                if value.get("m_identifier").and_then(Json::as_u64) == Some(10601) {
                    Ok(Value::Float(f64::from(width)))
                } else {
                    evaluate(value, &mut EmptyContext)
                }
            })
            .unwrap();
            assert_eq!(
                radii,
                ActorRadii {
                    enemy: 0.0,
                    ally: f64::from(width)
                }
            );
        }
        let count = read(Some(json!({"m_B4454CD7":{
            "$":"STUConfigVarInt", "m_value":999
        }})));
        assert_eq!(count.body_continuations, 999);
        let grenade = read(Some(json!({
            "m_57DAE1B5":float(0.2), "m_1FFD8312":float(0.1)
        })));
        assert_eq!(
            (grenade.actor_radii.enemy, grenade.map_radius),
            (f64::from(0.2f32), f64::from(0.1f32))
        );
        // Roadhog's shell has no authored map radius; there is no global 0.1.
        let shell = read(Some(json!({"m_57DAE1B5":float(0.2)})));
        assert_eq!(
            (shell.actor_radii.enemy, shell.map_radius),
            (f64::from(0.2f32), 0.0)
        );
        let map_only = read(Some(json!({"m_1FFD8312":float(0.1)})));
        assert_eq!(
            (map_only.actor_radii.enemy, map_only.map_radius),
            (0.0, f64::from(0.1f32))
        );
        for contact in [None, Some(Json::Null), Some(json!({}))] {
            let plain = read(contact);
            assert_eq!((plain.actor_radii.enemy, plain.map_radius), (0.0, 0.0));
        }
        let negative = read(Some(json!({
            "m_57DAE1B5":float(0.2), "m_1FFD8312":float(-0.1)
        })));
        assert_eq!(
            (negative.actor_radii.enemy, negative.map_radius),
            (f64::from(0.2f32), 0.0)
        );
        for radius in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let fields = json!({
                "m_projectileSpeed":float(50.0),
                "m_6396149F":{
                    "m_57DAE1B5":float(0.2),
                    "m_1FFD8312":{"$":"STUConfigVarDynamic","m_identifier":1}
                }
            });
            let parsed = ProjectileBallistics::from_fields(&fields, |value| {
                if value.get("m_identifier").and_then(Json::as_u64) == Some(1) {
                    Ok(Value::Float(radius))
                } else {
                    evaluate(value, &mut EmptyContext)
                }
            })
            .unwrap()
            .unwrap();
            assert_eq!(
                (parsed.actor_radii.enemy, parsed.map_radius),
                (f64::from(0.2f32), 0.0)
            );
        }
    }

    #[test]
    fn projectile_profiles_default_without_changing_generic_ray_profiles() {
        let read = |profile: Option<Json>| {
            let mut fields = json!({
                "m_projectileSpeed":{"$":"STUConfigVarFloat","m_value":50.0}
            });
            if let Some(profile) = profile {
                fields["m_C1903771"] = profile;
            }
            let node = volley(fields);
            let parsed = ProjectileBallistics::from_authored(&node, |value| {
                evaluate(value, &mut EmptyContext)
            })
            .unwrap()
            .unwrap();
            let generic = ray_profile(&node, |value| evaluate(value, &mut EmptyContext));
            (parsed.ray_profile, generic)
        };
        for profile in [
            None,
            Some(Json::Null),
            Some(json!({"$":RAY_PROFILE_REFERENCE})),
            Some(json!({"$":RAY_PROFILE_REFERENCE,"m_C1903771":"0x0000000000000000"})),
        ] {
            assert_eq!(read(profile), (Some(0x0690_0000_0000_0002), None));
        }
        let explicit = Some(json!({
            "$":RAY_PROFILE_REFERENCE, "m_C1903771":"0x0690000000000001"
        }));
        assert_eq!(
            read(explicit),
            (Some(0x0690_0000_0000_0001), Some(0x0690_0000_0000_0001))
        );
    }

    /// A projectile's radius is its direct hit's `m_57DAE1B5`: Pharah's
    /// rocket (`0023`) and the Helix Rocket (`0254` node 38) 0.2, Mercy's
    /// blaster (`02B8`) 0.25, Genji's shuriken (`0304`) 0.1, Doomfist's
    /// hand cannon (`0D0A`) 0.
    #[test]
    #[ignore = "requires the derived 104319 statescript catalog"]
    fn projectile_radii_come_from_the_data() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs =
            crate::graph::GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap();
        let radii = |index| {
            let graph = graphs.graph(index).unwrap();
            let mut found: Vec<_> = graph
                .nodes
                .iter()
                .filter_map(|node| {
                    let ballistics = ProjectileBallistics::from_authored(node, |value| {
                        Ok(evaluate(value, &mut EmptyContext).unwrap_or(Value::Null))
                    })
                    .unwrap()?;
                    Some((node.pos, ballistics.actor_radii.enemy))
                })
                .collect();
            found.sort_by_key(|&(pos, _)| pos);
            found
        };
        // The data's floats are single precision.
        let size = |radius: f32| f64::from(radius);
        assert_eq!(radii(0x0023), [(8, size(0.2))]);
        assert_eq!(radii(0x0254), [(38, size(0.2))]);
        assert_eq!(radii(0x02b8), [(10, size(0.25))]);
        assert_eq!(radii(0x0304), [(6, size(0.1)), (29, size(0.1))]);
        assert_eq!(radii(0x0d0a), [(5, 0.0)]);
        for (graph, position, budget) in [(0x00e2, 3, 999), (0x14fd, 18, 0), (0x16da, 36, 0)] {
            let graph = graphs.graph(graph).unwrap();
            let node = graph
                .nodes
                .iter()
                .find(|node| node.pos == position)
                .unwrap();
            let ballistics = ProjectileBallistics::from_authored(node, |value| {
                // Fire Strike and Molten Core initialize instance #6368
                // before firing. EmptyContext alone leaves their speed null.
                let value = if value.get("$").and_then(Json::as_str) == Some("STUConfigVarDynamic")
                {
                    graph
                        .nodes
                        .iter()
                        .find(|node| {
                            node.class == "STUStatescriptActionSetVar"
                                && node.field("m_out_Var") == Some(value)
                        })
                        .and_then(|node| node.field("m_value"))
                        .unwrap_or(value)
                } else {
                    value
                };
                Ok(evaluate(value, &mut EmptyContext).unwrap_or(Value::Null))
            })
            .unwrap()
            .unwrap();
            assert_eq!(
                ballistics.body_continuations, budget,
                "volley pos{position}"
            );
        }
    }

    /// Graph `0034` node 51's `STU_082FA44E` reads its tunable's value from
    /// the derived table; a tunable the table lacks reads nothing.
    #[test]
    fn a_tunable_config_reads_its_value_from_the_table() {
        let tunables = Tunables::from_json(
            br#"{"source": "", "tunables": {"0x0F4800000000015D": 350.0, "0x0F48000000000001": 0.25}}"#,
        )
        .unwrap();
        let config = |guid: &str| {
            json!({"$": "STU_082FA44E",
                "m_DBF61E9A": {"$": "STU_D9BDAA46", "m_DBF61E9A": guid, "m_resourceKey": null},
                "m_entity": {"$": "STU_B5A0CAF0"}})
        };
        assert_eq!(tunables.value(&config("0x0F4800000000015D")), Some(350.0));
        assert_eq!(tunables.value(&config("0x0F48000000000001")), Some(0.25));
        assert_eq!(tunables.value(&config("0x0F4800000000015E")), None);
        assert_eq!(tunables.value(&json!({"$": "STU_082FA44E"})), None);
        assert!(Tunables::from_json(br#"{"tunables": {"nope": 1.0}}"#).is_err());
    }

    /// The install's tunable `0130:015D` (Tracer's Pulse Bomb damage) is 350.
    #[test]
    #[ignore = "requires the 1.74 game data"]
    fn the_install_s_pulse_bomb_tunable_is_350() {
        let data = lucy_testkit::runtime_dir().join("data");
        let tunables = Tunables::load(data.join(TUNABLES_FILE)).unwrap();
        let config = json!({"$": "STU_082FA44E",
            "m_DBF61E9A": {"$": "STU_D9BDAA46", "m_DBF61E9A": "0x0F4800000000015D"}});
        assert_eq!(tunables.value(&config), Some(350.0));
    }

    fn volley(fields: Json) -> Node {
        serde_json::from_value(json!({"pos":2,"class":"STUStatescriptStateWeaponVolley",
            "uid":2,"rid":2,"remote":-1,"state":1,"client_only":false,"server_only":false,
            "fields":fields}))
        .unwrap()
    }

    fn rings(count: i64, spread: Json, rows: &[(f64, i64)], extra: Json) -> Node {
        let rows: Vec<_> = rows
            .iter()
            .map(|&(share, pellets)| {
                json!({"$":"STU_B101467F","m_6425FFB9":{"$":"STUConfigVarFloat","m_value":share},
                    "m_B19BD35D":{"$":"STUConfigVarInt","m_value":pellets}})
            })
            .collect();
        let mut launch = json!({"$":"STU_613BDDB0","m_0D30E40C":rows,"m_spread":spread});
        for (key, value) in extra.as_object().into_iter().flatten() {
            launch[key] = value.clone();
        }
        volley(json!({
            "m_numProjectilesPerShot":{"$":"STUConfigVarInt","m_value":count},
            "m_5EC1EB38":launch
        }))
    }

    /// An explosion's self-damage scale and push, shaped like Pharah's
    /// rockets' (`0023`: 5 and 8 m/s, no `m_9102DA3F` in the rings); a ring
    /// scale left out is 1. A pull (Sigma's `187F`, −0.75) pushes the other
    /// way, a push without rings is none, and an explosion without
    /// `m_8A3E3883` doesn't hurt its shooter.
    #[test]
    fn an_explosion_reads_its_self_damage_and_push() {
        let float = |value: f64| json!({"$":"STUConfigVarFloat","m_value":value});
        let ring = |radius: f64, horizontal: Option<f64>, upward: f64| {
            json!({"$":"STUStatescriptModifyHealthKnockbackRing","m_radius":float(radius),
                "m_579D7CFF":horizontal.map(float),"m_10399AE7":float(upward)})
        };
        let rocket = |modify: Json, self_damage: Option<f64>| {
            let node = volley(json!({"m_projectileSpeed":float(35.0),
                "m_D2D11CE9":{"$":"STU_4AA6CA44","m_8A3E3883":self_damage.map(float),
                    "m_0D30E40C":[{"m_radius":float(2.5),"m_B399CACB":float(1.0)}],
                    "m_modifyHealth":modify}}));
            ProjectileBallistics::from_authored(&node, |value| evaluate(value, &mut EmptyContext))
                .unwrap()
                .unwrap()
                .blast
                .unwrap()
        };
        let pharah = rocket(
            json!({"m_amount":float(120.0),"m_E33EFEE1":float(5.0),"m_10399AE7":float(8.0),
                "m_knockbackRings":[ring(2.5, Some(0.0), 0.0), ring(0.5, None, 0.8)]}),
            Some(0.5),
        );
        assert_eq!(pharah.self_damage, 0.5);
        let knockback = pharah.knockback.unwrap();
        assert_eq!(knockback.away_rings, [(0.5, 1.0), (2.5, 0.0)]);
        // A float config var is a float32.
        let scale = f64::from(0.8f32);
        assert_eq!(knockback.upward_rings, [(0.5, scale), (2.5, 0.0)]);
        // The client's push: 5 along the ground part of the line, its
        // vertical part × 8 × the ring's 0.8 up (a body 45° above the
        // burst, within the first ring).
        let half = std::f64::consts::FRAC_1_SQRT_2;
        assert_eq!(
            knockback.push([half, half, 0.0], 0.5, 1.0),
            Some([5.0, half * scale * 8.0, 0.0])
        );
        assert_eq!(knockback.push([half, half, 0.0], 2.5, 1.0), None);
        // A pull is a push the other way: the client pushes for any speed
        // beyond 0.004 (before, a pull was left out).
        let pull = rocket(
            json!({"m_amount":float(50.0),"m_E33EFEE1":float(-0.75),"m_10399AE7":float(1.0),
                "m_knockbackRings":[ring(0.5, Some(0.8), 1.0)]}),
            None,
        );
        assert_eq!(pull.self_damage, 0.0);
        let pulled = pull.knockback.unwrap().push([1.0, 0.0, 0.0], 0.0, 1.0);
        assert_eq!(pulled, Some([-0.75 * scale, 0.0, 0.0]));
        // `m_583C208B` is the least upward speed, unscaled (the
        // Concussion Mine's 15 away and 15 up throw a body level with the
        // burst upward), and alone it pushes nothing.
        let mine = rocket(
            json!({"m_amount":float(120.0),"m_E33EFEE1":float(15.0),"m_583C208B":float(15.0),
                "m_knockbackRings":[ring(3.0, None, 1.0)]}),
            None,
        )
        .knockback
        .unwrap();
        assert_eq!(mine.push([1.0, 0.0, 0.0], 1.0, 0.5), Some([7.5, 15.0, 0.0]));
        let lift_alone = rocket(
            json!({"m_amount":float(120.0),"m_583C208B":float(15.0),
                "m_knockbackRings":[ring(3.0, None, 1.0)]}),
            None,
        );
        assert_eq!(lift_alone.knockback, None);
        let ringless = rocket(
            json!({"m_amount":float(50.0),"m_E33EFEE1":float(5.0),"m_10399AE7":float(8.0)}),
            None,
        );
        assert_eq!(ringless.knockback, None);
    }

    /// The explosion's self push needs its flag (`m_49F60FB8`) and takes its
    /// scale (`m_2FE97560`, Pharah's 1.875); its sight test casts with
    /// `019.097` unless `m_8DA39175` names another, and `m_2A970629` turns
    /// it off. A volley's range (`m_FEC435C6`) stays apart from its
    /// lifetime, 0 none; a gravity motion with `m_D0C4CF49` (Echo's Sticky
    /// Bombs) pulls nothing; the launch's lift reads from `m_22CE7F30`.
    #[test]
    fn a_volley_reads_its_range_gravity_lift_and_explosion_switches() {
        let float = |value: f64| json!({"$":"STUConfigVarFloat","m_value":value});
        let read = |extra: Json, blast: Json| {
            let mut fields = json!({"m_projectileSpeed":float(50.0),
                "m_projectileLifetime":float(5.0),
                "m_D2D11CE9":{"$":"STU_4AA6CA44",
                    "m_0D30E40C":[{"m_radius":float(2.5),"m_B399CACB":float(1.0)}],
                    "m_modifyHealth":{"m_amount":float(120.0)}}});
            for (name, value) in extra.as_object().unwrap() {
                fields[name] = value.clone();
            }
            for (name, value) in blast.as_object().unwrap() {
                fields["m_D2D11CE9"][name] = value.clone();
            }
            ProjectileBallistics::from_authored(&volley(fields), |value| {
                evaluate(value, &mut EmptyContext)
            })
            .unwrap()
            .unwrap()
        };
        // 0164 st14/st18 have no explosion config. An authored harmless
        // explosion is still present; positive damage is not its kind.
        let absent = read(json!({"m_D2D11CE9":null}), json!({}));
        assert!(absent.blast.is_none());
        let harmless = read(json!({}), json!({"m_modifyHealth":null}));
        assert_eq!(harmless.blast.as_ref().unwrap().hit.amount, 0.0);
        let plain = read(json!({}), json!({}));
        let blast = plain.blast.as_ref().unwrap();
        assert_eq!(
            (blast.sight, blast.self_knockback),
            (Some(BLAST_SIGHT_PROFILE), 0.0)
        );
        assert_eq!((plain.lifetime, plain.range), (f64::from(5.0f32), None));
        assert!(!blast.on_expiry);
        assert_eq!(plain.landing, None);
        let grenade = read(
            json!({"m_E365DB20":{"m_CE33458D":float(300.0),"m_C29D35E8":float(0.75)},
                "m_8236947A":{"m_B3F821A8":float(8.5),"m_9655ED90":float(0.2),
                    "m_BECDD49B":float(0.5),"m_8E31802B":1}}),
            json!({"m_EEB99E41":{"$":"STUConfigVarBool","m_value":1}}),
        );
        assert!(grenade.blast.as_ref().unwrap().on_expiry);
        assert_eq!(
            grenade.landing,
            Some(Landing {
                surfaces: [false, false, true],
                speed: 8.5,
                lifetime: f64::from(0.2f32),
                minimum_age: 0.5,
            })
        );
        let bounce = grenade.bounce.unwrap();
        assert_eq!(
            (bounce.tangent_deceleration, bounce.tangent_scale),
            (300.0, 0.75)
        );
        assert!(grenade.unmodelled.is_empty());
        let pharah = read(
            json!({"m_FEC435C6":float(100.0)}),
            json!({"m_49F60FB8":1,"m_2FE97560":float(1.875),
                "m_8DA39175":{"$":"STU_20DB8AB5","m_C1903771":"0x0690000000000002"}}),
        );
        let blast = pharah.blast.as_ref().unwrap();
        assert_eq!(blast.self_knockback, 1.875);
        assert_eq!(blast.sight, Some(0x0690_0000_0000_0002));
        assert_eq!(
            (pharah.lifetime, pharah.range),
            (f64::from(5.0f32), Some(100.0))
        );
        let blind = read(json!({}), json!({"m_2A970629":1,"m_2FE97560":float(1.0)}));
        let blast = blind.blast.as_ref().unwrap();
        assert_eq!((blast.sight, blast.self_knockback), (None, 0.0));

        let gravity = |disable: Json| {
            read(
                json!({"m_projectileMotions":[{"$":GRAVITY_MOTION,
                    "m_599AB8D7":float(9.8),"m_D0C4CF49":disable}]}),
                json!({}),
            )
            .gravity
        };
        assert_eq!(gravity(Json::Null), f64::from(9.8f32));
        assert_eq!(gravity(json!({"$":"STUConfigVarBool","m_value":1})), 0.0);

        let lifted = volley(json!({"m_5EC1EB38":{"$":"STU_239B571E","m_22CE7F30":float(0.05)}}));
        let lift = |node: &Node| launch_lift(node, |value| evaluate(value, &mut EmptyContext));
        assert_eq!(lift(&lifted).unwrap(), f64::from(0.05f32));
        assert_eq!(lift(&volley(json!({}))).unwrap(), 0.0);
    }

    /// Ring launches as the client's setup reads them (`0x7FF789C97AF0`):
    /// Doomfist's Hand Cannon (`0D0A` st2: 1, 4 and 6 pellets at 0, 0.5 and
    /// 1 of the spread, jitter 0.3°, roll 0) and Roadhog's hitscan (`01C6`
    /// st14: 20°, jitter 2°, no roll, aspect 0.1); a negative roll wraps
    /// into [0, 2π); a volley of one projectile or another launch has none.
    #[test]
    fn pellet_rings_read_the_authored_layout() {
        let read = |node: &Node| pellet_rings(node, |value| evaluate(value, &mut EmptyContext));
        let float = |value: f64| json!({"$":"STUConfigVarFloat","m_value":value});
        let int = |value: i64| json!({"$":"STUConfigVarInt","m_value":value});
        let hand_cannon = [(0.0, 1), (0.5, 4), (1.0, 6)];
        let layout = read(&rings(
            11,
            float(2.5),
            &hand_cannon,
            json!({"m_92308789":float(0.3),"m_391F15AF":int(0)}),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            layout,
            PelletRings {
                spread: 2.5,
                jitter: 0.3,
                roll: Some(0.0),
                rows: vec![(0.0, 1), (0.5, 4), (1.0, 6)],
                aspect: 1.0,
            }
        );
        let scrap = read(&rings(
            16,
            int(20),
            &[(0.0, 1), (0.5, 5), (1.0, 10)],
            json!({"m_92308789":int(2),"m_6425FFB9":float(0.1)}),
        ))
        .unwrap()
        .unwrap();
        assert_eq!((scrap.spread, scrap.jitter), (20.0, 2.0));
        assert_eq!((scrap.roll, scrap.aspect), (None, 0.1));
        let back = read(&rings(
            3,
            float(1.0),
            &[(1.0, 3)],
            json!({"m_391F15AF":int(-90)}),
        ))
        .unwrap()
        .unwrap();
        assert!((back.roll.unwrap() - 270f32.to_radians()).abs() < 1e-6);
        for node in [
            rings(1, float(2.5), &[(0.0, 1)], json!({})),
            rings(65, float(2.5), &[(0.0, 65)], json!({})),
            volley(json!({"m_numProjectilesPerShot":3,
                "m_5EC1EB38":{"$":"STU_1145C42E","m_spread":9}})),
        ] {
            assert_eq!(read(&node).unwrap(), None);
        }
    }

    /// mccree.py `fan_direction`: low + (high - low) × normalized degrees,
    /// in radians as float32; another launch has no cone.
    #[test]
    fn spread_cone_runs_from_low_to_high() {
        let node = volley(json!({"m_5EC1EB38":{"$":"STU_239B571E",
            "m_7F0FED02":{"$":"STUConfigVarFloat","m_value":0.5},
            "m_429A6C85":{"$":"STUConfigVarFloat","m_value":2.5}}}));
        let cone = |normalized| {
            spread_cone(&node, normalized, |value| {
                evaluate(value, &mut EmptyContext)
            })
            .unwrap()
            .unwrap()
        };
        assert!((cone(0.0) - 0.5f32.to_radians()).abs() < 1e-8);
        assert!((cone(0.25) - 1.0f32.to_radians()).abs() < 1e-8);
        assert!((cone(1.0) - 2.5f32.to_radians()).abs() < 1e-8);
        // Bastion's Recon rifle (`012E` st14): 0.075 of 1.2° at any count.
        let recon = volley(json!({"m_5EC1EB38":{"$":"STU_239B571E",
            "m_23C72C36":{"$":"STUConfigVarFloat","m_value":0.075},
            "m_7F0FED02":{"$":"STUConfigVarInt","m_value":0},
            "m_429A6C85":{"$":"STUConfigVarFloat","m_value":1.2}}}));
        for normalized in [0.0, 1.0] {
            let cone = spread_cone(&recon, normalized, |value| {
                evaluate(value, &mut EmptyContext)
            })
            .unwrap()
            .unwrap();
            assert!((cone - 0.09f32.to_radians()).abs() < 1e-8);
        }
        let other = volley(json!({"m_5EC1EB38":{"$":"STU_613BDDB0"}}));
        assert_eq!(
            spread_cone(&other, 1.0, |_| panic!("no configs")).unwrap(),
            None
        );
    }

    /// Genji's Fan of Blades (`0304` st11): 9° wide, turned 90° about the
    /// aim, as float32 × the client's π/180; another launch has no fan.
    #[test]
    fn pellet_fan_reads_the_width_and_turn() {
        let node = volley(json!({"m_numProjectilesPerShot":3,
            "m_5EC1EB38":{"$":"STU_1145C42E",
                "m_spread":{"$":"STUConfigVarFloat","m_value":9.0},
                "m_A2A9890A":{"$":"STUConfigVarInt","m_value":90}}}));
        let fan = pellet_fan(&node, |value| evaluate(value, &mut EmptyContext)).unwrap();
        assert_eq!(fan, Some((9.0 * 0.017_453_292, 90.0 * 0.017_453_292)));
        let other = volley(json!({"m_5EC1EB38":{"$":"STU_613BDDB0"}}));
        assert_eq!(pellet_fan(&other, |_| panic!("no configs")).unwrap(), None);
    }
}
