//! `STU_43DB06B1`, winning registration 1706: seven volatile outputs,
//! a frozen property byte, and the placement search shared with its native
//! helpers BC65E0/BB6560/BC7FB0/BC3D20/BC45C0 (104319).
//!
//! This is not `STU_4C96470A`'s landing selector: that class has a separate
//! ground-walk/mover search and a different output block. Input m_6647ED22
//! freezes this selector's last result; it does not finish the state.

use super::*;
use lucy_physics::contact::{
    math::{TINY, Vec3, add, cross, dot, scale, sub},
    placement::selector_normalize as normalize,
};

#[derive(Clone, Copy, Debug)]
pub struct PlacementCast<'a> {
    pub start: Vec3,
    pub end: Vec3,
    pub radius: f32,
    pub profile: Option<u64>,
    pub ignore: &'a [u32],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacementHit {
    pub point: Vec3,
    pub normal: Vec3,
    pub entity: u32,
    /// Native scene-hit flags, not the triangle's material id.
    pub surface: u32,
    /// Original primitive hit fraction; never reconstructed from its point.
    pub fraction: f32,
    /// The contact world's proxy or the model part it met, for the ground
    /// query around it.
    pub shape: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct PlacementOverlap<'a> {
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
    pub profile: Option<u64>,
    pub ignore: &'a [u32],
}

/// The native retained block. Bit storage permits exact snapshot equality.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlacementResult {
    pub point: [u32; 3],
    pub normal: [u32; 3],
    pub tangent: [u32; 3],
    pub ray: [u32; 3],
    pub entity: u32,
    pub valid: bool,
    pub hit: bool,
}

const OUTPUTS: [&str; 7] = [
    "m_E94E5E01",
    "m_1EB0DDDA",
    "m_9AC8B314",
    "m_40191117",
    "m_A7A6FBE7",
    "m_B747F285",
    "m_68FB80DA",
];

/// The second output set, by the slot of the preview output each repeats:
/// the descriptor lists both in the same order (+0x1B8 to +0x1D8, +0x1F0 to
/// +0x210), and the graphs number their variables alike (#2478/#2479/#2480
/// and #14877/#2481/#2482). No graph sets the set's other fields.
const CONFIRMED: [(usize, &str); 4] = [
    (0, "m_2D3A077F"),
    (3, "m_5630ADFE"),
    (4, "m_1CFF6755"),
    (6, "m_3D226439"),
];

impl PlacementResult {
    pub(super) fn value(self, slot: usize) -> Value {
        let vector =
            |bits: [u32; 3]| Value::Vector(bits.map(|lane| f64::from(f32::from_bits(lane))));
        match slot {
            0 => vector(self.point),
            1 => Value::Bool(self.valid),
            2 => Value::Bool(self.hit),
            3 => vector(if self.hit { self.normal } else { [0; 3] }),
            4 => vector(if self.hit { self.tangent } else { [0; 3] }),
            5 => vector(if self.hit { self.ray } else { [0; 3] }),
            6 => Value::Entity(self.entity),
            _ => unreachable!("placement slot"),
        }
    }
}

/// Native BA60: the ray's perpendicular plane; BCB0: a tangent frame on
/// the hit plane. Both reject tiny/parallel inputs rather than invent axes.
fn frame(first: Vec3, second: Vec3, on_surface: bool) -> Option<[Vec3; 3]> {
    if dot(first, first) < TINY || dot(second, second) < TINY {
        return None;
    }
    let a = normalize(first);
    let b = normalize(second);
    if (dot(a, b).abs() - 1.0).abs() <= 1.192_092_9e-6 {
        return None;
    }
    let side = normalize(cross(b, a));
    Some(if on_surface {
        [side, b, normalize(cross(side, b))]
    } else {
        [side, normalize(cross(a, side)), a]
    })
}

fn offsets(radius: f32) -> [[f32; 2]; 5] {
    [
        [0.0, 0.0],
        [radius, 0.0],
        [0.0, radius],
        [-radius, 0.0],
        [0.0, -radius],
    ]
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn begin_placement(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let result = PlacementResult::default();
        self.state_mut(key).expect("placement state").kind =
            StateKind::Placement { frozen: 0, result };
        for (slot, name) in OUTPUTS.into_iter().enumerate() {
            self.bind_ray_output(key, node, name, slot as u8, result.value(slot), depth)?;
        }
        self.register_tick(key, self.machine.now_ms);
        self.update_placement(key, node)
    }

    /// `m_6647ED22`: the client's handler `0x7FF7897F9990` only sets the
    /// confirmation byte, which freezes the preview's outputs. The rest is
    /// the server's; no client code has it. [INFERENCE] as the placement
    /// prompt: once per begin, on the byte's 0 to 1 edge, the server
    /// searches the spot, writes it to the second output set ([`CONFIRMED`])
    /// and follows success, or follows rejection and writes nothing. All
    /// three users read `m_2D3A077F` behind the success plug as the place
    /// to spawn at (`0232` pos66, `026A` pos72, `1571` pos70 and pos91).
    pub(super) fn confirm_placement(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(State {
            active: true,
            kind: StateKind::Placement { frozen, .. },
            ..
        }) = self.state_mut(key)
        else {
            return Ok(());
        };
        if *frozen != 0 {
            return Ok(());
        }
        *frozen = 1;
        let mut confirmed = PlacementResult::default();
        if self
            .search_placement(key.instance, node, &mut confirmed)
            .is_none()
        {
            self.report(
                self.site(key.instance, node),
                Issue::UnsupportedField("placement selector confirmation query"),
            );
            return Ok(());
        }
        let plug = if confirmed.valid {
            for (slot, name) in CONFIRMED {
                self.put(key.instance, node, name, confirmed.value(slot))?;
            }
            "m_F6955E81"
        } else {
            "m_425337C6"
        };
        self.follow(key.instance, node, plug, Some(key), depth)?;
        Ok(())
    }

    pub(super) fn update_placement(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let Some(StateKind::Placement {
            frozen: 0,
            mut result,
        }) = self.state(key).map(|state| state.kind)
        else {
            return Ok(());
        };
        let old = result;
        if self
            .search_placement(key.instance, node, &mut result)
            .and_then(|()| self.override_placement(key.instance, node, &mut result))
            .is_none()
        {
            let site = self.site(key.instance, node);
            self.assume(
                site,
                "STU_43DB06B1 scene query",
                "keeps its last placement result",
            );
            return Ok(());
        }
        self.state_mut(key).expect("placement state").kind =
            StateKind::Placement { frozen: 0, result };
        for (slot, name) in OUTPUTS.into_iter().enumerate() {
            if result.value(slot) != old.value(slot) {
                self.set_ray_output(key, node, name, result.value(slot))?;
            }
        }
        Ok(())
    }

    fn placement_number(&mut self, id: u16, node: &Node, name: &str, default: f32) -> f32 {
        self.config_number(id, node, field(&node.fields, name))
            .map_or(default, |value| value as f32)
    }

    fn placement_vector(&mut self, id: u16, node: &Node, config: &Json) -> Vec3 {
        match self.evaluate_quietly(id, node, config) {
            Some(Value::Vector(value)) => value.map(|lane| lane as f32),
            _ => [0.0; 3],
        }
    }

    fn placement_flag(&mut self, id: u16, node: &Node, name: &str, default: bool) -> bool {
        if field(&node.fields, name).is_null() {
            return default;
        }
        self.evaluate_quietly(id, node, field(&node.fields, name))
            .map_or(default, |value| truthy(&value))
    }

    fn placement_ray(&mut self, id: u16, node: &Node, name: &str) -> (Vec3, Vec3, Vec3) {
        let config = field(&node.fields, name);
        let start = self.placement_vector(id, node, field(config, "m_11EFE48E"));
        let direction = self.placement_vector(id, node, field(config, "m_35961153"));
        let reference = self.placement_vector(id, node, field(config, "m_CDEB2148"));
        let length = self
            .config_number(id, node, field(config, "m_castLength"))
            .unwrap_or(0.0) as f32;
        (start, add(start, scale(direction, length)), reference)
    }

    fn placement_ignore(&mut self, id: u16, node: &Node) -> Vec<u32> {
        let mut ignore = Vec::new();
        for config in array_field(&node.fields, "m_ignoreEntities") {
            if let Some(Value::Entity(entity)) = self.evaluate_quietly(id, node, config) {
                if expr::valid_entity(entity) {
                    ignore.push(entity);
                }
            }
        }
        ignore
    }

    #[allow(clippy::too_many_arguments)] // Native cast inputs plus the VM graph site.
    pub(super) fn placement_cast(
        &mut self,
        id: u16,
        node: &Node,
        start: Vec3,
        end: Vec3,
        radius: f32,
        filter: &str,
        ignore: &[u32],
    ) -> Option<Option<PlacementHit>> {
        let profile = rays::profile(field(&node.fields, filter)).ok()?;
        let mut rejected = Vec::new();
        loop {
            let ignores = if rejected.is_empty() {
                ignore
            } else {
                rejected.as_slice()
            };
            let hit = self.world.map_rays()?.placement_cast(&PlacementCast {
                start,
                end,
                radius,
                profile,
                ignore: ignores,
            })?;
            let Some(hit) = hit else {
                return Some(None);
            };
            if hit.entity == 0 || self.placement_admits(id, node, filter, hit.entity)? {
                return Some(Some(hit));
            }
            if rejected.is_empty() {
                rejected.extend_from_slice(ignore);
            }
            rejected.push(hit.entity);
        }
    }

    pub(super) fn placement_admits(
        &mut self,
        id: u16,
        node: &Node,
        name: &str,
        entity: u32,
    ) -> Option<bool> {
        let config = field(&node.fields, name);
        let filter = targets::BodyFilter::read(
            config,
            &[
                "m_C1903771",
                "m_condition",
                "m_9C7BD8B8",
                "m_B486603E",
                "m_8B2A4DF3",
            ],
        )
        .ok()?;
        let masks = expr::FilterMasks::words(config);
        if masks.passes_none() {
            return Some(false);
        }
        let site = self.site(id, node);
        let word = self.world.entity_filter_flags(site, entity)?;
        let friendly = if masks.relations() {
            let owner = self
                .world
                .related_entity(site, EntityRelation::Owner, site.entity)
                .filter(|&owner| expr::valid_entity(owner))
                .unwrap_or(site.entity);
            let bodies = self.world.target_candidates(site)?;
            let source = bodies
                .iter()
                .find(|body| body.entity == owner || body.controller == Some(owner))?;
            let target = bodies.iter().find(|body| body.entity == entity)?;
            source.entity == target.entity || (source.team.is_some() && source.team == target.team)
        } else {
            false
        };
        if !masks.passes(word, friendly, site.entity == entity) {
            return Some(false);
        }
        self.filter_admits(id, node, config, &filter, entity).ok()
    }

    fn search_placement(
        &mut self,
        id: u16,
        node: &Node,
        result: &mut PlacementResult,
    ) -> Option<()> {
        let (origin, end, reference) = self.placement_ray(id, node, "m_75198C98");
        let direction = sub(end, origin);
        let Some(basis) = frame(direction, reference, false) else {
            return Some(());
        };
        let ignore = self.placement_ignore(id, node);
        let retry = self.placement_number(id, node, "m_3E5E2DDF", 0.0);
        let tries = if retry.abs() <= f32::EPSILON { 1 } else { 5 };
        result.hit = false;
        result.valid = false;
        for (index, [x, y]) in offsets(retry).into_iter().take(tries).enumerate() {
            let offset = add(scale(basis[0], x), scale(basis[1], y));
            if index != 0 && dot(offset, offset) < TINY {
                continue;
            }
            let start = add(origin, offset);
            let finish = add(end, offset);
            let hit = self.placement_cast(id, node, start, finish, 0.0, "m_E727F099", &ignore)?;
            if index == 0 {
                result.ray = hit.map_or(finish, |hit| hit.point).map(f32::to_bits);
            }
            if index == 0 && hit.is_some() {
                result.hit = true;
            }
            let Some(hit) = hit else {
                continue;
            };
            if !self.placement_surface(id, node, start, hit, reference, result, &ignore)? {
                continue;
            }
            if !self.placement_support(id, node, result, &ignore)? {
                continue;
            }
            if !self.placement_clear(id, node, result, &ignore)? {
                continue;
            }
            if !self.placement_sight(id, node, result, &ignore)? {
                continue;
            }
            if !self.placement_flag(id, node, "m_C0E3DB94", true) {
                continue;
            }
            result.valid = true;
            result.hit = true;
            break;
        }
        Some(())
    }

    /// Slot16's optional second ray changes the preview's geometry and the
    /// first-ray point, but not the valid byte computed by BC65E0. It starts
    /// at the body's drawn place (`STU_0BA27A07`), so it is only looks.
    fn override_placement(
        &mut self,
        id: u16,
        node: &Node,
        result: &mut PlacementResult,
    ) -> Option<()> {
        if !field(&node.fields, "m_D14637AE").is_null() {
            let ignore = self.placement_ignore(id, node);
            let (start, end, reference) = self.placement_ray(id, node, "m_D14637AE");
            let mut second = PlacementResult::default();
            let hit = self.placement_cast(id, node, start, end, 0.0, "m_E727F099", &ignore)?;
            let found = match hit {
                Some(hit) => {
                    self.placement_surface(id, node, start, hit, reference, &mut second, &ignore)?
                }
                None => false,
            };
            result.ray = hit.map_or(end, |hit| hit.point).map(f32::to_bits);
            if found {
                result.point = second.point;
                result.normal = second.normal;
                result.tangent = second.tangent;
                result.entity = second.entity;
            }
            if hit.is_some() {
                result.hit = true;
            }
        }
        Some(())
    }

    #[allow(clippy::too_many_arguments)] // BC7FB0 geometry inputs and retained output block.
    fn placement_surface(
        &mut self,
        id: u16,
        node: &Node,
        start: Vec3,
        hit: PlacementHit,
        reference: Vec3,
        result: &mut PlacementResult,
        ignore: &[u32],
    ) -> Option<bool> {
        let slope = self.placement_vector(id, node, field(&node.fields, "m_6E501A38"));
        if dot(slope, slope) >= TINY {
            let angle = self
                .placement_number(id, node, "m_5EF7CDF0", 10.0)
                .to_radians()
                .cos();
            if dot(hit.normal, normalize(slope)).abs() < angle {
                return Some(false);
            }
        }
        let tangent = self.placement_vector(id, node, field(&node.fields, "m_7BA28FCB"));
        let Some(basis) =
            frame(tangent, hit.normal, true).or_else(|| frame(reference, hit.normal, true))
        else {
            return Some(false);
        };
        let radius = self.placement_number(id, node, "m_BA42208A", 0.0);
        let angle = self
            .placement_number(id, node, "m_EDAC6F89", 10.0)
            .to_radians()
            .cos();
        let allowance = self.placement_number(id, node, "m_B4BC74F6", 0.05);
        for [x, y] in offsets(radius).into_iter().skip(1) {
            let offset = add(scale(basis[0], x), scale(basis[2], y));
            let end = add(add(scale(sub(hit.point, start), 1.05), start), offset);
            let Some(edge) =
                self.placement_cast(id, node, start, end, 0.0, "m_E727F099", ignore)?
            else {
                return Some(false);
            };
            if dot(edge.normal, hit.normal).abs() < angle
                && dot(hit.normal, sub(edge.point, hit.point)) > allowance
            {
                return Some(false);
            }
        }
        result.point = hit.point.map(f32::to_bits);
        result.normal = normalize(hit.normal).map(f32::to_bits);
        result.tangent = normalize(basis[2]).map(f32::to_bits);
        result.entity = hit.entity;
        Some(true)
    }

    fn placement_support(
        &mut self,
        id: u16,
        node: &Node,
        result: &mut PlacementResult,
        ignore: &[u32],
    ) -> Option<bool> {
        let normal = normalize(result.normal.map(f32::from_bits));
        let tangent = normalize(result.tangent.map(f32::from_bits));
        if dot(normal, normal) < TINY || dot(tangent, tangent) < TINY {
            return Some(false);
        }
        let side = cross(normal, tangent);
        if dot(side, side) < TINY {
            return Some(false);
        }
        let side = normalize(side);
        let radius = self.placement_number(id, node, "m_379A1F36", 0.0);
        if radius.abs() <= f32::EPSILON {
            return Some(false);
        }
        let up = self.placement_number(id, node, "m_DD8CAB8A", 0.1);
        let down = self.placement_number(id, node, "m_5EE0FF8C", 0.2);
        let sweep = self.placement_number(id, node, "m_B4A3F217", 0.2) * 0.5;
        let point = result.point.map(f32::from_bits);
        let allow = self.placement_flag(id, node, "m_B0E70994", false);
        for [x, y] in offsets(radius) {
            let start = add(
                add(add(scale(tangent, y), scale(side, x)), point),
                scale(normal, up),
            );
            let end = sub(start, scale(normal, down));
            let Some(hit) =
                self.placement_cast(id, node, start, end, sweep, "m_castFilter", ignore)?
            else {
                return Some(false);
            };
            if !allow && hit.surface & 0x10000 != 0 {
                return Some(false);
            }
            if hit.entity != 0
                && !field(&node.fields, "m_5210E68D").is_null()
                && !self.placement_admits(id, node, "m_5210E68D", hit.entity)?
            {
                return Some(false);
            }
        }
        if self.placement_flag(id, node, "m_6D4225CA", false) {
            if let Some(hit) = self.world.map_rays()?.placement_cast(&PlacementCast {
                start: add(point, scale(normal, 0.15)),
                end: point,
                radius: 0.0,
                profile: Some(0x0690_0000_0000_0016),
                ignore: &[],
            })? {
                result.point = hit.point.map(f32::to_bits);
            }
        }
        Some(true)
    }

    fn placement_clear(
        &mut self,
        id: u16,
        node: &Node,
        result: &PlacementResult,
        ignore: &[u32],
    ) -> Option<bool> {
        let point = result.point.map(f32::from_bits);
        let normal = result.normal.map(f32::from_bits);
        let radius = self.placement_number(id, node, "m_D72E09E7", 0.0);
        let height = self.placement_number(id, node, "m_C72356CD", 0.0);
        let a = add(add(scale(normal, radius), point), scale(normal, 0.05));
        let b = add(scale(normal, (height - radius * 2.0).max(0.0)), a);
        let profile = rays::profile(field(&node.fields, "m_castFilter")).ok()?;
        let mut ignore = ignore.to_vec();
        loop {
            let hit = self
                .world
                .map_rays()?
                .placement_overlap(&PlacementOverlap {
                    a,
                    b,
                    radius,
                    profile,
                    ignore: &ignore,
                })?;
            let Some(entity) = hit else {
                return Some(true);
            };
            if entity == 0 {
                return Some(false);
            }
            if !self.placement_overlap_ignored(id, node, entity)? {
                return Some(false);
            }
            ignore.push(entity);
        }
    }

    fn placement_overlap_ignored(&mut self, id: u16, node: &Node, entity: u32) -> Option<bool> {
        let site = self.site(id, node);
        if self.world.placement_overlap_ignored(site, entity)? {
            return Some(true);
        }
        let excluded = self
            .evaluate_quietly(id, node, field(&node.fields, "m_D9336668"))
            .unwrap_or(Value::Null);
        let values = match &excluded {
            Value::Array(values) => values.as_slice(),
            value => std::slice::from_ref(value),
        };
        for value in values {
            if let Value::Asset(tag) = value {
                if self.world.has_target_tag(site, entity, *tag)? {
                    return Some(true);
                }
            }
        }
        Some(false)
    }

    fn placement_sight(
        &mut self,
        id: u16,
        node: &Node,
        result: &PlacementResult,
        ignore: &[u32],
    ) -> Option<bool> {
        let target = match self.evaluate_quietly(id, node, field(&node.fields, "m_7B516E05")) {
            Some(Value::Entity(entity)) if expr::valid_entity(entity) => entity,
            _ => return Some(true),
        };
        let site = self.site(id, node);
        let hardpoint = field(field(&node.fields, "m_658EE179"), "m_hardPoint")
            .as_str()
            .and_then(lucy_core::guid::parse_guid);
        let normal = result.normal.map(f32::from_bits);
        let end = self
            .world
            .placement_sight_target(site, target, hardpoint, normal)?;
        let point = result.point.map(f32::from_bits);
        let start = add(point, scale(normal, 0.05));
        let profile = rays::profile(field(&node.fields, "m_7E4EC483"))
            .ok()?
            .or(rays::profile(field(&node.fields, "m_castFilter")).ok()?);
        let alternate = self.placement_flag(id, node, "m_F9882DD7", false);
        for profile in [
            profile,
            Some(if alternate {
                0x0690_0000_0000_0016
            } else {
                0x0690_0000_0000_00C9
            }),
        ] {
            let mut ignore = ignore.to_vec();
            let hit = self.world.map_rays()?.placement_cast(&PlacementCast {
                start,
                end,
                radius: 0.0,
                profile,
                ignore: &ignore,
            })?;
            if let Some(hit) = hit {
                if hit.entity != target {
                    return Some(false);
                }
                ignore.push(target);
            }
            if self
                .world
                .map_rays()?
                .placement_cast(&PlacementCast {
                    start: end,
                    end: start,
                    radius: 0.0,
                    profile,
                    ignore: &ignore,
                })?
                .is_some()
            {
                return Some(false);
            }
        }
        Some(true)
    }
}
