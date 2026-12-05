//! One-time compilation of the source-faithful model-pose pack.
//!
//! Field hashes/layouts: LiveHeroPoseAssets.md (104319). Runtime evaluation
//! uses these typed arrays, never JSON or STU field-map lookup.

use std::{collections::BTreeMap, fmt, io::Read, sync::Arc};

use serde::{
    Deserialize,
    de::{self, DeserializeSeed, MapAccess, Visitor},
};
use serde_json::{Map, Value};

use super::math::Sqt;

pub type ProgramId = usize;
pub type ConditionId = usize;

#[derive(Debug)]
pub struct SourceError(pub String);
impl fmt::Display for SourceError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}
impl std::error::Error for SourceError {}
fn invalid(message: impl Into<String>) -> SourceError {
    SourceError(message.into())
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    pub model: u64,
    pub set: u64,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub bindings: BTreeMap<u64, Binding>,
    pub sets: BTreeMap<u64, Arc<Set>>,
    pub categories: BTreeMap<u64, Box<[u32]>>,
    pub priorities: BTreeMap<u64, Priority>,
}

#[derive(Clone, Copy, Debug)]
pub struct Priority {
    pub value: f32,
    pub companion: u8,
}

impl Catalog {
    pub fn read(reader: impl Read) -> Result<Self, SourceError> {
        let mut decoder = serde_json::Deserializer::from_reader(reader);
        let catalog = de::Deserializer::deserialize_map(&mut decoder, CatalogVisitor)
            .map_err(|error| invalid(error.to_string()))?;
        decoder.end().map_err(|error| invalid(error.to_string()))?;
        Ok(catalog)
    }

    /// A699CE0: equality precedes type/load checks; ancestry is already expanded.
    pub fn category_matches(&self, wanted: u64, actual: u64, exact_only: bool) -> bool {
        if wanted == actual {
            return true;
        }
        if exact_only || wanted == 0 || actual == 0 {
            return false;
        }
        if logical_type(wanted) != 0x015 || logical_type(actual) != 0x015 {
            return false;
        }
        self.categories
            .get(&actual)
            .is_some_and(|parents| parents.contains(&(wanted as u32)))
    }
}

/// The same resource-bit reversal as lucy_casc::guid_type. The pose runtime
/// does not link the CASC archive reader just to classify an in-memory GUID.
fn logical_type(guid: u64) -> u16 {
    ((((guid >> 48) & 0xfff) as u16).reverse_bits() >> 4) + 1
}

struct CatalogVisitor;
impl<'de> Visitor<'de> for CatalogVisitor {
    type Value = Catalog;
    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a native model-pose catalog")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Catalog, M::Error> {
        let mut catalog = Catalog::default();
        let mut version = None;
        let mut bodies_seen = false;
        let mut sets_seen = false;
        let mut resources_seen = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "version" if version.is_none() => version = Some(map.next_value::<u32>()?),
                "bodies" if !bodies_seen => {
                    bodies_seen = true;
                    let bindings: BTreeMap<String, RawBinding> = map.next_value()?;
                    for (body, binding) in bindings {
                        catalog.bindings.insert(
                            guid(&body).map_err(de::Error::custom)?,
                            Binding {
                                model: guid(&binding.model).map_err(de::Error::custom)?,
                                set: guid(&binding.set).map_err(de::Error::custom)?,
                            },
                        );
                    }
                }
                "sets" if !sets_seen => {
                    sets_seen = true;
                    catalog.sets = map.next_value_seed(SetsSeed)?;
                }
                "resources" if !resources_seen => {
                    resources_seen = true;
                    let resources = map.next_value_seed(ResourcesSeed)?;
                    catalog.categories = resources.0;
                    catalog.priorities = resources.1;
                }
                _ => {
                    return Err(de::Error::custom(format!(
                        "unexpected or duplicate pose catalog field {key}"
                    )));
                }
            }
        }
        if version != Some(1) || !bodies_seen || !sets_seen || !resources_seen {
            return Err(de::Error::custom(
                "incomplete or unsupported native pose catalog",
            ));
        }
        for binding in catalog.bindings.values() {
            if binding.set != 0 && !catalog.sets.contains_key(&binding.set) {
                return Err(de::Error::custom(format!(
                    "missing model set {:016X}",
                    binding.set
                )));
            }
        }
        Ok(catalog)
    }
}
#[derive(Deserialize)]
struct RawBinding {
    model: String,
    set: String,
}

struct SetsSeed;
impl<'de> DeserializeSeed<'de> for SetsSeed {
    type Value = BTreeMap<u64, Arc<Set>>;
    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for SetsSeed {
    type Value = BTreeMap<u64, Arc<Set>>;
    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("native animation sets")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut sets = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let id = guid(&key).map_err(de::Error::custom)?;
            // Release each raw tree before reading the next. Dense pose data
            // must not coexist with every other set's temporary JSON tree.
            let raw: Vec<Option<Value>> = map.next_value()?;
            let set = compile_set(id, &raw)
                .map_err(|error| de::Error::custom(format!("set {id:016X}: {error}")))?;
            if sets.insert(id, Arc::new(set)).is_some() {
                return Err(de::Error::custom("duplicate native set"));
            }
        }
        Ok(sets)
    }
}

type Resources = (BTreeMap<u64, Box<[u32]>>, BTreeMap<u64, Priority>);
struct ResourcesSeed;
impl<'de> DeserializeSeed<'de> for ResourcesSeed {
    type Value = Resources;
    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Resources, D::Error> {
        deserializer.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for ResourcesSeed {
    type Value = Resources;
    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("native category and priority resources")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Resources, M::Error> {
        #[derive(Deserialize)]
        struct Resource {
            logical_type: u16,
            asset: Vec<Option<Value>>,
        }
        let mut categories = BTreeMap::new();
        let mut priorities = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let id = guid(&key).map_err(de::Error::custom)?;
            let resource: Resource = map.next_value()?;
            if logical_type(id) != resource.logical_type {
                return Err(de::Error::custom("resource GUID/type mismatch"));
            }
            let raw = Raw(&resource.asset);
            let root = raw.root().map_err(de::Error::custom)?;
            match resource.logical_type {
                0x015 => {
                    root.require(0xCB5A89D2).map_err(de::Error::custom)?;
                    let parents = uints(root.field("m_0E5A577A").map_err(de::Error::custom)?)
                        .map_err(de::Error::custom)?;
                    if categories.insert(id, parents.into_boxed_slice()).is_some() {
                        return Err(de::Error::custom("duplicate category"));
                    }
                }
                0x024 => {
                    root.require(0x180640A0).map_err(de::Error::custom)?;
                    let priority = Priority {
                        value: root.float("m_BB16810A").map_err(de::Error::custom)?,
                        companion: root.byte("m_B6CAC8C9").map_err(de::Error::custom)?,
                    };
                    if priorities.insert(id, priority).is_some() {
                        return Err(de::Error::custom("duplicate priority"));
                    }
                }
                other => {
                    return Err(de::Error::custom(format!(
                        "unexpected pose resource type {other:03X}"
                    )));
                }
            }
        }
        Ok((categories, priorities))
    }
}

#[derive(Debug)]
pub struct Set {
    pub guid: u64,
    pub default_alias: u64,
    pub aliases: Box<[Alias]>,
    pub compiled: Option<Compiled>,
    /// The original descriptor is consumed once when binding a base updater.
    /// Missing/other updater classes are not silently made into Biped3P.
    pub updater: Option<Value>,
}

impl Set {
    /// `B21E40`'s authored inputs from the set's `9260236F` updater. None:
    /// the set names no updater; another class is an explicit error.
    pub fn biped(&self) -> Result<Option<super::biped::BipedConfig>, SourceError> {
        use super::biped::{
            AirParameters, BipedConfig, GroundParameters, LocomotionParameters, ScriptedAlias,
            TurnParameters,
        };
        let Some(updater) = self.updater.as_ref().filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        let root = Object::from_value(updater)?.require(0x9260_236F)?;
        // An unstored inline 9288D2C6 carries its declared initializers
        // (types.txt: no category, 120, 90, 120, 150, 1.2, 1.4, 0.1, 0).
        let turn = match root.field("m_D5AF8608")? {
            Value::Null => TurnParameters {
                category_disabling_turn: 0,
                segment_degrees: 120.0,
                residual_limit_degrees: 90.0,
                rate_a_degrees: 120.0,
                rate_b_degrees: 150.0,
                profile_a: 1.2,
                profile_b: 1.4,
                speed_to_threshold: 0.1,
                disable_record_yaw_correction: false,
            },
            value => {
                let turn = Object::from_value(value)?.require(0x9288_D2C6)?;
                TurnParameters {
                    category_disabling_turn: number(turn.field("m_8F5C8462")?)?,
                    segment_degrees: turn.float("m_946D26E1")?,
                    residual_limit_degrees: turn.float("m_1E8E92CC")?,
                    rate_a_degrees: turn.float("m_54A12FD0")?,
                    rate_b_degrees: turn.float("m_1E2C4675")?,
                    profile_a: turn.float("m_20FDCFD4")?,
                    profile_b: turn.float("m_FDE68C76")?,
                    speed_to_threshold: turn.float("m_46715402")?,
                    disable_record_yaw_correction: turn.boolean("m_AAA3BF24")?,
                }
            }
        };
        // An unstored inline 1AC9AD09 carries its declared initializers
        // (types.txt: 125, 25, 125, 25, 0), as the native constructor does.
        let locomotion = match root.field("m_AFA9EED7")? {
            Value::Null => LocomotionParameters {
                max_percent: 125.0,
                min_percent: 25.0,
                alternate_max_percent: 125.0,
                alternate_min_percent: 25.0,
                evaluate_each_update: false,
            },
            value => {
                let row = Object::from_value(value)?.require(0x1AC9_AD09)?;
                LocomotionParameters {
                    max_percent: row.float("m_F59C2982")?,
                    min_percent: row.float("m_FDE9FD5F")?,
                    alternate_max_percent: row.float("m_B93FC63C")?,
                    alternate_min_percent: row.float("m_1C8AB680")?,
                    evaluate_each_update: row.boolean("m_D5BD125F")?,
                }
            }
        };
        // B23CE0: alias 0 and phase > 0.99988079 are not admitted; the first
        // admitted duplicate wins.
        let mut scripted_aliases: Vec<ScriptedAlias> = Vec::new();
        for value in root.array("m_49E4067A")? {
            let row = Object::from_value(value)?.require(0x8C8C_0627)?;
            let alias = row.number("m_B4FF0E2F")?;
            let [residual_min, residual_max] = vector(row.field("m_3AE19A5A")?)?;
            let minimum_phase = row.float("m_ECF77C3E")?;
            if alias == 0
                || minimum_phase > 0.999_880_8
                || scripted_aliases.iter().any(|row| row.alias == alias)
            {
                continue;
            }
            scripted_aliases.push(ScriptedAlias {
                alias,
                residual_min,
                residual_max,
                minimum_phase,
                reset_latch: row.boolean("m_1D4B8A76")?,
            });
        }
        let air = match root.field("m_A6400617")? {
            Value::Null => None,
            value => {
                let row = Object::from_value(value)?.require(0x90A7_ED45)?;
                Some(AirParameters {
                    velocity_error: row.float("m_49E588F9")?,
                    position_error: row.float("m_DFB938B5")?,
                    vertical_error: row.float("m_19200BF3")?,
                    planar_error: row.float("m_497FCCBA")?,
                    reset_on_category: row.boolean("m_045DF1C0")?,
                    reset_on_flag: row.boolean("m_F95CD266")?,
                })
            }
        };
        let ground = match root.field("m_045D3D91")? {
            Value::Null => None,
            value => {
                let row = Object::from_value(value)?.require(0xE0AB_3A20)?;
                Some(GroundParameters {
                    blend: row.float("m_905D7AF5")?,
                    rate: row.float("m_C4CF79DF")?,
                    radius: row.float("m_AF53E766")?,
                    lower: row.float("m_8B7B8174")?,
                    upper: row.float("m_C006DE45")?,
                    add_request_translation: row.boolean("m_8A322195")?,
                    retain_on_miss: row.boolean("m_A454E722")?,
                })
            }
        };
        Ok(Some(BipedConfig {
            turn,
            locomotion,
            scripted_aliases: scripted_aliases.into_boxed_slice(),
            air,
            ground,
            impact_decay: root.float("m_37258175")?,
            impact_scale: root.float("m_8F2AC198")?,
            stop_duration: root.float("m_5F21028B")?,
        }))
    }
}
#[derive(Debug)]
pub struct Alias {
    pub id: u64,
    pub program: AliasProgram,
    pub source_set: u64,
    pub metadata: Option<Metadata>,
}
#[derive(Clone, Copy, Debug)]
pub enum AliasProgram {
    Missing,
    WrongClass(u32),
    UnboundProgram,
    Program(ProgramId),
}
#[derive(Debug)]
pub struct Metadata {
    pub slot: u32,
    pub timing_adjustment: f32,
    pub field_d2a155f9: i32,
    pub flags: u16,
    pub field_5691fd28: u8,
    pub field_72e74657: u8,
    pub field_46544ba5: u8,
    pub field_881fef39: u8,
    pub subtype: MetadataSubtype,
    pub cancellation: Box<[Cancellation]>,
}
#[derive(Clone, Copy, Debug)]
pub enum MetadataSubtype {
    None,
    Snap {
        interval: [f32; 2],
        phase: f32,
        flag: u8,
    },
    Ad53782e,
    Other(u32),
}
#[derive(Debug)]
pub struct Cancellation {
    pub alias: u64,
    pub categories: Box<[(u64, bool)]>,
    pub mode: i32,
}
#[derive(Debug)]
pub struct Compiled {
    pub parameters: Box<[u32]>,
    pub skeleton: Skeleton,
    pub poses: Box<[Pose]>,
    pub continuous: Box<[Continuous]>,
    pub programs: Box<[Program]>,
    pub conditions: Box<[Condition]>,
}
#[derive(Debug)]
pub struct Skeleton {
    pub bones: Box<[i32]>,
    pub parents: Box<[i8]>,
    pub rest: Box<[Sqt]>,
    pub geometry: Box<[u32]>,
    pub crc: u32,
}
#[derive(Debug)]
pub struct Pose {
    pub samples: Box<[Sqt]>,
    pub sample_count: u16,
    pub flags: u16,
    pub index: u16,
    pub animation_id: u32,
    pub field_e0d91786: u32,
    pub channels: Option<PoseChannels>,
    pub geometry: Box<[GeometrySample]>,
}
#[derive(Debug)]
pub struct PoseChannels {
    pub ids: Box<[u64]>,
    pub values: Box<[u32]>,
    pub field_696e73ad: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct GeometrySample {
    pub flags: u32,
    pub increment: u32,
    pub decrement: u32,
}
#[derive(Debug)]
pub struct Continuous {
    pub key: u64,
    pub scalars: [Option<ScalarCurve>; 2],
    pub vectors: [Option<VectorCurve>; 4],
    pub flags: u32,
    pub fields: [f32; 3],
}
#[derive(Debug)]
pub struct ScalarCurve {
    pub times: Box<[f32]>,
    pub values: Box<[f32]>,
}
#[derive(Debug)]
pub struct VectorCurve {
    pub times: Box<[f32]>,
    pub values: Box<[[f32; 4]]>,
}
#[derive(Debug)]
pub struct Program {
    pub parameters: Box<[i16]>,
    pub nodes: Box<[Option<Node>]>,
    pub animations: Box<[Animation]>,
    pub masks: Box<[Box<[f32]>]>,
    pub byte_values: Box<[(u64, u8)]>,
    pub float_values: Box<[(u64, f32)]>,
    pub other_values: [Box<[(u64, u64)]>; 5],
    pub duration: f32,
    pub field_3224441d: f32,
    pub field_49251866: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct Animation {
    pub key: u64,
    pub resource: u64,
    pub duration: f32,
    pub movement_speed: f32,
    pub start: f32,
    pub field_8e406744: f32,
    pub field_ae4326c3: f32,
    pub flags: u16,
    pub index: u16,
}
#[derive(Debug)]
pub struct Node {
    pub kind: NodeKind,
    pub children: Box<[Child]>,
}
#[derive(Debug)]
pub enum NodeKind {
    Reference {
        alias: u64,
        parameter: u8,
        program: Option<ProgramId>,
    },
    Sample {
        scale: f32,
        bias: f32,
        animation: i16,
        pose: i16,
        auxiliary: i16,
        count: u8,
        parameter: u8,
        wrap: bool,
        field_94024e3e: u8,
    },
    Grid {
        x: Driver,
        y: Driver,
        pose: i16,
        width: u8,
        height: u8,
    },
    Scalar {
        children: Box<[u8]>,
        points: Box<[f32]>,
        driver: Driver,
        blend: bool,
    },
    Planar {
        children: Box<[u8]>,
        points: Box<[[f32; 2]]>,
        x: Driver,
        y: Driver,
        blend: bool,
    },
    Ordered {
        children: Box<[u8]>,
        conditions: Box<[Option<ConditionId>]>,
    },
    DefaultMask {
        children: Box<[u8]>,
        conditions: Box<[Option<ConditionId>]>,
        compensation: Box<[f32]>,
        translation: Box<[f32]>,
        mask: Box<[f32]>,
        first: i16,
        last: i16,
        translation_bone: i16,
        parameter: u8,
    },
    Tag {
        tags: Box<[u32]>,
        children: Box<[u8]>,
        spans: Box<[u8]>,
        transitions: Box<[Value]>,
        parameter: u8,
    },
    Quantized {
        intervals: Box<[i8]>,
        children: Box<[u8]>,
        parameter: u8,
        span: u8,
    },
    Direction {
        selected: u8,
        items: Box<[DirectionItem]>,
        yaw: Driver,
        pitch: Driver,
    },
    Euler {
        selected: u8,
        bones: Box<[i16]>,
        rotations: Box<[[f32; 4]]>,
        yaw: Driver,
        pitch: Driver,
        roll: Driver,
    },
}
#[derive(Clone, Copy, Debug)]
pub struct Driver {
    pub scale: f32,
    pub bias: f32,
    pub parameter: u8,
    pub wrap: bool,
    pub clamp: bool,
    pub shape: u8,
}
#[derive(Clone, Copy, Debug)]
pub struct DirectionItem {
    pub reference: [f32; 3],
    pub strength: f32,
    pub bone: i16,
    pub reference_bone: i16,
}
#[derive(Debug)]
pub struct Child {
    pub curve: Box<[f32]>,
    pub scale: f32,
    pub bias: f32,
    pub modifier: u32,
    pub parameter: u8,
    pub scalar_mask: f32,
    pub node: u16,
    pub mask: u8,
    pub normal: bool,
}
#[derive(Debug)]
pub enum Condition {
    Scalar {
        value: f32,
        operation: u8,
        parameter: u8,
    },
    Interval {
        bounds: [f32; 2],
        outside: bool,
        parameter: u8,
    },
    Alias {
        alias: u64,
        resolvable: bool,
        invert: bool,
        parameter: u8,
    },
    Category {
        category: u64,
        exact: bool,
        parameter: u8,
    },
    Composite {
        children: Box<[Option<ConditionId>]>,
        operation: u16,
    },
    Constant(u8),
    Boolean {
        records: Box<[BooleanRecord]>,
        leaves: Box<[Option<ConditionId>]>,
        inverted_leaves: u32,
    },
}
#[derive(Clone, Copy, Debug)]
pub struct BooleanRecord {
    pub operation: u16,
    pub invert: u16,
    pub lhs: i16,
    pub rhs: i16,
}

#[derive(Clone, Copy)]
struct Object<'a> {
    class: u32,
    fields: &'a Map<String, Value>,
    identity: usize,
    value: &'a Value,
}
impl<'a> Object<'a> {
    fn from_value(value: &'a Value) -> Result<Self, SourceError> {
        let class = value
            .get("class")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(format!("missing native class: {value:.80}")))?;
        let class = u32::from_str_radix(class, 16).map_err(|error| invalid(error.to_string()))?;
        let fields = value
            .get("fields")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid("missing native fields"))?;
        Ok(Self {
            class,
            fields,
            identity: value as *const Value as usize,
            value,
        })
    }
    fn require(self, expected: u32) -> Result<Self, SourceError> {
        if self.class == expected {
            Ok(self)
        } else {
            Err(invalid(format!(
                "native class {:08X}, expected {expected:08X}",
                self.class
            )))
        }
    }
    fn field(self, field: &'static str) -> Result<&'a Value, SourceError> {
        self.fields
            .get(field)
            .ok_or_else(|| invalid(format!("{:08X} missing decoded field {field}", self.class)))
    }
    fn number(self, field: &'static str) -> Result<u64, SourceError> {
        number(self.field(field)?)
            .map_err(|error| invalid(format!("{:08X}.{field}: {error}", self.class)))
    }
    fn int(self, field: &'static str) -> Result<i64, SourceError> {
        integer(self.field(field)?)
    }
    fn byte(self, field: &'static str) -> Result<u8, SourceError> {
        u8::try_from(self.number(field)?).map_err(|_| invalid(field))
    }
    fn word(self, field: &'static str) -> Result<u16, SourceError> {
        u16::try_from(self.number(field)?).map_err(|_| invalid(field))
    }
    fn short(self, field: &'static str) -> Result<i16, SourceError> {
        i16::try_from(self.int(field)?).map_err(|_| invalid(field))
    }
    fn uint(self, field: &'static str) -> Result<u32, SourceError> {
        u32::try_from(self.number(field)?).map_err(|_| invalid(field))
    }
    fn float(self, field: &'static str) -> Result<f32, SourceError> {
        scalar(self.field(field)?)
            .map_err(|error| invalid(format!("{:08X}.{field}: {error}", self.class)))
    }
    fn boolean(self, field: &'static str) -> Result<bool, SourceError> {
        Ok(self.number(field)? != 0)
    }
    fn array(self, field: &'static str) -> Result<&'a [Value], SourceError> {
        array(self.field(field)?)
    }
}
struct Raw<'a>(&'a [Option<Value>]);
impl<'a> Raw<'a> {
    fn root(&self) -> Result<Object<'a>, SourceError> {
        Object::from_value(
            self.0
                .first()
                .and_then(Option::as_ref)
                .ok_or_else(|| invalid("missing STU root"))?,
        )
    }
    fn resolve(&self, value: &'a Value) -> Result<Option<Object<'a>>, SourceError> {
        if value.is_null() {
            return Ok(None);
        }
        if let Some(index) = value.get("instance") {
            let index = usize::try_from(number(index)?).map_err(|_| invalid("instance index"))?;
            let value = self
                .0
                .get(index)
                .ok_or_else(|| invalid("instance out of range"))?;
            return value.as_ref().map(Object::from_value).transpose();
        }
        Object::from_value(value).map(Some)
    }
    fn required(&self, value: &'a Value) -> Result<Object<'a>, SourceError> {
        self.resolve(value)?
            .ok_or_else(|| invalid("null required native instance"))
    }
}
fn guid(value: &str) -> Result<u64, SourceError> {
    u64::from_str_radix(value.strip_prefix("0x").unwrap_or(value), 16)
        .map_err(|error| invalid(error.to_string()))
}
fn number(value: &Value) -> Result<u64, SourceError> {
    // An unset asset reference decodes as null: its GUID payload is zero.
    if value.is_null() {
        return Ok(0);
    }
    if let Some(value) = value.as_u64() {
        return Ok(value);
    }
    if let Some(value) = value.get("uint").and_then(Value::as_u64) {
        return Ok(value);
    }
    if let Some(value) = value.as_str() {
        return guid(value);
    }
    Err(invalid("expected exact unsigned native value"))
}
fn integer(value: &Value) -> Result<i64, SourceError> {
    value.as_i64().map(Ok).unwrap_or_else(|| {
        i64::try_from(number(value)?).map_err(|_| invalid("signed native value"))
    })
}
fn scalar(value: &Value) -> Result<f32, SourceError> {
    let value = value
        .as_f64()
        .ok_or_else(|| invalid("expected native float"))? as f32;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(invalid("nonfinite native float"))
    }
}
fn array(value: &Value) -> Result<&[Value], SourceError> {
    if value.is_null() {
        Ok(&[])
    } else {
        value
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| invalid("expected native array"))
    }
}
fn floats(value: &Value) -> Result<Vec<f32>, SourceError> {
    array(value)?.iter().map(scalar).collect()
}
fn uints(value: &Value) -> Result<Vec<u32>, SourceError> {
    array(value)?
        .iter()
        .map(|value| u32::try_from(number(value)?).map_err(|_| invalid("native u32 array")))
        .collect()
}
fn bytes(value: &Value) -> Result<Box<[u8]>, SourceError> {
    array(value)?
        .iter()
        .map(|value| u8::try_from(number(value)?).map_err(|_| invalid("native byte array")))
        .collect()
}
fn vector<const N: usize>(value: &Value) -> Result<[f32; N], SourceError> {
    let values = array(value)?;
    if values.len() != N {
        return Err(invalid("native vector width"));
    }
    let mut output = [0.0; N];
    for (output, value) in output.iter_mut().zip(values) {
        *output = scalar(value)?;
    }
    Ok(output)
}
fn vectors<const N: usize>(value: &Value) -> Result<Box<[[f32; N]]>, SourceError> {
    array(value)?.iter().map(vector).collect()
}
/// An unstored inline `6BC13553` is its implicit construction: every field
/// zero (no declared initializers), so `E61010` returns its zero constant.
const ZERO_DRIVER: Driver = Driver {
    scale: 0.0,
    bias: 0.0,
    parameter: 0,
    wrap: false,
    clamp: false,
    shape: 0,
};
fn driver<'a>(raw: &Raw<'a>, value: &'a Value) -> Result<Driver, SourceError> {
    let Some(object) = raw.resolve(value)? else {
        return Ok(ZERO_DRIVER);
    };
    let object = object.require(0x6BC13553)?;
    Ok(Driver {
        scale: object.float("m_0DEFD4FE")?,
        bias: object.float("m_BD631144")?,
        parameter: object.byte("m_E90BE025")?,
        wrap: object.boolean("m_F4A5FD9C")?,
        clamp: object.boolean("m_C08EF277")?,
        shape: object.byte("m_823A5625")?,
    })
}
fn stored_pose(value: &Value, width: usize) -> Result<Box<[Sqt]>, SourceError> {
    let values = array(value)?;
    if values.len() % 2 != 0 || (width != 0 && values.len() % (width * 2) != 0) {
        return Err(invalid("native stored pose width"));
    }
    values
        .chunks_exact(2)
        .map(|pair| {
            let rotation = vector(&pair[0])?;
            let position: [f32; 4] = vector(&pair[1])?;
            let scale = if position[3] < f32::EPSILON {
                1.0
            } else {
                position[3]
            };
            Ok(Sqt {
                rotation,
                scale: [scale; 4],
                translation: [position[0], position[1], position[2], 0.0],
            })
        })
        .collect()
}

fn compile_set(id: u64, values: &[Option<Value>]) -> Result<Set, SourceError> {
    let raw = Raw(values);
    let root = raw.root()?.require(0xFC47A2ED)?;
    // A compiled root without a skeleton binds nothing (`B18D10` needs the
    // skeleton), so its set has no compiled program (set 0880).
    let compiled_root = raw.resolve(root.field("m_D1467FCA")?)?.filter(|compiled| {
        compiled
            .field("m_818D011C")
            .is_ok_and(|value| !value.is_null())
    });
    let mut compiler = Compiler {
        raw: &raw,
        programs: Vec::new(),
        program_ids: BTreeMap::new(),
        conditions: Vec::new(),
        condition_ids: BTreeMap::new(),
    };
    let alias_ids = array(root.field("m_253EE7C8")?)?;
    let items = root.array("m_6AFCD1A5")?;
    if alias_ids.len() != items.len() {
        return Err(invalid("alias/item array width"));
    }
    let mut aliases = Vec::with_capacity(items.len());
    for (alias, item) in alias_ids.iter().zip(items) {
        let item = raw.required(item)?.require(0xDDD18945)?;
        let program = match raw.resolve(item.field("m_9AD6CC25")?)? {
            None => AliasProgram::Missing,
            Some(program) if program.class != 0x7D00A73D => AliasProgram::WrongClass(program.class),
            Some(program) if compiled_root.is_some() => {
                AliasProgram::Program(compiler.program(program)?)
            }
            Some(_) => AliasProgram::UnboundProgram,
        };
        aliases.push(Alias {
            id: number(alias)?,
            program,
            source_set: item.number("m_CCB4CD4A")?,
            metadata: metadata(&raw, item.field("m_274F833F")?)?,
        });
    }
    let compiled = compiled_root
        .map(|root| -> Result<_, SourceError> {
            let root = root.require(0xB38E3226)?;
            let skeleton = skeleton(&raw, root.field("m_818D011C")?)?;
            let mut poses = Vec::new();
            for value in root.array("m_A76B4746")? {
                poses.push(pose(&raw, value, skeleton.bones.len())?);
            }
            let continuous = root
                .array("m_A867458D")?
                .iter()
                .map(|value| continuous(&raw, value))
                .collect::<Result<Box<[_]>, _>>()?;
            let parameters = uints(root.field("m_F9CA7995")?)?.into_boxed_slice();
            let programs = compiler
                .programs
                .into_iter()
                .map(|program| program.ok_or_else(|| invalid("unfinished native program")))
                .collect::<Result<Box<[_]>, _>>()?;
            let conditions = compiler
                .conditions
                .into_iter()
                .map(|condition| condition.ok_or_else(|| invalid("unfinished native condition")))
                .collect::<Result<Box<[_]>, _>>()?;
            for program in programs.iter() {
                if program
                    .parameters
                    .iter()
                    .any(|&index| index < 0 || index as usize >= parameters.len())
                {
                    return Err(invalid("native program parameter index"));
                }
                validate_nodes(program, skeleton.bones.len(), poses.len())?;
            }
            Ok(Compiled {
                parameters,
                skeleton,
                poses: poses.into_boxed_slice(),
                continuous,
                programs,
                conditions,
            })
        })
        .transpose()?;
    let updater = raw
        .resolve(root.field("m_2B2C5C7F")?)?
        .map(|object| expand_descriptor(&raw, object.value, &mut Vec::new()))
        .transpose()?;
    Ok(Set {
        guid: id,
        default_alias: root.number("m_84935843")?,
        aliases: aliases.into_boxed_slice(),
        compiled,
        updater,
    })
}

fn metadata<'a>(raw: &Raw<'a>, value: &'a Value) -> Result<Option<Metadata>, SourceError> {
    let Some(object) = raw.resolve(value)? else {
        return Ok(None);
    };
    let object = object.require(0x89F8DBB3)?;
    let subtype = match raw.resolve(object.field("m_774B528F")?)? {
        None => MetadataSubtype::None,
        Some(subtype) if subtype.class == 0xC4C5D924 => MetadataSubtype::Snap {
            interval: vector(subtype.field("m_3AE19A5A")?)?,
            phase: subtype.float("m_ECF77C3E")?,
            flag: subtype.byte("m_1D4B8A76")?,
        },
        Some(subtype) if subtype.class == 0xAD53782E => MetadataSubtype::Ad53782e,
        Some(subtype) => MetadataSubtype::Other(subtype.class),
    };
    let cancellation = object
        .array("m_D1A08C94")?
        .iter()
        .map(|value| {
            let row = raw.required(value)?.require(0x38F4E107)?;
            let categories = row
                .array("m_DB084D42")?
                .iter()
                .map(|value| {
                    let row = raw.required(value)?.require(0x65436ABC)?;
                    Ok((row.number("m_2C54AEAF")?, row.boolean("m_B1F28FCA")?))
                })
                .collect::<Result<Box<[_]>, SourceError>>()?;
            Ok(Cancellation {
                alias: row.number("m_B4FF0E2F")?,
                categories,
                mode: i32::try_from(row.int("m_28E3DD84")?).map_err(|_| invalid("cancel mode"))?,
            })
        })
        .collect::<Result<Box<[_]>, SourceError>>()?;
    Ok(Some(Metadata {
        slot: object.uint("m_B2E34614")?,
        timing_adjustment: object.float("m_9EFA9957")?,
        field_d2a155f9: i32::try_from(object.int("m_D2A155F9")?)
            .map_err(|_| invalid("metadata enum"))?,
        flags: object.word("m_81A7BF86")?,
        field_5691fd28: object.byte("m_5691FD28")?,
        field_72e74657: object.byte("m_72E74657")?,
        field_46544ba5: object.byte("m_46544BA5")?,
        field_881fef39: object.byte("m_881FEF39")?,
        subtype,
        cancellation,
    }))
}
fn skeleton<'a>(raw: &Raw<'a>, value: &'a Value) -> Result<Skeleton, SourceError> {
    let object = raw.required(value)?.require(0x2BA91EC5)?;
    let bones = object
        .array("m_BBD2BB2F")?
        .iter()
        .map(|value| i32::try_from(integer(value)?).map_err(|_| invalid("bone id")))
        .collect::<Result<Box<[_]>, _>>()?;
    let parents = object
        .array("m_02FE7B57")?
        .iter()
        .map(|value| i8::try_from(integer(value)?).map_err(|_| invalid("bone parent")))
        .collect::<Result<Box<[_]>, _>>()?;
    let rest = stored_pose(object.field("m_8084B68D")?, bones.len())?;
    if bones.len() > 64
        || parents.len() != bones.len()
        || rest.len() != bones.len()
        || parents
            .iter()
            .enumerate()
            .any(|(index, &parent)| parent < -1 || parent >= 0 && parent as usize >= index)
    {
        return Err(invalid("native query skeleton layout"));
    }
    Ok(Skeleton {
        bones,
        parents,
        rest,
        geometry: uints(object.field("m_ADA41246")?)?.into_boxed_slice(),
        crc: object.uint("m_29EFF18D")?,
    })
}
fn pose<'a>(raw: &Raw<'a>, value: &'a Value, width: usize) -> Result<Pose, SourceError> {
    let object = raw.required(value)?.require(0x978A87DE)?;
    if usize::from(object.word("m_C1B611DF")?) != width * 2 {
        return Err(invalid("native pose Vec4 stride"));
    }
    let sample_count = object.word("m_3016B9A1")?;
    let samples = stored_pose(object.field("m_03E0A520")?, width)?;
    if samples.len() != usize::from(sample_count) * width {
        return Err(invalid("native pose sample count"));
    }
    let channels = raw
        .resolve(object.field("m_0B5E9CF6")?)?
        .map(|channels| -> Result<_, SourceError> {
            let channels = channels.require(0x7C02B6CA)?;
            Ok(PoseChannels {
                ids: channels
                    .array("m_5B170D24")?
                    .iter()
                    .map(number)
                    .collect::<Result<Box<[_]>, _>>()?,
                values: uints(channels.field("m_DC716AAF")?)?.into_boxed_slice(),
                field_696e73ad: channels.uint("m_696E73AD")?,
            })
        })
        .transpose()?;
    let geometry = object
        .array("m_D65E1B08")?
        .iter()
        .map(|value| {
            let row = raw.required(value)?.require(0x2B388E5C)?;
            Ok(GeometrySample {
                flags: row.uint("m_ADEB87ED")?,
                increment: row.uint("m_2BFC6433")?,
                decrement: row.uint("m_CFB09B58")?,
            })
        })
        .collect::<Result<Box<[_]>, SourceError>>()?;
    Ok(Pose {
        samples,
        sample_count,
        flags: object.word("m_7EEFB57A")?,
        index: object.word("m_AE2D8911")?,
        animation_id: object.uint("m_DB11C2C0")?,
        field_e0d91786: object.uint("m_E0D91786")?,
        channels,
        geometry,
    })
}
fn scalar_curve<'a>(raw: &Raw<'a>, value: &'a Value) -> Result<Option<ScalarCurve>, SourceError> {
    raw.resolve(value)?
        .map(|object| {
            let object = object.require(0x0AB74EE9)?;
            let times = floats(object.field("m_4DC48800")?)?.into_boxed_slice();
            let values = floats(object.field("m_1EB5B02B")?)?.into_boxed_slice();
            if times.len() != values.len() {
                return Err(invalid("scalar curve width"));
            }
            Ok(ScalarCurve { times, values })
        })
        .transpose()
}
fn vector_curve<'a>(raw: &Raw<'a>, value: &'a Value) -> Result<Option<VectorCurve>, SourceError> {
    raw.resolve(value)?
        .map(|object| {
            let object = object.require(0x7645DFAE)?;
            let times = floats(object.field("m_4DC48800")?)?.into_boxed_slice();
            let values = vectors(object.field("m_1EB5B02B")?)?;
            if times.len() != values.len() {
                return Err(invalid("vector curve width"));
            }
            Ok(VectorCurve { times, values })
        })
        .transpose()
}
fn continuous<'a>(raw: &Raw<'a>, value: &'a Value) -> Result<Continuous, SourceError> {
    let object = raw.required(value)?.require(0xCE2BEF36)?;
    Ok(Continuous {
        key: object.number("m_584DEF6E")?,
        scalars: [
            scalar_curve(raw, object.field("m_3D2FFAAA")?)?,
            scalar_curve(raw, object.field("m_E6D1B317")?)?,
        ],
        vectors: [
            vector_curve(raw, object.field("m_F0192D16")?)?,
            vector_curve(raw, object.field("m_1BAAC6B0")?)?,
            vector_curve(raw, object.field("m_F87A1262")?)?,
            vector_curve(raw, object.field("m_B1D6793E")?)?,
        ],
        flags: object.uint("m_81A7BF86")?,
        fields: [
            object.float("m_B24BBCC9")?,
            object.float("m_9FEBF62F")?,
            object.float("m_E4ECFB3A")?,
        ],
    })
}

fn expand_descriptor<'a>(
    raw: &Raw<'a>,
    value: &'a Value,
    visiting: &mut Vec<usize>,
) -> Result<Value, SourceError> {
    if value.get("instance").is_some() {
        let Some(object) = raw.resolve(value)? else {
            return Ok(Value::Null);
        };
        if visiting.contains(&object.identity) {
            return Err(invalid("cyclic updater descriptor"));
        }
        visiting.push(object.identity);
        let output = expand_descriptor(raw, object.value, visiting);
        visiting.pop();
        return output;
    }
    match value {
        Value::Array(values) => values
            .iter()
            .map(|value| expand_descriptor(raw, value, visiting))
            .collect(),
        Value::Object(fields) => {
            let fields = fields
                .iter()
                .map(|(key, value)| Ok((key.clone(), expand_descriptor(raw, value, visiting)?)))
                .collect::<Result<Map<String, Value>, SourceError>>()?;
            Ok(Value::Object(fields))
        }
        value => Ok(value.clone()),
    }
}

struct Compiler<'a, 'b> {
    raw: &'a Raw<'b>,
    programs: Vec<Option<Program>>,
    program_ids: BTreeMap<usize, ProgramId>,
    conditions: Vec<Option<Condition>>,
    condition_ids: BTreeMap<usize, ConditionId>,
}
impl<'a, 'b> Compiler<'a, 'b> {
    fn program(&mut self, object: Object<'b>) -> Result<ProgramId, SourceError> {
        let object = object.require(0x7D00A73D)?;
        if let Some(&id) = self.program_ids.get(&object.identity) {
            return Ok(id);
        }
        let id = self.programs.len();
        self.program_ids.insert(object.identity, id);
        self.programs.push(None);
        let parameters = object
            .array("m_61EE7BBB")?
            .iter()
            .map(|value| {
                i16::try_from(integer(value)?).map_err(|_| invalid("native parameter map"))
            })
            .collect::<Result<Box<[_]>, _>>()?;
        let nodes = object
            .array("m_9B2111C5")?
            .iter()
            .map(|value| {
                self.raw
                    .resolve(value)?
                    .map(|node| self.node(node))
                    .transpose()
            })
            .collect::<Result<Box<[_]>, _>>()?;
        let animations = object
            .array("m_083DC038")?
            .iter()
            .map(|value| {
                let row = self.raw.required(value)?.require(0x65DD9C84)?;
                Ok(Animation {
                    key: row.number("m_584DEF6E")?,
                    resource: row.number("m_9FCB2C8A")?,
                    duration: row.float("m_D8514AD9")?,
                    movement_speed: row.float("m_38158126")?,
                    start: row.float("m_F81F4386")?,
                    field_8e406744: row.float("m_8E406744")?,
                    field_ae4326c3: row.float("m_AE4326C3")?,
                    flags: row.word("m_7EEFB57A")?,
                    index: row.word("m_AE2D8911")?,
                })
            })
            .collect::<Result<Box<[_]>, SourceError>>()?;
        let masks = object
            .array("m_FEAA968B")?
            .iter()
            .map(|value| {
                let row = self.raw.required(value)?.require(0x09D37AFA)?;
                Ok(floats(row.field("m_D229B093")?)?.into_boxed_slice())
            })
            .collect::<Result<Box<[_]>, SourceError>>()?;
        let mut byte_values = Vec::new();
        for value in object.array("m_551FFBBE")? {
            let row = self.raw.required(value)?.require(0x07439B62)?;
            byte_values.push((row.number("m_6DE8A8A1")?, row.byte("m_07DD813E")?));
        }
        let mut float_values = Vec::new();
        for value in object.array("m_36D4BC04")? {
            let row = self.raw.required(value)?.require(0x152ED1AE)?;
            float_values.push((row.number("m_6DE8A8A1")?, row.float("m_07DD813E")?));
        }
        let mut other_values: [Box<[(u64, u64)]>; 5] = std::array::from_fn(|_| Box::default());
        for (output, field) in other_values.iter_mut().zip([
            "m_43204987",
            "m_42F969E8",
            "m_3AB7C863",
            "m_F38A3248",
            "m_562D164B",
        ]) {
            *output = object
                .array(field)?
                .iter()
                .map(|value| {
                    let row = self.raw.required(value)?.require(0x9910B864)?;
                    Ok((row.number("m_6DE8A8A1")?, row.number("m_07DD813E")?))
                })
                .collect::<Result<Box<[_]>, SourceError>>()?;
        }
        self.programs[id] = Some(Program {
            parameters,
            nodes,
            animations,
            masks,
            byte_values: byte_values.into_boxed_slice(),
            float_values: float_values.into_boxed_slice(),
            other_values,
            duration: object.float("m_DA9AC56E")?,
            field_3224441d: object.float("m_3224441D")?,
            field_49251866: object.float("m_49251866")?,
        });
        Ok(id)
    }
    fn predicates(
        &mut self,
        object: Object<'b>,
        field: &'static str,
    ) -> Result<Box<[Option<ConditionId>]>, SourceError> {
        object
            .array(field)?
            .iter()
            .map(|value| {
                self.raw
                    .resolve(value)?
                    .map(|object| self.condition(object))
                    .transpose()
            })
            .collect()
    }
    fn condition(&mut self, object: Object<'b>) -> Result<ConditionId, SourceError> {
        if let Some(&id) = self.condition_ids.get(&object.identity) {
            return Ok(id);
        }
        let id = self.conditions.len();
        self.condition_ids.insert(object.identity, id);
        self.conditions.push(None);
        let kind = object.uint("m_0619C597")?;
        let condition = match (kind, object.class) {
            (5, 0x2E7923B6) => Condition::Scalar {
                value: object.float("m_07DD813E")?,
                operation: object.byte("m_D98CB73A")?,
                parameter: object.byte("m_42E1D14D")?,
            },
            (6, 0x3B6999CE) => Condition::Interval {
                bounds: vector(object.field("m_E370811F")?)?,
                outside: object.boolean("m_D98CB73A")?,
                parameter: object.byte("m_42E1D14D")?,
            },
            (8, 0x5FDDF6E9) => Condition::Alias {
                alias: object.number("m_F9C9453C")?,
                resolvable: object.boolean("m_33DCB4EB")?,
                invert: object.boolean("m_7C9BE696")?,
                parameter: object.byte("m_42E1D14D")?,
            },
            (9, 0xE80D2FA4) => Condition::Category {
                category: object.number("m_B97D8AD6")?,
                exact: object.boolean("m_E6B1633C")?,
                parameter: object.byte("m_42E1D14D")?,
            },
            (14, 0x14407FA5) => Condition::Composite {
                children: self.predicates(object, "m_265FA759")?,
                operation: object.word("m_19A51EF4")?,
            },
            (15, 0xBEA2287D) => Condition::Constant(object.byte("m_8F8C40E3")?),
            (25, 0x3471B703) => {
                let records = object
                    .array("m_9B2111C5")?
                    .iter()
                    .map(|value| {
                        let row = self.raw.required(value)?.require(0x9D5F65A4)?;
                        Ok(BooleanRecord {
                            operation: row.word("m_2021BF09")?,
                            invert: row.word("m_D15C1428")?,
                            lhs: row.short("m_68E291CA")?,
                            rhs: row.short("m_8C78136B")?,
                        })
                    })
                    .collect::<Result<Box<[_]>, SourceError>>()?;
                Condition::Boolean {
                    records,
                    leaves: self.predicates(object, "m_670E0FC5")?,
                    inverted_leaves: object.uint("m_7EA64E41")?,
                }
            }
            _ => {
                return Err(invalid(format!(
                    "unsupported native predicate kind{kind}/class{:08X}",
                    object.class
                )));
            }
        };
        self.conditions[id] = Some(condition);
        Ok(id)
    }
    fn node(&mut self, object: Object<'b>) -> Result<Node, SourceError> {
        let kind = match object.class {
            0x331B7B06 => NodeKind::Reference {
                alias: object.number("m_F9C9453C")?,
                parameter: object.byte("m_53A1B672")?,
                program: self
                    .raw
                    .resolve(object.field("m_EB45D767")?)?
                    .map(|program| self.program(program))
                    .transpose()?,
            },
            0x3C8FB392 => NodeKind::Sample {
                scale: object.float("m_D3E29FB8")?,
                bias: object.float("m_BF696542")?,
                animation: object.short("m_9D16E038")?,
                pose: object.short("m_DCE0A21F")?,
                auxiliary: object.short("m_76E8D211")?,
                count: object.byte("m_3A9A1E85")?,
                parameter: object.byte("m_BD479886")?,
                wrap: object.boolean("m_866D5A74")?,
                field_94024e3e: object.byte("m_94024E3E")?,
            },
            0x802BD6F1 => NodeKind::Grid {
                x: driver(self.raw, object.field("m_F0CF068D")?)?,
                y: driver(self.raw, object.field("m_8D244EC2")?)?,
                pose: object.short("m_DCE0A21F")?,
                width: object.byte("m_2EBCBB8F")?,
                height: object.byte("m_93AC562B")?,
            },
            0x4178508A => NodeKind::Scalar {
                children: bytes(object.field("m_540E2FC8")?)?,
                points: floats(object.field("m_0EC67F50")?)?.into_boxed_slice(),
                driver: driver(self.raw, object.field("m_3A5231AD")?)?,
                blend: object.boolean("m_5E009A60")?,
            },
            0x22A375E4 => NodeKind::Planar {
                children: bytes(object.field("m_540E2FC8")?)?,
                points: vectors(object.field("m_0EC67F50")?)?,
                x: driver(self.raw, object.field("m_F0CF068D")?)?,
                y: driver(self.raw, object.field("m_8D244EC2")?)?,
                blend: object.boolean("m_5E009A60")?,
            },
            0x1EA21567 => NodeKind::Ordered {
                children: bytes(object.field("m_540E2FC8")?)?,
                conditions: self.predicates(object, "m_CC732E55")?,
            },
            0x1AE85071 => NodeKind::DefaultMask {
                children: bytes(object.field("m_540E2FC8")?)?,
                conditions: self.predicates(object, "m_CC732E55")?,
                compensation: floats(object.field("m_AD727ACF")?)?.into_boxed_slice(),
                translation: floats(object.field("m_06F9AD88")?)?.into_boxed_slice(),
                mask: floats(object.field("m_50CDDF5B")?)?.into_boxed_slice(),
                first: object.short("m_2B52FB2D")?,
                last: object.short("m_4186C52A")?,
                translation_bone: object.short("m_897F0550")?,
                parameter: object.byte("m_05951CE7")?,
            },
            0x623B2B19 => NodeKind::Tag {
                tags: uints(object.field("m_9F7CA0BB")?)?.into_boxed_slice(),
                children: bytes(object.field("m_540E2FC8")?)?,
                spans: bytes(object.field("m_4D532CFC")?)?,
                transitions: object.array("m_53D9C839")?.to_vec().into_boxed_slice(),
                parameter: object.byte("m_E6058AAD")?,
            },
            0xAB7A5402 => NodeKind::Quantized {
                intervals: object
                    .array("m_26919CC6")?
                    .iter()
                    .map(|value| {
                        i8::try_from(integer(value)?).map_err(|_| invalid("quantized interval"))
                    })
                    .collect::<Result<Box<[_]>, _>>()?,
                children: bytes(object.field("m_540E2FC8")?)?,
                parameter: object.byte("m_A9B79DE6")?,
                span: object.byte("m_FEA5D1BB")?,
            },
            0x30C2E3AE => {
                let items = object
                    .array("m_C15DCB47")?
                    .iter()
                    .map(|value| {
                        let row = self.raw.required(value)?.require(0xD1019A10)?;
                        Ok(DirectionItem {
                            reference: vector(row.field("m_88E08995")?)?,
                            strength: row.float("m_85FAE8CB")?,
                            bone: row.word("m_0D38DEBA")? as i16,
                            reference_bone: row.word("m_7E257788")? as i16,
                        })
                    })
                    .collect::<Result<Box<[_]>, SourceError>>()?;
                NodeKind::Direction {
                    selected: object.byte("m_38CF6CD3")?,
                    items,
                    yaw: driver(self.raw, object.field("m_7F725CCF")?)?,
                    pitch: driver(self.raw, object.field("m_AC4426D3")?)?,
                }
            }
            0xD0275504 => NodeKind::Euler {
                selected: object.byte("m_38CF6CD3")?,
                bones: object
                    .array("m_D2169ABB")?
                    .iter()
                    .map(|value| {
                        Ok(
                            u16::try_from(number(value)?).map_err(|_| invalid("Euler bone"))?
                                as i16,
                        )
                    })
                    .collect::<Result<Box<[_]>, SourceError>>()?,
                rotations: vectors(object.field("m_4144C394")?)?,
                yaw: driver(self.raw, object.field("m_7F725CCF")?)?,
                pitch: driver(self.raw, object.field("m_AC4426D3")?)?,
                roll: driver(self.raw, object.field("m_26ED8CC3")?)?,
            },
            class => return Err(invalid(format!("unsupported compiled node {class:08X}"))),
        };
        let children = object
            .array("m_E5B53DFF")?
            .iter()
            .map(|value| {
                let row = self.raw.required(value)?.require(0x5A41BF8C)?;
                // An unstored inline DA6FFDEE is all zero (no initializers).
                let driver = self
                    .raw
                    .resolve(row.field("m_0F88291F")?)?
                    .map(|driver| driver.require(0xDA6FFDEE))
                    .transpose()?;
                let float = |name| driver.map_or(Ok(0.0), |driver| driver.float(name));
                Ok(Child {
                    curve: driver
                        .map_or(Ok(Vec::new()), |driver| floats(driver.field("m_E94F89B6")?))?
                        .into_boxed_slice(),
                    scale: float("m_0DEFD4FE")?,
                    bias: float("m_BD631144")?,
                    modifier: driver.map_or(Ok(0), |driver| driver.uint("m_4CDE1BE7"))?,
                    parameter: driver.map_or(Ok(0), |driver| driver.byte("m_E90BE025"))?,
                    scalar_mask: row.float("m_772299C4")?,
                    node: row.word("m_6FC4EE35")?,
                    mask: row.byte("m_A98213F3")?,
                    normal: row.boolean("m_DF9B3CD4")?,
                })
            })
            .collect::<Result<Box<[_]>, SourceError>>()?;
        Ok(Node { kind, children })
    }
}

fn validate_nodes(program: &Program, bones: usize, poses: usize) -> Result<(), SourceError> {
    for node in program.nodes.iter().flatten() {
        let check = |children: &[u8]| -> Result<(), SourceError> {
            if children
                .iter()
                .any(|&child| usize::from(child) >= program.nodes.len())
            {
                Err(invalid("compiled child index"))
            } else {
                Ok(())
            }
        };
        match &node.kind {
            NodeKind::Sample {
                animation, pose, ..
            } => {
                if *animation >= 0 && *animation as usize >= program.animations.len()
                    || *pose >= 0 && *pose as usize >= poses
                {
                    return Err(invalid("native sample row reference"));
                }
            }
            NodeKind::Grid {
                width,
                height,
                pose,
                ..
            } => {
                if *width == 0 || *height == 0 || *pose < 0 || *pose as usize >= poses {
                    return Err(invalid("native grid layout"));
                }
            }
            NodeKind::Scalar {
                children, points, ..
            } => {
                check(children)?;
                if children.len() != points.len() {
                    return Err(invalid("scalar selector width"));
                }
            }
            NodeKind::Planar {
                children, points, ..
            } => {
                check(children)?;
                if children.len() != points.len() {
                    return Err(invalid("planar selector width"));
                }
            }
            NodeKind::Ordered {
                children,
                conditions,
            } => {
                check(children)?;
                if children.len() != conditions.len() {
                    return Err(invalid("condition selector width"));
                }
            }
            NodeKind::DefaultMask {
                children,
                conditions,
                compensation,
                translation,
                mask,
                ..
            } => {
                check(children)?;
                if children.len() != conditions.len()
                    || children.len() != compensation.len()
                    || children.len() != translation.len()
                    || !mask.is_empty() && mask.len() != bones
                {
                    return Err(invalid("default selector width"));
                }
            }
            NodeKind::Tag { children, tags, .. } => {
                check(children)?;
                if children.len() != tags.len() {
                    return Err(invalid("tag selector width"));
                }
            }
            NodeKind::Quantized {
                children,
                intervals,
                ..
            } => {
                check(children)?;
                if intervals.len() != children.len() * 2 {
                    return Err(invalid("quantized selector width"));
                }
            }
            NodeKind::Direction { selected, .. } | NodeKind::Euler { selected, .. } => {
                check(&[*selected])?
            }
            NodeKind::Reference { .. } => (),
        }
        for child in node.children.iter() {
            if usize::from(child.node) >= program.nodes.len()
                || usize::from(child.mask) > program.masks.len()
                || child.parameter != 0 && child.curve.len() == 1
            {
                return Err(invalid("common child layout"));
            }
        }
        for mask in program.masks.iter() {
            if !mask.is_empty() && mask.len() != bones {
                return Err(invalid("program bone mask width"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_unsigned_values_do_not_pass_through_float() {
        assert_eq!(
            number(&json!({"uint": 0x0c80_0000_0000_01b7_u64})).unwrap(),
            0x0c80_0000_0000_01b7
        );
        assert_eq!(
            number(&json!("0x0C800000000001B7")).unwrap(),
            0x0c80_0000_0000_01b7
        );
        assert!(number(&json!(0.5)).is_err());
    }

    #[test]
    fn native_stored_pose_replaces_negative_scale_and_preserves_quaternion() {
        let pose = stored_pose(&json!([[0.0, 0.0, 0.0, 0.5], [2.0, 3.0, 4.0, -2.0]]), 1).unwrap();
        assert_eq!(pose[0].rotation, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(pose[0].scale, [1.0; 4]);
        assert_eq!(pose[0].translation, [2.0, 3.0, 4.0, 0.0]);
    }

    #[test]
    fn category_ancestry_is_actual_to_wanted_and_high_bit_is_exact_only() {
        let mut catalog = Catalog::default();
        catalog
            .categories
            .insert(0x0280_0000_0000_0003, Box::new([2, 1]));
        assert!(catalog.category_matches(0x0280_0000_0000_0001, 0x0280_0000_0000_0003, false));
        assert!(!catalog.category_matches(0x0280_0000_0000_0003, 0x0280_0000_0000_0001, false));
        assert!(!catalog.category_matches(0x0280_0000_0000_0001, 0x0280_0000_0000_0003, true));
        assert!(catalog.category_matches(0, 0, true));
        assert_eq!(logical_type(0x0040_0000_0000_0044), 0x021);
    }

    #[test]
    fn alias_predicate_keeps_native_byte_hashes_separate() {
        let value = json!({"class":"5FDDF6E9","fields":{"m_0619C597":8,"m_F9C9453C":{"uint":0},"m_33DCB4EB":{"uint":0},"m_7C9BE696":{"uint":1},"m_42E1D14D":{"uint":10}}});
        let values = [Some(value)];
        let raw = Raw(&values);
        let mut compiler = Compiler {
            raw: &raw,
            programs: Vec::new(),
            program_ids: BTreeMap::new(),
            conditions: Vec::new(),
            condition_ids: BTreeMap::new(),
        };
        let id = compiler.condition(raw.root().unwrap()).unwrap();
        assert!(matches!(
            compiler.conditions[id],
            Some(Condition::Alias {
                resolvable: false,
                invert: true,
                parameter: 10,
                ..
            })
        ));
    }
}
