//! The shockwave `STUStatescriptStateShockwave` (`STU_01D67FA0`;
//! Doomfist's slam `0B27` st44): a wave that grows to its radius, hitting
//! the bodies it reaches, and then finishes the state.
//!
//! Client (image base 0x7FF788F10000): the begin `0x7FF789BA2510` sets the
//! wave's reach (state `+660`) to 0 and, unless `m_04F3240D` holds, sends
//! the wave once (`0x7FF789BBD0D0`). The update `0x7FF789BA5270`
//! evaluates the radius `m_6A79BD98` and `m_speed`: the wave takes
//! `radius / max(speed, 1e-5)` seconds to reach its radius, no time when
//! `m_3418CEA4` holds; its reach is that share of the radius (all of it
//! when the time is under 0.1 ms). While the seconds since the begin
//! (`0x7FF78AA81D10`, ms × 0.001) are fewer it sends the wave again; after,
//! it sends it once more when `m_3418CEA4` holds and finishes the state
//! (`0x7FF78AA812E0`). The update also runs in the begin's frame, after
//! the begin has begun the subgraph's states (slot 14 runs from the
//! frame's update list): the owner's client never shows `0B27` st44 at the
//! end of the frame it begins in (df10 s1 `cp10_slam`, frame 6761), and
//! the slam's ModifyHealth st42 must be running when the wave's hits come
//! in. A host with flag `0x400` at `+792` never sends or finishes it (not
//! modelled).
//!
//! Sending the wave (`0x7FF789BBD0D0`), only with an output array
//! `m_8A2905A0`:
//!
//! - Its shape (`0x7FF789BA9A80`): the centre `m_05BE62DD` (a world point
//!   without the entity `m_8DCA77B6`), the flat direction `(sin y, 0,
//!   cos y)` of the yaw `m_D45E22FA` in degrees, the cosine of half the
//!   angle `m_A30B383E`, the reach as its radius, and an inner radius
//!   `reach - m_2C434213` when that is set. The shape test
//!   `0x7FF789B9E660` is flat for a wave (`+0x4D`): every body is tested
//!   at the centre's height, whatever its own ([`WaveShape::meets`]). The
//!   bodies it finds (`0x7FF789BBACF0`) pass its filter `m_filter`.
//! - Each such body not in the array yet: with `m_95FFC3C5`, the sight
//!   line `0x7FF789BB3570` from `m_D59188D5` (ray profile of
//!   `m_3D667CE3`, without the sweep, the given point or the side rays)
//!   must see it, keeping where its clear ray met the body; then the ground
//!   walk: with `m_7A61C4A9`, from that point back to the sight line's
//!   origin over the ground (`0x7FF789BAC810`,
//!   [`lucy_physics::mover::ground_walk`], drop `m_FF3B7DF2`, climb
//!   `m_E81B2985`, probe `m_525E5A40`, the sample rays with the ray
//!   profile of `m_9A8CA980`); without it, a walk over the navigation
//!   voxels (`0x7FF78A61A9D0`), which the server doesn't have.
//! - The hits are added to the array after the bodies it held
//!   (`0x7FF789AF3D70`, ordered by `m_43478CAD` when it is not 0), which is
//!   written when there are new ones or it has no value. The subgraph's
//!   ModifyHealth (`0B27` st42) strikes each body that comes in.
//!
//! The timed form `m_04F3240D` (Reinhardt's Earthshatter `00BE` st0) has its
//! own front in place of the sight line and the walk: `vm/wave_front.rs`.
//! Of the others the server runs the form Doomfist's slam has
//! (`m_7A61C4A9`, `m_95FFC3C5`, no entity, no rewind `m_1C2A9945`, order
//! 0); any other form with an array hits nothing, recorded as an assumption
//! naming the field. Its sight line casts rays 2
//! and 3 of a TrackTargets' (0.3 and 0.6 of the body's height) for the
//! client's hardpoint ray first, recorded as an assumption. Meteor Strike's
//! (`0C51` st9) and Wrecking Ball's (`160A` st9) waves have no array.

use super::{
    rays,
    targets::{BodyFilter, Gap, TAG_LISTS, is_set},
    *,
};
use lucy_physics::mover::ground_walk::GroundWalk;

pub(super) const CLASS: &str = "STUStatescriptStateShockwave";
const FOUND: &str = "m_8A2905A0";
const TIMED: &str = "m_04F3240D";
/// The ray profile of the ground walk's first and last casts
/// (`0016.097`, `0x7FF789BAC810`).
const WALK_PROFILE: u64 = 0x0690_0000_0000_0016;
/// Fields a form the server runs leaves unset.
const UNMODELLED: &[&str] = &["m_8DCA77B6", "m_1C2A9945", "m_43478CAD"];
/// Fields a form the server runs sets.
const REQUIRED: &[&str] = &["m_7A61C4A9", "m_95FFC3C5"];

/// The ring segment a wave stands in at a reach.
pub(super) struct WaveShape {
    pub(super) centre: [f64; 3],
    /// Its flat unit heading.
    pub(super) direction: [f64; 3],
    /// The cosine of half its angle.
    cos: f64,
    reach: f64,
    inner: f64,
}

impl WaveShape {
    /// Whether the wave is at `body` (`0x7FF789B9E660`), seen from above:
    /// the body's circle meets the disc of the reach, isn't within the
    /// inner radius, and lies ahead: on the wave's middle line, or its
    /// nearest point to that line within the angle.
    fn meets(&self, body: &TargetCandidate) -> bool {
        let [ahead_x, _, ahead_z] = self.direction;
        let x = body.feet[0] - self.centre[0];
        let z = body.feet[2] - self.centre[2];
        let distance = x.hypot(z);
        let deep = self.inner - body.radius.max(body.height * 0.5);
        if distance > self.reach + body.radius || distance < deep {
            return false;
        }
        let along = (x * ahead_x + z * ahead_z).clamp(-self.reach, self.reach);
        let off = [along * ahead_x - x, along * ahead_z - z];
        let gap = off[0].hypot(off[1]);
        let near = if gap > body.radius {
            let share = body.radius / gap;
            [x + off[0] * share, z + off[1] * share]
        } else if along > 0.0 {
            return true;
        } else {
            [along * ahead_x, along * ahead_z]
        };
        let length = near[0].hypot(near[1]);
        // The client's direction of a point at the centre.
        let [x, z] = if length > 0.0 {
            near.map(|lane| lane / length)
        } else {
            [0.0, 1.0]
        };
        x * ahead_x + z * ahead_z >= self.cos
    }
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn begin_shockwave(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        if self.wave_flag(key.instance, node, TIMED) {
            self.begin_front(key, node);
        } else {
            self.send_wave(key, node, 0.0)?;
        }
        self.register_tick(key, self.machine.now_ms);
        // The update after the subgraph's begins, which are queued too.
        self.post(key.instance, Event::Timer(key.raw, 0))
    }

    /// The wave grows and is sent, or has reached its radius: the state
    /// finishes.
    pub(super) fn update_shockwave(&mut self, key: StateKey) -> Result<(), InitFault> {
        let Some(state) = self.state(key) else {
            return Ok(());
        };
        let start_ms = state.start_ms;
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("shockwave");
        if self.wave_flag(id, node, TIMED) {
            return self.update_front(key, node);
        }
        let [radius, seconds] = self.wave_time(id, node);
        let instant = self.wave_flag(id, node, "m_3418CEA4");
        let elapsed = self.machine.now_ms.saturating_sub(start_ms) as f32 * 0.001;
        let share = if seconds <= 0.000_1 {
            1.0
        } else {
            elapsed / seconds
        };
        let reach = f64::from(share.clamp(0.0, 1.0) * radius);
        if elapsed < seconds {
            return self.send_wave(key, node, reach);
        }
        if instant {
            self.send_wave(key, node, reach)?;
        }
        self.post(id, Event::Finish(key.raw))
    }

    /// The wave's radius, and how long it takes to reach it.
    pub(super) fn wave_time(&mut self, id: u16, node: &Node) -> [f32; 2] {
        let mut float = |name| {
            self.evaluate(id, node, field(&node.fields, name), None)
                .map_or(0.0, |value| expr::to_float(&value) as f32)
        };
        let radius = float("m_6A79BD98");
        let speed = float("m_speed").max(0.000_01);
        if self.wave_flag(id, node, "m_3418CEA4") {
            [radius, 0.0]
        } else {
            [radius, radius / speed]
        }
    }

    pub(super) fn wave_flag(&mut self, id: u16, node: &Node, name: &str) -> bool {
        !field(&node.fields, name).is_null()
            && self
                .evaluate(id, node, field(&node.fields, name), None)
                .is_some_and(|value| truthy(&value))
    }

    /// The hit pass (see the module notes) at `reach`: the new hits added
    /// to the output array.
    fn send_wave(&mut self, key: StateKey, node: &Node, reach: f64) -> Result<(), InitFault> {
        let id = key.instance;
        let Some(found) = self.wave_found(id, node) else {
            return Ok(());
        };
        let hits = self.wave_hits(id, node, reach, &found);
        self.add_hits(id, node, found, hits)
    }

    /// The output array and what it holds; none: the wave has none, and
    /// hits nothing.
    pub(super) fn wave_found(&mut self, id: u16, node: &Node) -> Option<Found> {
        let output = match expr::lvalue(field(&node.fields, FOUND)) {
            Ok(Some(output)) => source_key(id, output),
            Ok(None) => return None,
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return None;
            }
        };
        let current = self.machine.value(output, None);
        Some(Found {
            output,
            unset: current == Value::Null,
            items: match current {
                Value::Array(items) => items,
                _ => Vec::new(),
            },
        })
    }

    /// The hits added after what the array holds, or the assumption naming
    /// the field of a form the server can't run.
    pub(super) fn add_hits(
        &mut self,
        id: u16,
        node: &Node,
        mut found: Found,
        hits: Result<Vec<u32>, &'static str>,
    ) -> Result<(), InitFault> {
        let hits = match hits {
            Ok(hits) => hits,
            Err(name) => {
                self.assume(
                    self.site(id, node),
                    &format!("{CLASS} {name}"),
                    "hits nothing",
                );
                return Ok(());
            }
        };
        if hits.is_empty() && !found.unset {
            return Ok(());
        }
        found.items.extend(hits.into_iter().map(Value::Entity));
        self.write(found.output, Value::Array(found.items))
    }

    /// A finite number field; 0 when unset.
    pub(super) fn wave_number(
        &mut self,
        id: u16,
        node: &Node,
        name: &'static str,
    ) -> Result<f64, &'static str> {
        match field(&node.fields, name) {
            Json::Null => Ok(0.0),
            config => self
                .evaluate_quietly(id, node, config)
                .map(|value| expr::to_float(&value))
                .filter(|value| value.is_finite())
                .ok_or(name),
        }
    }

    pub(super) fn wave_shape(
        &mut self,
        id: u16,
        node: &Node,
        reach: f64,
    ) -> Result<WaveShape, &'static str> {
        let centre = match self.evaluate_quietly(id, node, field(&node.fields, "m_05BE62DD")) {
            Some(Value::Vector(centre)) => centre,
            _ => return Err("m_05BE62DD"),
        };
        let yaw = self.wave_number(id, node, "m_D45E22FA")?.to_radians();
        let half = (self.wave_number(id, node, "m_A30B383E")? * 0.5).to_radians();
        let inner = if is_set(field(&node.fields, "m_2C434213")) {
            (reach - self.wave_number(id, node, "m_2C434213")?).max(0.0)
        } else {
            0.0
        };
        Ok(WaveShape {
            centre,
            direction: [yaw.sin(), 0.0, yaw.cos()],
            cos: half.cos(),
            reach,
            inner,
        })
    }

    /// The bodies in the wave's shape that its filter passes and `found`
    /// doesn't hold, in the world's order.
    pub(super) fn wave_bodies(
        &mut self,
        id: u16,
        node: &Node,
        shape: &WaveShape,
        found: &Found,
    ) -> Result<Vec<TargetCandidate>, &'static str> {
        let config = field(&node.fields, "m_filter");
        let filter = BodyFilter::read(
            config,
            &["m_condition", TAG_LISTS[0], TAG_LISTS[1], TAG_LISTS[2]],
        )?;
        let bodies = self
            .passing_bodies(self.site(id, node), &filter)
            .map_err(gap_field)?;
        let mut passed = Vec::new();
        for body in bodies {
            if !found.holds(body.entity)
                && shape.meets(&body)
                && self
                    .filter_admits(id, node, config, &filter, body.entity)
                    .map_err(gap_field)?
            {
                passed.push(body);
            }
        }
        Ok(passed)
    }

    /// The bodies the wave hits now that `found` doesn't hold, in the
    /// world's order; or the field of a form the server can't run.
    fn wave_hits(
        &mut self,
        id: u16,
        node: &Node,
        reach: f64,
        found: &Found,
    ) -> Result<Vec<u32>, &'static str> {
        let fields = &node.fields;
        if let Some(name) = UNMODELLED.iter().find(|name| is_set(field(fields, name))) {
            return Err(name);
        }
        if let Some(name) = REQUIRED.iter().find(|name| !is_set(field(fields, name))) {
            return Err(name);
        }
        let site = self.site(id, node);
        let shape = self.wave_shape(id, node, reach)?;
        let candidates = self.wave_bodies(id, node, &shape, found)?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let sight = self.sight(id, node, shape.centre)?;
        let ray_profile = match field(fields, "m_9A8CA980") {
            Json::Null => None,
            filter => rays::profile(filter).map_err(|_| "m_9A8CA980")?,
        };
        let drop = self.wave_number(id, node, "m_FF3B7DF2")?;
        let climb = self.wave_number(id, node, "m_E81B2985")?;
        let probe = self.wave_number(id, node, "m_525E5A40")?;
        let map = self.world.map_rays().ok_or("m_95FFC3C5")?;
        let mut hits = Vec::new();
        for body in candidates {
            let Some(from) = sight.seen_point(map, &body).ok_or("m_95FFC3C5")? else {
                continue;
            };
            let walk = GroundWalk {
                feet: body.feet,
                from,
                to: sight.origin,
                drop,
                climb,
                probe,
            };
            if self
                .world
                .ground_walk(site, &walk, Some(WALK_PROFILE), ray_profile)
                .ok_or("m_7A61C4A9")?
            {
                hits.push(body.entity);
            }
        }
        self.assume(
            site,
            &format!("{CLASS} m_95FFC3C5 hardpoints"),
            "rays to 0.3 and 0.6 of the height, no hardpoint 0DC0.0001/01CD",
        );
        Ok(hits)
    }
}

/// A wave's output array, as read before a hit pass.
pub(super) struct Found {
    output: VarKey,
    unset: bool,
    items: Vec<Value>,
}

impl Found {
    fn holds(&self, entity: u32) -> bool {
        self.items.contains(&Value::Entity(entity))
    }
}

fn gap_field(gap: Gap) -> &'static str {
    match gap {
        Gap::Field(name) | Gap::Filter(name) => name,
        Gap::NoBodies => "bodies",
    }
}
