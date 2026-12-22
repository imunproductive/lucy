//! A match's breakable map props: their zones' durability and the map-global
//! alive bits the clients draw them by (`lucy_assets` `map_breakables`, refs
//! report `MapShots-BreakableNative.md`).
//!
//! The clients make most of these props themselves and break them only when
//! the server clears their bits in the world frame's channel 5
//! ([`MapBreakableState::alive`]). An intact prop's shapes are the scene's
//! ([`crate::scene_assets`]): the movers and the shots meet them until their
//! zone breaks.
//!
//! [INFERENCE, approved policy] What damages a zone is the direct hit's
//! physical impact (`PhysicalImpact`), by the arithmetic the client uses for
//! the props it breaks by itself (`0x7FF78A9CBF70`). No path was found by
//! which retail's server damages the others; the health damage of a hit is
//! not it. A `clientOnly` prop is each client's own: the server neither
//! damages it nor has shapes for it.

use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::Path,
    sync::Arc,
};

use lucy_core::guid::parse_guid;
use lucy_physics::contact::math::ContactFrame;
use lucy_script::weapons::PhysicalImpact;
use lucy_wire::entity::{MapBits, MapByte};
use serde::Deserialize;

use crate::map_areas::{ModelShape, RawModelShape};

const FILE: &str = "game_map_breakables_174.json";

/// The entity id of a prop the clients make: this with its client id.
const CLIENT_ENTITY: u32 = 0xC000_0000;

/// Whether `entity` is a prop that only the clients make.
pub(crate) fn client_made(entity: u32) -> bool {
    entity & CLIENT_ENTITY == CLIENT_ENTITY
}

/// Every map's breakable props.
#[derive(Debug)]
pub(crate) struct MapBreakables {
    maps: HashMap<u64, Arc<[Prop]>>,
}

#[derive(Debug)]
pub(crate) struct Prop {
    pub(crate) entity: u32,
    pub(crate) raycast_receiver: u64,
    pub(crate) frame: ContactFrame,
    pub(crate) scale: [f32; 3],
    /// Zero, or the identifier the game mode must list for it to be there.
    identifier: u64,
    bit_base: usize,
    broken: bool,
    client_only: bool,
    invulnerable: bool,
    model: Arc<Model>,
}

#[derive(Debug)]
struct Model {
    /// The shapes of a prop the clients make; a server placeable's are its
    /// body's ([`crate::map_areas::PlaceableBody`]).
    parts: Vec<ModelShape>,
    zones: Vec<Zone>,
    node_zones: HashMap<u32, usize>,
}

#[derive(Debug, Deserialize)]
struct Zone {
    health: i16,
    threshold: i16,
    invulnerable: bool,
    /// Whether it breaks with its parent.
    propagate: bool,
    parent: Option<usize>,
}

#[derive(Deserialize)]
struct RawFile {
    maps: HashMap<String, Vec<RawProp>>,
    models: HashMap<String, RawModel>,
}

#[derive(Deserialize)]
struct RawProp {
    placeable: u32,
    client_id: u16,
    model: String,
    identifier: String,
    bit_base: u16,
    position: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
    broken: bool,
    client_only: bool,
    invulnerable: bool,
    raycast_receiver: String,
}

#[derive(Deserialize)]
struct RawModel {
    zones: Vec<Zone>,
    node_zones: HashMap<u32, usize>,
    #[serde(default)]
    parts: Vec<RawModelShape>,
}

impl Prop {
    pub(crate) fn parts(&self) -> &[ModelShape] {
        &self.model.parts
    }
}

impl MapBreakables {
    pub(crate) fn load(data: &Path) -> io::Result<Self> {
        let path = data.join(FILE);
        let bytes = fs::read(&path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        Self::read(&bytes)
    }

    fn read(bytes: &[u8]) -> io::Result<Self> {
        let invalid =
            |error: String| io::Error::new(io::ErrorKind::InvalidData, format!("{FILE}: {error}"));
        let guid = |text: &str| parse_guid(text).ok_or_else(|| invalid(format!("GUID {text}")));
        let file: RawFile =
            serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
        let models = file
            .models
            .into_iter()
            .map(|(key, raw)| {
                let count = raw.zones.len();
                let parents = raw.zones.iter().filter_map(|zone| zone.parent);
                if raw
                    .node_zones
                    .values()
                    .copied()
                    .chain(parents)
                    .any(|zone| zone >= count)
                {
                    return Err(invalid(format!("model {key}: a zone out of range")));
                }
                let parts = raw
                    .parts
                    .into_iter()
                    .map(RawModelShape::read)
                    .collect::<Result<_, _>>()
                    .map_err(|error| invalid(format!("model {key}: {error}")))?;
                let model = Model {
                    parts,
                    zones: raw.zones,
                    node_zones: raw.node_zones,
                };
                Ok((key, Arc::new(model)))
            })
            .collect::<io::Result<HashMap<_, _>>>()?;
        let maps = file
            .maps
            .into_iter()
            .map(|(map, props)| {
                let props = props
                    .into_iter()
                    .map(|raw| {
                        let model = models
                            .get(&raw.model)
                            .ok_or_else(|| invalid(format!("no model {}", raw.model)))?;
                        // The channel numbers the bytes with 8 bits.
                        let bit_base = usize::from(raw.bit_base);
                        if bit_base + model.zones.len() > 256 * 8 {
                            return Err(invalid(format!("map {map}: bit {bit_base}")));
                        }
                        Ok(Prop {
                            entity: match raw.client_id {
                                0 => 0x8000_0000 | raw.placeable,
                                id => CLIENT_ENTITY | u32::from(id),
                            },
                            raycast_receiver: guid(&raw.raycast_receiver)?,
                            frame: ContactFrame {
                                translation: raw.position,
                                rotation: raw.rotation,
                            },
                            scale: raw.scale,
                            identifier: guid(&raw.identifier)?,
                            bit_base,
                            broken: raw.broken,
                            client_only: raw.client_only,
                            invulnerable: raw.invulnerable,
                            model: Arc::clone(model),
                        })
                    })
                    .collect::<io::Result<_>>()?;
                Ok((guid(&map)?, props))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self { maps })
    }

    /// A match's props as its map starts: those without an identifier or
    /// with one of the mode's `identifiers`. The bits are the whole map's.
    pub(crate) fn prepare(&self, map: u64, identifiers: &BTreeSet<u64>) -> MapBreakableState {
        let props = self
            .maps
            .get(&map)
            .map_or_else(|| Arc::from([]), Arc::clone);
        let bits = props
            .iter()
            .map(|prop| prop.bit_base + prop.model.zones.len())
            .max()
            .unwrap_or(0);
        // `0x7FF78AA50330` fills whole bytes: gaps and padding are alive.
        let alive = MapByte {
            value: u8::MAX,
            changed: 1,
        };
        let mut bytes = vec![alive; bits.div_ceil(8)];
        let mut there = HashMap::new();
        let mut zones = Vec::with_capacity(props.len());
        for (index, prop) in props.iter().enumerate() {
            if prop.identifier == 0 || identifiers.contains(&prop.identifier) {
                there.insert(prop.entity, index);
            }
            zones.push(
                prop.model
                    .zones
                    .iter()
                    .enumerate()
                    .map(|(number, zone)| {
                        if prop.broken {
                            let bit = prop.bit_base + number;
                            bytes[bit / 8].value &= !(1 << (bit % 8));
                        }
                        // The bit is clear, yet the client's destruction
                        // refuses such a zone, whose shapes stay.
                        let stands = !prop.broken
                            || prop.invulnerable
                            || zone.invulnerable
                            || zone.health == 0;
                        ZoneState {
                            durability: if stands { zone.health } else { 0 },
                            stands,
                            parts: Vec::new(),
                        }
                    })
                    .collect(),
            );
        }
        MapBreakableState {
            props,
            there,
            zones,
            bytes,
            revision: 1,
        }
    }
}

/// One match's breakable props.
#[derive(Debug)]
pub(crate) struct MapBreakableState {
    props: Arc<[Prop]>,
    /// The props in this mode, by entity.
    there: HashMap<u32, usize>,
    /// Each prop's zones, as `props`.
    zones: Vec<Vec<ZoneState>>,
    bytes: Vec<MapByte>,
    /// Counts the breaks from 1, the map as it starts.
    revision: u64,
}

#[derive(Debug)]
struct ZoneState {
    durability: i16,
    stands: bool,
    /// What its break changes.
    parts: Vec<ZonePart>,
}

/// One of the scene's model query parts, and whether it is on now or, in a
/// zone's list, once the zone broke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ZonePart {
    pub(crate) group: usize,
    pub(crate) part: u32,
    pub(crate) on: bool,
}

impl MapBreakableState {
    /// The props whose shapes the scene must make: those only the clients
    /// make, but not each client's own.
    pub(crate) fn client_made(&self) -> impl Iterator<Item = &Prop> + '_ {
        self.props.iter().filter(|prop| {
            client_made(prop.entity) && !prop.client_only && self.there.contains_key(&prop.entity)
        })
    }

    fn zone_of(&self, entity: u32, node: u32) -> Option<(usize, usize)> {
        let prop = *self.there.get(&entity)?;
        let zone = *self.props[prop].model.node_zones.get(&node)?;
        Some((prop, zone))
    }

    /// Give the zone of an entity's node a part that its break changes; the
    /// part as it is now.
    pub(crate) fn register(&mut self, entity: u32, node: u32, broken: ZonePart) -> ZonePart {
        let whole = ZonePart {
            on: !broken.on,
            ..broken
        };
        let Some((prop, zone)) = self.zone_of(entity, node) else {
            return whole;
        };
        let zone = &mut self.zones[prop][zone];
        zone.parts.push(broken);
        if zone.stands { whole } else { broken }
    }

    /// The map's alive bits, for every client from its join on.
    pub(crate) fn alive(&self) -> Option<MapBits<'_>> {
        (!self.bytes.is_empty()).then_some(MapBits {
            revision: self.revision,
            since: 0,
            bytes: &self.bytes,
        })
    }

    /// A direct hit on an entity's node: damage its zone and return what
    /// every zone it broke changes.
    ///
    /// `0x7FF78A9CBF70`: a severity below the zone's changes nothing, nor
    /// does one on a broken or invulnerable zone. The magnitude, truncated
    /// to a signed 16-bit number, breaks the zone when it reaches the
    /// durability left, else is taken off it. The client queues no impact
    /// without a magnitude (`0x7FF789A37B70`).
    pub(crate) fn impact(
        &mut self,
        entity: u32,
        node: u32,
        impact: PhysicalImpact,
    ) -> Vec<ZonePart> {
        let mut changed = Vec::new();
        let Some((prop, zone)) = self.zone_of(entity, node) else {
            return changed;
        };
        let placed = &self.props[prop];
        let authored = &placed.model.zones[zone];
        let state = &mut self.zones[prop][zone];
        if impact.magnitude == 0.0
            || placed.client_only
            || placed.invulnerable
            || authored.invulnerable
            || state.durability == 0
            || impact.severity < i32::from(authored.threshold)
        {
            return changed;
        }
        let amount = truncated(impact.magnitude) as i16;
        if state.durability > amount {
            state.durability = state.durability.wrapping_sub(amount);
            return changed;
        }
        // The zone, then the child zones that break with their parent
        // (`0x7FF78A9CC110`); a broken or invulnerable one stops there.
        let mut breaking = vec![zone];
        while let Some(zone) = breaking.pop() {
            let zones = &placed.model.zones;
            let state = &mut self.zones[prop][zone];
            if state.durability == 0 || zones[zone].invulnerable {
                continue;
            }
            state.durability = 0;
            state.stands = false;
            changed.append(&mut state.parts);
            let bit = placed.bit_base + zone;
            self.revision += 1;
            self.bytes[bit / 8].value &= !(1 << (bit % 8));
            self.bytes[bit / 8].changed = self.revision;
            breaking.extend(
                (0..zones.len())
                    .filter(|&child| zones[child].parent == Some(zone) && zones[child].propagate),
            );
        }
        tracing::debug!(
            target: "lucy::hits",
            "map prop {entity:08X} node {node} broke: {} shapes changed",
            changed.len()
        );
        changed
    }
}

/// `cvttss2si`: truncated, and `i32::MIN` for a number out of range.
fn truncated(value: f32) -> i32 {
    if (-2_147_483_648.0..2_147_483_648.0).contains(&value) {
        value as i32
    } else {
        i32::MIN
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const MAP: u64 = 0x0800_0000_0000_02AF;
    const ENTITY: u32 = 0xC000_0323;

    fn hit(magnitude: f32, severity: i32) -> PhysicalImpact {
        PhysicalImpact {
            magnitude,
            severity,
        }
    }

    /// One prop on bits 11 to 14: zone 0 with children 1 and 2 (2 stays
    /// when its parent breaks), zone 1 with child 3; and a second prop of
    /// the model on bits 27 to 30 that needs identifier 42.
    fn fixture() -> Value {
        let prop = |placeable: u32, client: u16, identifier: &str, bit: u16| {
            json!({
                "placeable": placeable, "client_id": client, "model": "M", "identifier": identifier,
                "bit_base": bit, "position": [6.2, 0.0, 60.5], "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0], "broken": false, "client_only": false,
                "invulnerable": false, "raycast_receiver": "0x0000000000000000",
            })
        };
        let zone = |health: i16, threshold: i16, propagate: bool, parent: Option<usize>| {
            json!({"health": health, "threshold": threshold, "invulnerable": false,
                "propagate": propagate, "parent": parent})
        };
        json!({
            "maps": {"0x08000000000002AF": [
                prop(1073, 803, "0x0000000000000000", 11),
                prop(1074, 804, "0x0C00000000000042", 27),
            ]},
            "models": {"M": {
                "zones": [zone(200, 11, true, None), zone(25, 3, true, Some(0)),
                    zone(10, 0, false, Some(0)), zone(1, 0, true, Some(1))],
                "node_zones": {"10": 0, "11": 0, "20": 1, "21": 1, "30": 2, "40": 3},
                "parts": [{"kind": "sphere", "category": 128, "node": 21, "mask": 65535,
                    "material": 0, "surface_flags": 0, "center": [0.0, 0.0, 0.0], "radius": 1.0}],
            }},
        })
    }

    /// A part that goes with its zone, or `appears` in its place.
    fn part(part: u32, appears: bool) -> ZonePart {
        ZonePart {
            group: 4,
            part,
            on: appears,
        }
    }

    fn prepared(file: &Value) -> MapBreakableState {
        MapBreakables::read(&serde_json::to_vec(file).unwrap())
            .unwrap()
            .prepare(MAP, &BTreeSet::new())
    }

    fn durability(state: &MapBreakableState) -> Vec<i16> {
        state.zones[0].iter().map(|zone| zone.durability).collect()
    }

    fn bytes(state: &MapBreakableState) -> Vec<(u8, u64)> {
        state
            .alive()
            .unwrap()
            .bytes
            .iter()
            .map(|byte| (byte.value, byte.changed))
            .collect()
    }

    #[test]
    fn a_zone_takes_impacts_of_its_severity_until_it_breaks() {
        let mut state = prepared(&fixture());
        assert_eq!(state.register(ENTITY, 21, part(7, false)), part(7, true));
        assert_eq!(state.register(ENTITY, 21, part(8, true)), part(8, false));
        assert!(state.impact(ENTITY, 21, hit(24.9, 2)).is_empty());
        assert_eq!(durability(&state), [200, 25, 10, 1]);
        assert!(state.impact(ENTITY, 21, hit(24.9, 3)).is_empty());
        assert_eq!(durability(&state), [200, 1, 10, 1]);
        // Neither no magnitude, nor another prop's node, nor no node.
        for (entity, node, magnitude) in [(ENTITY, 21, 0.0), (ENTITY, 0, 9.0), (0, 21, 9.0)] {
            assert!(state.impact(entity, node, hit(magnitude, 99)).is_empty());
        }
        assert_eq!(state.alive().unwrap().revision, 1);
        // It breaks with its child 3: bits 12 and 14.
        assert_eq!(
            state.impact(ENTITY, 21, hit(1.0, 3)),
            [part(7, false), part(8, true)]
        );
        assert_eq!(durability(&state), [200, 0, 10, 0]);
        assert_eq!(
            bytes(&state),
            [(0xFF, 1), (0b1010_1111, 3), (0xFF, 1), (0xFF, 1)]
        );
        // A broken zone takes nothing more.
        assert!(state.impact(ENTITY, 21, hit(100.0, 99)).is_empty());
        assert_eq!(state.alive().unwrap().revision, 3);
    }

    #[test]
    fn a_parent_takes_the_children_that_break_with_it_and_no_invulnerable_zone() {
        let mut state = prepared(&fixture());
        for (node, number) in [(10, 0), (21, 1), (30, 2), (40, 3)] {
            state.register(ENTITY, node, part(number, false));
        }
        let mut gone = state.impact(ENTITY, 11, hit(200.0, 11));
        gone.sort_unstable_by_key(|gone| gone.part);
        assert_eq!(gone, [0, 1, 3].map(|number| part(number, false)));
        assert_eq!(durability(&state), [0, 0, 10, 0]);
        assert_eq!(bytes(&state)[1].0, 0b1010_0111);
        // Zone 1 invulnerable: it stays, and its child with it.
        let mut file = fixture();
        file["models"]["M"]["zones"][1]["invulnerable"] = json!(true);
        let mut state = prepared(&file);
        assert!(state.impact(ENTITY, 21, hit(100.0, 99)).is_empty());
        state.impact(ENTITY, 10, hit(200.0, 11));
        assert_eq!(durability(&state), [0, 25, 10, 1]);
        // An invulnerable prop, and each client's own, take nothing.
        for flag in ["invulnerable", "client_only"] {
            let mut file = fixture();
            file["maps"]["0x08000000000002AF"][0][flag] = json!(true);
            let mut state = prepared(&file);
            assert!(state.impact(ENTITY, 10, hit(200.0, 11)).is_empty());
            assert_eq!(durability(&state), [200, 25, 10, 1]);
            assert_eq!(
                state.client_made().count(),
                usize::from(flag == "invulnerable")
            );
        }
    }

    /// The signed 16-bit arithmetic of `0x7FF78A9CBF70` on zone 1's 25.
    #[test]
    fn an_impact_is_a_truncated_signed_short() {
        for (magnitude, left) in [
            (-10.9, 35),
            (65_537.0, 24),
            (32_768.0, -32_743),
            (f32::NAN, 25),
            (f32::INFINITY, 25),
            (2_147_483_648.0, 25),
        ] {
            let mut state = prepared(&fixture());
            state.impact(ENTITY, 20, hit(magnitude, 3));
            assert_eq!(durability(&state)[1], left, "{magnitude}");
        }
    }

    #[test]
    fn a_mode_has_its_props_on_the_whole_maps_bits() {
        let props = MapBreakables::read(&serde_json::to_vec(&fixture()).unwrap()).unwrap();
        let mut without = props.prepare(MAP, &BTreeSet::new());
        let mut with = props.prepare(MAP, &BTreeSet::from([0x0C00_0000_0000_0042]));
        assert_eq!(without.client_made().count(), 1);
        assert_eq!(with.client_made().count(), 2);
        assert_eq!(bytes(&without), bytes(&with));
        without.impact(ENTITY + 1, 20, hit(25.0, 3));
        assert_eq!(bytes(&without)[3], (0xFF, 1));
        with.impact(ENTITY + 1, 20, hit(25.0, 3));
        assert_eq!(bytes(&with)[3], (0b1010_1111, 3));
        // The next match of the map starts whole; a map without props has
        // no bits.
        assert_eq!(bytes(&props.prepare(MAP, &BTreeSet::new())), [(0xFF, 1); 4]);
        assert!(props.prepare(1, &BTreeSet::new()).alive().is_none());
    }

    #[test]
    fn a_prop_placed_broken_starts_without_its_breakable_shapes() {
        let mut file = fixture();
        file["maps"]["0x08000000000002AF"][0]["broken"] = json!(true);
        file["models"]["M"]["zones"][1]["invulnerable"] = json!(true);
        let mut state = prepared(&file);
        assert_eq!(bytes(&state)[..2], [(0xFF, 1), (0b1000_0111, 1)]);
        assert_eq!(durability(&state), [0, 25, 0, 0]);
        // Node 10's zone is gone, node 21's invulnerable, node 99 on none.
        for (node, whole) in [(10, false), (21, true), (99, true)] {
            for appears in [false, true] {
                assert_eq!(
                    state.register(ENTITY, node, part(0, appears)),
                    part(0, appears != whole)
                );
            }
        }
    }
}
