//! The scalar placement probes used by the authored Ice Wall graph.
//!
//! 104319 client winners 1705/1704 bind four/two volatile scalar outputs.
//! Their genuine computations are BAF450 (opposed horizontal rays) and
//! BAEDF0 (five vertical rays). Neither is an overlap or a capsule sweep.
//! Client slot51 is inherited/false: the server input/completion scheduling
//! is established by 0622's authored C721B06C -> 9B77AA38 chain, not by a
//! shipped implementation of that server input. Geometry and arithmetic below
//! are from the genuine client output producers, not pillar creation rules.

use super::*;
use lucy_physics::contact::math::{Vec3, add, scale};

const EXTENT_OUTPUTS: [&str; 4] = ["m_4A2BA527", "m_182435FB", "m_1B038F02", "m_2B8E9543"];
const HEIGHT_OUTPUTS: [&str; 2] = ["m_0F7C3861", "m_179FED70"];
const MINIMUM: f32 = 0.004;

fn outputs(node: &Node) -> &'static [&'static str] {
    if node.class == "STU_6C7C71D8" {
        &EXTENT_OUTPUTS
    } else {
        &HEIGHT_OUTPUTS
    }
}

/// BAF450: N heights in [lower, max(reach, lower + .004)), first along
/// direction, then its negation. The authored AB733228 is evaluated by the
/// client, but its result is overwritten before the sampling loop.
pub(super) fn probe_extents(
    position: Vec3,
    direction: Vec3,
    lower: f32,
    reach: f32,
    samples: i32,
    mut cast: impl FnMut(Vec3, Vec3) -> Option<Option<f32>>,
) -> Option<[f32; 4]> {
    let lower = lower.max(MINIMUM);
    let reach = reach.max(MINIMUM);
    let upper = reach.max(lower + MINIMUM);
    let mut values = [reach, 0.0, reach, 0.0];
    for side in 0..2 {
        let direction = if side == 0 {
            direction
        } else {
            direction.map(|lane| -lane)
        };
        if samples > 0 {
            let inverse = 1.0_f32 / samples as f32;
            let span = upper - lower;
            for sample in 0..samples {
                // Keep the client's separate multiply/multiply/add order.
                let height = ((sample as f32 * inverse) * span) + lower;
                let start = add(position, scale([0.0, 1.0, 0.0], height));
                let end = add(start, scale(direction, reach));
                let distance = cast(start, end)?.map_or(reach, |fraction| reach * fraction);
                values[side * 2] = values[side * 2].min(distance);
                values[side * 2 + 1] = values[side * 2 + 1].max(distance);
            }
        }
    }
    values[1] = values[1].max(values[0]);
    values[3] = values[3].max(values[2]);
    Some(values)
}

/// BAEDF0: center, +X, -X, +Z, -Z, each offset by width / 2.
/// Direction is evaluated by the client but overwritten with these axes.
/// A hit contributes fraction * upper, NOT lower + fraction * (upper-lower).
pub(super) fn probe_heights(
    position: Vec3,
    width: f32,
    lower: f32,
    upper: f32,
    mut cast: impl FnMut(Vec3, Vec3) -> Option<Option<f32>>,
) -> Option<[f32; 4]> {
    let mut values = [upper, lower, 0.0, 0.0];
    for axis in [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
    ] {
        let offset = axis.map(|lane| (width * lane) / 2.0);
        let start = add(add(offset, position), scale([0.0, 1.0, 0.0], lower));
        let end = add(start, scale([0.0, 1.0, 0.0], upper - lower));
        let distance = cast(start, end)?.map_or(upper, |fraction| fraction * upper);
        values[0] = values[0].min(distance);
        values[1] = values[1].max(distance);
    }
    values[1] = values[0].max(values[1]);
    Some(values)
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn begin_placement_probe(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        self.state_mut(key).expect("placement probe").kind =
            StateKind::PlacementProbe { values: [0; 4] };
        for (slot, name) in outputs(node).iter().enumerate() {
            self.bind_ray_output(key, node, name, slot as u8, Value::Float(0.0), depth)?;
        }
        self.register_tick(key, self.machine.now_ms);
        Ok(())
    }

    pub(super) fn update_placement_probe(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        self.refresh_placement_probe(key, node).map(|_| ())
    }

    /// Recompute with this input's variables before notifying the next probe.
    /// Unavailable geometry is not a successful completion.
    pub(super) fn input_placement_probe(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        if let Some(values) = self.refresh_placement_probe(key, node)? {
            // [INFERENCE] The authoritative input is not shipped. Preserve
            // this successful measurement before following completion:
            // 0622 ends its preview scope before the pillar actions read it.
            // Native ordinary End/cancel only unlinks; it does not bake.
            for (slot, name) in outputs(node).iter().enumerate() {
                if let Some(target) = self.output_key(key.instance, node, name) {
                    self.write(target, Value::Float(f64::from(values[slot])))?;
                }
            }
            self.follow(key.instance, node, "m_9B77AA38", Some(key), depth)?;
        }
        Ok(())
    }

    fn refresh_placement_probe(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<Option<[f32; 4]>, InitFault> {
        let Some(StateKind::PlacementProbe { values: old }) =
            self.state(key).map(|state| state.kind)
        else {
            return Ok(None);
        };
        let Some(values) = self.search_placement_probe(key.instance, node) else {
            self.assume(
                self.site(key.instance, node),
                &format!("{} placement probe", node.class),
                "keeps its last outputs and does not complete an input",
            );
            return Ok(None);
        };
        let bits = values.map(f32::to_bits);
        self.state_mut(key).expect("placement probe").kind =
            StateKind::PlacementProbe { values: bits };
        for (slot, name) in outputs(node).iter().enumerate() {
            if old[slot] != bits[slot] {
                self.set_ray_output(key, node, name, Value::Float(f64::from(values[slot])))?;
            }
        }
        Ok(Some(values))
    }

    fn search_placement_probe(&mut self, id: u16, node: &Node) -> Option<[f32; 4]> {
        let position = self.probe_vector(id, node, "m_position", [0.0; 3]);
        let direction = self.probe_vector(id, node, "m_direction", [1.0, 0.0, 0.0]);
        let lower = self.probe_number(id, node, "m_FE7D7AE1");
        let upper = self.probe_number(id, node, "m_AB733228");
        if node.class == "STU_6C7C71D8" {
            let reach = self.probe_number(id, node, "m_8CAE4EBD");
            let samples = self.probe_number(id, node, "m_692B766F") as i32;
            // `upper` is deliberately unused: BAF450 overwrites this value.
            probe_extents(position, direction, lower, reach, samples, |start, end| {
                self.probe_fraction(id, node, start, end)
            })
        } else {
            let width = self.probe_number(id, node, "m_width");
            probe_heights(position, width, lower, upper, |start, end| {
                self.probe_fraction(id, node, start, end)
            })
        }
    }

    fn probe_number(&mut self, id: u16, node: &Node, name: &str) -> f32 {
        self.config_number(id, node, field(&node.fields, name))
            .unwrap_or(0.0) as f32
    }

    fn probe_vector(&mut self, id: u16, node: &Node, name: &str, default: Vec3) -> Vec3 {
        match self.evaluate_quietly(id, node, field(&node.fields, name)) {
            Some(Value::Vector(value)) => value.map(|lane| lane as f32),
            _ => default,
        }
    }

    fn probe_fraction(
        &mut self,
        id: u16,
        node: &Node,
        start: Vec3,
        end: Vec3,
    ) -> Option<Option<f32>> {
        self.placement_cast(id, node, start, end, 0.0, "m_castFilter", &[])
            .map(|hit| hit.map(|hit| hit.fraction))
    }
}
