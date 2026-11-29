//! Build-104319 Biped3P terrain/trajectory producers.
//!
//! B237E0 consumes the PREVIOUS ground sample through B24EE0 before locomotion,
//! then runs B1E7F0, B1DA00 and B1D9C0. These independent retained records belong
//! in the caller's current/record snapshots; this module does not own a world,
//! frame clock, request bank, or movement history. See LiveHeroPoseTerrain.md.

use lucy_simd::{reciprocal_estimate, reciprocal_sqrt_estimate};

use super::{angles, math};

pub type Vector = [f32; 4];
const UP: Vector = [0.0, 1.0, 0.0, 0.0];
const EPS: f32 = 0.000_119_209_29;
const NORMAL_MIN: f32 = 1.175_494_4e-36;
const AIR_FLAGS: u32 = 0x0080_000c;

fn min(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}
fn max(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}
fn clamp01(x: f32) -> f32 {
    max(min(x, 1.0), 0.0)
}
fn add(a: Vector, b: Vector) -> Vector {
    core::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: Vector, b: Vector) -> Vector {
    core::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: Vector, x: f32) -> Vector {
    a.map(|v| v * x)
}
fn dot(a: Vector, b: Vector) -> f32 {
    (a[1] * b[1] + a[0] * b[0]) + a[2] * b[2]
}
#[expect(
    clippy::eq_op,
    reason = "Native SIMD cross product retains the W-lane subtraction and its non-finite propagation"
)]
fn cross(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
        a[3] * b[3] - a[3] * b[3],
    ]
}
fn reciprocal(x: f32) -> f32 {
    let r = reciprocal_estimate(x);
    (2.0 - x * r) * r
}
fn inverse_length_squared(n: f32) -> f32 {
    let r = reciprocal_sqrt_estimate(n);
    (3.0 - (r * r) * n) * (r * 0.5)
}
fn native_length(v: Vector) -> f32 {
    let n = dot(v, v);
    if n <= NORMAL_MIN {
        0.0
    } else {
        n * inverse_length_squared(n)
    }
}
fn finite_xyz(v: Vector) -> bool {
    v[..3].iter().all(|x| x.is_finite())
}

/// Already resolved native movement getters, not raw encrypted/local storage.
/// Position is B72A50, velocity B73D60, quaternion B72760. In particular velocity
/// includes the native parent contribution; the adapter must not rotate it twice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementInput {
    pub quaternion: Vector,
    pub position: Vector,
    pub velocity: Vector,
    pub flags: u32,
    pub time_scale: f32,
    pub parent: u32,
    /// Raw mover+148, distinct from B73D60's world velocity Y.
    pub stored_vertical_velocity: f32,
    /// Mover+24; B1E7F0 multiplies this by -10, independently of time scale.
    pub gravity_scale: f32,
    /// Mover+268, including the 0x80/surface2..5 airborne-flag exception.
    pub surface_type: u8,
}

/// Complete nonempty AA65110 query packet emitted by these producers.
/// The source's three reference/ignore arrays are EMPTY, callback is absent,
/// maximum hit fraction is one. No caster/parent exclusion is added here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCast {
    pub start: Vector,
    pub end: Vector,
    pub filter: SceneFilter,
    pub shape: CastShape,
    pub maximum_fraction: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneFilter {
    /// Query+0/+2: shape owner mask and category; packed dword10810018.
    pub owner_mask: u16,
    pub category: u16,
    /// Query+4 signed group and query+6/+7 traversal bytes.
    pub group: i16,
    pub traversal_layers: u8,
    pub filter_mode: u8,
    pub entity_include: u64,
    pub entity_exclude: u64,
    /// Query+24, deliberately E000, NOT the ordinary weapon/mover flags.
    pub model_flags: u16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastShape {
    /// Query+1184. Preserve this discriminator at the adapter boundary.
    pub native_kind: u32,
    /// Query+1152 is the zero shape vector; physics forwarding uses its first
    /// lane as radius. Query+1136/+1168 are null shape/support pointers and
    /// +1176 is zero support-point count. This is not a mover-capsule sweep.
    pub radius: f32,
    pub extents: Vector,
    pub support_point_count: u32,
    pub scale: f32,
    /// AA6D1D0's physics-forwarding scalar+84 (bits3BA3D70A).
    pub physics_margin: f32,
}

impl SceneCast {
    pub const FILTER: SceneFilter = SceneFilter {
        owner_mask: 0x18,
        category: 0x1081,
        group: 0,
        traversal_layers: 0x0f,
        filter_mode: 0,
        entity_include: 0x0001_0000_0000_0000,
        entity_exclude: 0,
        model_flags: 0xe000,
    };
    pub fn point(start: Vector, end: Vector) -> Self {
        Self {
            start,
            end,
            filter: Self::FILTER,
            maximum_fraction: 1.0,
            shape: CastShape {
                native_kind: 2,
                radius: 0.0,
                extents: [0.0; 4],
                support_point_count: 0,
                scale: 1.0,
                physics_margin: f32::from_bits(0x3ba3_d70a),
            },
        }
    }
}

/// AA65110's closest result, retaining the actual native hit properties.
/// native_properties is the WHOLE dword at hit+60, not a fabricated material
/// lookup: B1FA40 rejects bit00010000, whereas ground sampling does not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneHit {
    pub position: Vector,
    pub normal: Vector,
    pub entity: u64,
    pub fraction: f32,
    pub shape_index: i32,
    pub subshape: i16,
    pub native_properties: u32,
}

/// The adapter must perform both native physics-world and model-scene portions
/// with the packet's filters and nearest-hit ordering. An unavailable query is
/// an error, never a manufactured miss. Native absence of a scene is represented
/// separately by `None` at the producer call, not by a dummy implementation.
pub trait SceneQueries {
    type Error;
    fn cast(&mut self, query: &SceneCast) -> Result<Option<SceneHit>, Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirConfig {
    /// B1BB80 squares the first two authored values before storing them.
    pub velocity_error_squared: f32,
    pub position_error_squared: f32,
    pub vertical_endpoint_error: f32,
    pub planar_endpoint_error: f32,
}
impl AirConfig {
    pub const NATIVE_DEFAULT: Self = Self {
        velocity_error_squared: f32::from_bits(0x3d23_d70b),
        position_error_squared: f32::from_bits(0x3b23_d70b),
        vertical_endpoint_error: 0.25,
        planar_endpoint_error: 0.5,
    };
    pub fn authored(
        velocity_error: f32,
        position_error: f32,
        vertical_endpoint_error: f32,
        planar_endpoint_error: f32,
    ) -> Self {
        Self {
            velocity_error_squared: velocity_error * velocity_error,
            position_error_squared: position_error * position_error,
            vertical_endpoint_error,
            planar_endpoint_error,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundConfig {
    pub enabled: bool,
    pub radius: f32,
    pub lower: f32,
    pub upper: f32,
    pub add_selected_translation: bool,
    pub retain_on_miss: bool,
    /// Descriptor+8 and+12, stored separately at updater+2528/+2532.
    pub normal_strength: f32,
    pub smoothing_rate: f32,
}
impl GroundConfig {
    pub const DISABLED: Self = Self {
        enabled: false,
        radius: 0.0,
        lower: -0.25,
        upper: 0.5,
        add_selected_translation: false,
        retain_on_miss: false,
        normal_strength: 1.0,
        smoothing_rate: f32::MAX,
    };
    /// B21E40 only enables sampling when upper+EPS>lower; B1BA40 then clamps.
    pub fn authored(
        radius: f32,
        lower: f32,
        upper: f32,
        add_selected_translation: bool,
        retain_on_miss: bool,
        normal_strength: f32,
        smoothing_rate: f32,
    ) -> Self {
        Self {
            enabled: upper + EPS > lower,
            radius: max(min(radius, 2.0), 0.0),
            lower: min(lower, -0.25),
            upper: max(upper, 0.5),
            add_selected_translation,
            retain_on_miss,
            normal_strength: clamp01(normal_strength),
            smoothing_rate: max(0.0, smoothing_rate),
        }
    }
}

/// The caller retains previous movement/category state. No duplicate transition
/// detector or request selector is hidden in this record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirUpdateFacts {
    pub previous_flags: u32,
    pub previous_vertical_velocity: f32,
    /// Actual B237E0 category transition into028:01E3 with descriptor+24 enabled.
    pub reset_on_category: bool,
    /// Descriptor air config+24/+25, not guessed jump/ability classifications.
    pub reset_on_vertical_transition: bool,
    pub reset_on_previous_flag_10: bool,
    /// Selected request-set+224, used by the NEXT ground producer.
    pub selected_request_translation: Vector,
    pub air_config: AirConfig,
    pub ground_config: GroundConfig,
}

/// Native updater+2304, with offsets in comments. Scratch vectors are initialized
/// to zero only to make construction safe: inactive native getters never expose
/// them, and B1D560 writes all of them before use. They are not a rest/ground fallback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirPrediction {
    pub axis: Vector,                   // +0
    pub origin: Vector,                 // +16
    pub velocity: Vector,               // +32
    pub vertical_velocity: Vector,      // +48
    pub planar_velocity: Vector,        // +64
    pub position: Vector,               // +80
    pub endpoint: Vector,               // +96
    pub accumulated_dt: f32,            // +112; MAX is initial unthrottled marker
    pub elapsed: f32,                   // +116
    pub gravity: f32,                   // +120
    pub end_time: f32,                  // +124
    pub endpoint_planar_squared: f32,   // +128
    pub endpoint_vertical: f32,         // +132; positive branch is sqrt(height)
    pub filtered_planar_squared: f32,   // +136
    pub filtered_vertical: f32,         // +140
    pub phase: f32,                     // +144
    pub inactive_time: f32,             // +148
    pub active: bool,                   // +168
    pub recomputed: bool,               // +169
    pub early_ascending_hit: bool,      // +170
    pub reset_with_minimum_speed: bool, // +171
}
impl Default for AirPrediction {
    fn default() -> Self {
        Self {
            axis: [0.0; 4],
            origin: [0.0; 4],
            velocity: [0.0; 4],
            vertical_velocity: [0.0; 4],
            planar_velocity: [0.0; 4],
            position: [0.0; 4],
            endpoint: [0.0; 4],
            accumulated_dt: f32::MAX,
            elapsed: 0.0,
            gravity: -0.1,
            end_time: 0.0,
            endpoint_planar_squared: 0.0,
            endpoint_vertical: 0.0,
            filtered_planar_squared: 0.0,
            filtered_vertical: 0.0,
            phase: 0.0,
            inactive_time: 1000.0,
            active: false,
            recomputed: false,
            early_ascending_hit: false,
            reset_with_minimum_speed: false,
        }
    }
}
impl AirPrediction {
    fn deactivate(&mut self, dt: f32) {
        self.active = false;
        if dt.is_finite() {
            self.inactive_time += dt;
            if self.inactive_time > 1000.0 {
                self.inactive_time = 1000.0;
            }
        }
    }
    /// B1F610: positive quadratic root, with native finite-result fallback.
    fn remaining_time(&self, velocity: Vector, height: f32) -> f32 {
        let v = dot(velocity, self.axis);
        let discriminant = v * v - ((self.gravity * 0.5) * 4.0) * height;
        if discriminant < 0.0001 {
            return 0.0;
        }
        let root = if discriminant > NORMAL_MIN {
            discriminant * inverse_length_squared(discriminant)
        } else {
            0.0
        };
        let t = (-v - root) * reciprocal(self.gravity);
        let minimum = max(0.0, 0.6 - self.elapsed);
        if t.is_finite() {
            max(minimum, t)
        } else {
            minimum
        }
    }
    /// B1F760, not a linear elapsed/end_time approximation.
    pub fn trajectory_phase(&self) -> f32 {
        if self.end_time <= 0.01 {
            return 0.0;
        }
        let r = reciprocal(self.end_time);
        clamp01((((clamp01(self.elapsed * r) * 2.0 - 1.0) * 0.1) + self.elapsed) * r)
    }
    fn predicted(&self, time: f32, velocity: Vector) -> Vector {
        add(
            add(mul(velocity, time), self.position),
            mul(self.axis, ((self.gravity * 0.5) * time) * time),
        )
    }
    /// B1FA40. Long segments are stopped at50 units WITHOUT querying the scene;
    /// tiny segments are genuine no-query misses. A rejected+60 flag is a miss.
    fn segment<S: SceneQueries>(
        start: Vector,
        end: Vector,
        scene: &mut S,
    ) -> Result<Option<Vector>, S::Error> {
        let delta = sub(end, start);
        let n = dot(delta, delta);
        if n < 0.0001 {
            return Ok(None);
        }
        if n > 2500.0 {
            return Ok(Some(add(
                mul(delta, inverse_length_squared(n) * 50.0),
                start,
            )));
        }
        Ok(scene
            .cast(&SceneCast::point(start, end))?
            .filter(|hit| hit.native_properties & 0x10000 == 0)
            .map(|hit| hit.position))
    }
    /// B20180: eight curved-trajectory chords, not one straight future ray.
    fn recompute<S: SceneQueries>(&mut self, scene: &mut S) -> Result<(), S::Error> {
        let step = max(self.end_time * 0.25, 0.5);
        let mut time = step;
        let mut start = self.position;
        let mut endpoint = self.position;
        for _ in 0..8 {
            endpoint = self.predicted(time, self.velocity);
            if let Some(hit) = Self::segment(start, endpoint, scene)? {
                endpoint = hit;
                break;
            }
            start = endpoint;
            time += step;
        }
        self.endpoint = endpoint;
        self.early_ascending_hit = time < step + 0.5 && dot(self.axis, self.velocity) > 0.0;
        self.end_time = self
            .remaining_time(self.velocity, dot(sub(self.position, endpoint), self.axis))
            + self.elapsed;
        let delta = sub(self.endpoint, self.origin);
        let height = dot(self.axis, delta);
        self.recomputed = true;
        self.endpoint_vertical = height;
        let planar = sub(delta, mul(self.axis, height));
        self.endpoint_planar_squared = dot(planar, planar);
        if height > EPS {
            self.endpoint_vertical = height * inverse_length_squared(height);
        }
        Ok(())
    }
    /// B1D560. The zero-height argument to B1F610 is explicit in assembly.
    fn reset<S: SceneQueries>(
        &mut self,
        position: Vector,
        mut velocity: Vector,
        gravity: f32,
        minimum_speed: f32,
        scene: &mut S,
    ) -> Result<(), S::Error> {
        if !finite_xyz(position) || !finite_xyz(velocity) || !gravity.is_finite() {
            return Ok(());
        }
        self.accumulated_dt = f32::MAX;
        self.active = true;
        self.reset_with_minimum_speed = true;
        self.inactive_time = 0.0;
        self.position = position;
        self.origin = position;
        let mut vertical = dot(UP, velocity);
        if minimum_speed > EPS && vertical < minimum_speed {
            velocity = add(velocity, mul(UP, minimum_speed - vertical));
            vertical = minimum_speed;
        }
        self.velocity = velocity;
        self.vertical_velocity = mul(UP, vertical);
        self.planar_velocity = sub(velocity, self.vertical_velocity);
        self.axis = UP;
        self.elapsed = 0.0;
        self.gravity = min(-0.1, -gravity.abs());
        self.end_time = self.remaining_time(velocity, 0.0);
        self.endpoint = self.predicted(self.end_time, velocity);
        self.recompute(scene)?;
        self.filtered_vertical = self.endpoint_vertical;
        self.filtered_planar_squared = self.endpoint_planar_squared;
        self.phase = 0.0;
        Ok(())
    }
    /// B1DF70, including the1/120-second accumulator, correction thresholds,
    /// endpoint refresh and asymmetric cubic phase response.
    fn advance<S: SceneQueries>(
        &mut self,
        position: Vector,
        velocity: Vector,
        mut dt: f32,
        gravity: f32,
        config: AirConfig,
        scene: &mut S,
    ) -> Result<(), S::Error> {
        self.recomputed = false;
        if !self.active
            || !finite_xyz(position)
            || !finite_xyz(velocity)
            || !dt.is_finite()
            || dt <= f32::EPSILON
            || !gravity.is_finite()
        {
            self.deactivate(dt);
            return Ok(());
        }
        if self.accumulated_dt != f32::MAX {
            dt += self.accumulated_dt;
            if dt <= 0.008_333_334 {
                self.accumulated_dt = dt;
                return Ok(());
            }
        }
        self.accumulated_dt = 0.0;
        if dt == 0.0 {
            return Ok(());
        }
        self.gravity = min(-0.1, -gravity.abs());
        self.elapsed += dt;
        let old_velocity = self.velocity;
        let vertical = mul(self.axis, dot(self.axis, velocity));
        let planar = sub(velocity, vertical);
        let predicted = self.predicted(dt, old_velocity);
        let mut refresh = false;
        if self.phase <= 0.9 {
            if config.velocity_error_squared > f32::EPSILON {
                let delta = sub(planar, self.planar_velocity);
                refresh = dot(delta, delta) > config.velocity_error_squared;
            }
            if config.position_error_squared > f32::EPSILON {
                let delta = sub(position, predicted);
                refresh |= dot(delta, delta) > config.position_error_squared;
            }
        }
        let remaining = self.end_time - self.elapsed;
        if !refresh
            && (config.vertical_endpoint_error > f32::EPSILON
                || config.planar_endpoint_error > f32::EPSILON)
            && remaining > 0.1
        {
            let delta = sub(self.predicted(remaining, old_velocity), self.origin);
            let height = dot(self.axis, delta);
            if config.vertical_endpoint_error > f32::EPSILON {
                refresh = (height - self.endpoint_vertical).abs() > config.vertical_endpoint_error;
            }
            if !refresh && config.planar_endpoint_error > f32::EPSILON {
                let distance = native_length(sub(delta, mul(self.axis, height)));
                refresh =
                    (distance - self.endpoint_planar_squared).abs() > config.planar_endpoint_error;
            }
        }
        self.vertical_velocity = vertical;
        if refresh {
            self.velocity = velocity;
            self.planar_velocity = planar;
            self.position = position;
            self.recompute(scene)?;
        } else {
            self.velocity = add(self.planar_velocity, vertical);
            self.position = predicted;
        }
        let weight = clamp01(dt * 24.0);
        self.filtered_vertical += (self.endpoint_vertical - self.filtered_vertical) * weight;
        self.filtered_planar_squared +=
            (self.endpoint_planar_squared - self.filtered_planar_squared) * weight;
        let difference = min(self.trajectory_phase() - self.phase, 0.1);
        let response = if difference < 0.0 {
            min(1.0, (difference * difference) * difference)
        } else {
            difference
        };
        self.phase += weight * response;
        Ok(())
    }
    /// Complete B1E7F0. Return false instructs B237E0 to clear80000C in BOTH
    /// parent-owned previous-flag fields; it does not mean merely inactive.
    pub fn update<S: SceneQueries>(
        &mut self,
        movement: MovementInput,
        facts: &AirUpdateFacts,
        dt: f32,
        scene: Option<&mut S>,
    ) -> Result<bool, S::Error> {
        let Some(scene) = scene else {
            self.deactivate(dt);
            return Ok(false);
        };
        let mut flags = movement.flags;
        if flags & 0x80 != 0 && movement.surface_type.wrapping_sub(2) <= 3 {
            flags &= !AIR_FLAGS;
        }
        let gravity = movement.gravity_scale * -10.0;
        let has_gravity = gravity.abs() > 0.0;
        if !(facts.reset_on_category || flags & AIR_FLAGS != 0) || flags & 0x10 != 0 || !has_gravity
        {
            self.deactivate(dt);
            return Ok(has_gravity);
        }
        let previous_air = facts.previous_flags & AIR_FLAGS;
        let current_four = flags & 4 != 0;
        let reset = (facts.reset_on_vertical_transition && facts.reset_on_category)
            || (previous_air != 0
                && facts.reset_on_vertical_transition
                && ((!current_four && facts.previous_flags & 4 != 0)
                    || (facts.previous_vertical_velocity < -1.0
                        && movement.stored_vertical_velocity > 1.0)))
            || (previous_air != 0
                && facts.reset_on_previous_flag_10
                && facts.previous_flags & 0x10 != 0);
        if reset {
            self.reset(movement.position, movement.velocity, gravity, 5.0, scene)?;
        } else if previous_air == 0 {
            self.reset(
                movement.position,
                movement.velocity,
                gravity,
                if current_four { 5.0 } else { 0.0 },
                scene,
            )?;
            if !current_four && self.active {
                self.reset_with_minimum_speed = false;
            }
        } else if self.active {
            self.advance(
                movement.position,
                movement.velocity,
                dt,
                gravity,
                facts.air_config,
                scene,
            )?;
        }
        if dt == 0.0 {
            self.phase = self.trajectory_phase();
        }
        Ok(has_gravity)
    }
    /// Specialized572470/573CF0 lookup, used ONLY by the no-selector/vtable104
    /// path. A selector-pointer/vtable88 lookup keeps B231C0's distinct base43.
    /// Return None for keys not owned here; there is no catch-all numeric zero.
    pub fn specialized_parameter(&self, key: u32, planar_scale: f32) -> Option<f32> {
        let recent = self.inactive_time < 0.5;
        match key {
            38 => Some(if recent && self.reset_with_minimum_speed {
                1.0
            } else {
                0.0
            }),
            39 => Some(if recent && self.reset_with_minimum_speed {
                self.filtered_vertical
            } else {
                0.0
            }),
            40 => Some(if recent {
                max(0.0, -self.filtered_vertical)
            } else {
                0.0
            }),
            41 => Some(if recent {
                self.filtered_planar_squared
            } else {
                0.0
            }),
            42 => Some(if recent {
                self.filtered_planar_squared * planar_scale
            } else {
                0.0
            }),
            43 => Some(if recent { self.phase } else { 0.0 }),
            44 => Some(if recent {
                self.end_time - self.elapsed
            } else {
                -1.0
            }),
            1045 => Some(if self.early_ascending_hit { 1.0 } else { 0.0 }),
            _ => None,
        }
    }
}

/// NEXT producer output at updater+2480/+2496. The existing value is the
/// PREVIOUS sample until `update` runs after B24650 and the locomotion callback.
/// This is not BipedFrame+384's already-smoothed current/record consumer state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundSample {
    pub normal: Vector,
    pub height: f32,
}
impl Default for GroundSample {
    fn default() -> Self {
        Self {
            normal: [0.0; 4],
            height: 0.0,
        }
    }
}
impl GroundSample {
    fn center<S: SceneQueries>(
        &mut self,
        position: Vector,
        config: GroundConfig,
        scene: &mut S,
    ) -> Result<(), S::Error> {
        let bottom = add(position, [0.0, config.lower, 0.0, 0.0]);
        let top = add(bottom, [0.0, config.upper - config.lower, 0.0, 0.0]);
        if let Some(hit) = scene.cast(&SceneCast::point(top, bottom))? {
            self.normal = hit.normal;
            self.height = hit.position[1] - position[1];
        } else if !config.retain_on_miss {
            self.normal = [0.0; 4];
            self.height = min(0.0, config.lower);
        }
        Ok(())
    }
    /// B1DA00/B1DA70/B1F820. Hexagon axes are native world axes; movement yaw
    /// does NOT rotate them. Missing six-point samples remain their bottom ray
    /// endpoint. The normal uses exactly two triangle cross-products and a
    /// positive Y epsilon bias before RSQRTPS/Newton normalization.
    pub fn update<S: SceneQueries>(
        &mut self,
        movement: MovementInput,
        selected_translation: Vector,
        config: GroundConfig,
        scene: Option<&mut S>,
    ) -> Result<(), S::Error> {
        let Some(scene) = scene else {
            return Ok(());
        };
        if !config.enabled || movement.flags & AIR_FLAGS != 0 {
            return Ok(());
        }
        let position = if config.add_selected_translation {
            add(movement.position, selected_translation)
        } else {
            movement.position
        };
        if config.radius < EPS {
            return self.center(position, config, scene);
        }
        const OFFSETS: [Vector; 6] = [
            [0.0, 0.0, 1.0, 0.0],
            [0.866_025_4, 0.0, 0.5, 0.0],
            [0.866_025_4, 0.0, -0.5, 0.0],
            [0.0, 0.0, -1.0, 0.0],
            [-0.866_025_4, 0.0, -0.5, 0.0],
            [-0.866_025_4, 0.0, 0.5, 0.0],
        ];
        let mut points = [[0.0; 4]; 6];
        let mut height = 0.0;
        for (point, offset) in points.iter_mut().zip(OFFSETS) {
            *point = add(
                add(mul(offset, config.radius), position),
                [0.0, config.lower, 0.0, 0.0],
            );
            let top = add(*point, [0.0, config.upper - config.lower, 0.0, 0.0]);
            if let Some(hit) = scene.cast(&SceneCast::point(top, *point))? {
                *point = hit.position;
                height = min(height, hit.position[1] - position[1]);
            } else {
                if config.retain_on_miss && self.normal[1] > EPS {
                    return self.center(position, config, scene);
                }
                // Native overwrites rather than min'ing the accumulated value.
                height = min(0.0, config.lower);
            }
        }
        self.height = height;
        let normal = add(
            add(
                [0.0, EPS, 0.0, 0.0],
                cross(sub(points[2], points[0]), sub(points[4], points[0])),
            ),
            cross(sub(points[3], points[1]), sub(points[5], points[1])),
        );
        self.normal = mul(normal, inverse_length_squared(dot(normal, normal)));
        Ok(())
    }
}

/// B24EE0's parent-owned BipedFrame consumer DTO: normal+384 (updater+400),
/// local_ratio_xz+400/+404, height+408. Each current/record frame retains its own
/// copy. Consume the PREVIOUS GroundSample before locomotion; only afterwards
/// call GroundSample::update to replace the updater's NEXT sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundFrame {
    pub normal: Vector,
    pub local_ratio_xz: [f32; 2],
    pub height: f32,
}
impl Default for GroundFrame {
    fn default() -> Self {
        Self {
            normal: UP,
            local_ratio_xz: [0.0; 2],
            height: 0.0,
        }
    }
}
impl GroundFrame {
    pub fn consume_previous(
        &mut self,
        sample: GroundSample,
        config: GroundConfig,
        movement: MovementInput,
        dt: f32,
    ) {
        self.local_ratio_xz = [0.0; 2];
        if config.smoothing_rate == f32::MAX {
            return;
        }
        let mut target = UP;
        let mut height = 0.0;
        if movement.flags & AIR_FLAGS == 0 {
            if sample.normal[1] > EPS && config.enabled {
                target = sample.normal;
            }
            if config.normal_strength < 0.999_880_8 {
                target = add(mul(sub(target, UP), config.normal_strength), UP);
            }
            let n = (target[1] * target[1] + target[0] * target[0]) + target[2] * target[2];
            if n < NORMAL_MIN {
                target = UP;
            } else {
                let r = inverse_length_squared(n);
                target = mul(target, r);
                if r * n < 0.0 {
                    target = UP;
                }
            }
            height = sample.height;
        }
        if config.smoothing_rate <= EPS {
            self.normal = target;
            self.height = height;
        } else {
            let weight = min(1.0, config.smoothing_rate * dt);
            self.normal = add(mul(sub(target, self.normal), weight), self.normal);
            let n = (self.normal[0] * self.normal[0] + self.normal[1] * self.normal[1])
                + self.normal[2] * self.normal[2];
            if n < NORMAL_MIN {
                self.normal = UP;
            } else {
                let r = inverse_length_squared(n);
                self.normal = mul(self.normal, r);
                if r * n < 0.0 {
                    self.normal = UP;
                }
            }
            self.height += (height - self.height) * weight;
        }
        if self.normal[1] > 0.004 {
            let ratio = mul(self.normal, reciprocal(self.normal[1]));
            let local = math::rotate(math::conjugate(movement.quaternion), ratio);
            self.local_ratio_xz = [local[0], local[2]];
        }
    }
    /// B21D60/B21DB0 and B231C0: native atan, not host libm.
    pub fn parameter(
        &self,
        key: u32,
        normalized_aim_pitch: f32,
    ) -> Result<Option<f32>, angles::AngleError> {
        let [x, z] = self.local_ratio_xz;
        let nonzero = x * x + z * z > EPS;
        match key {
            1714 => Ok(Some(if nonzero {
                -angles::atan(z)? * 0.636_619_75
            } else {
                0.0
            })),
            1715 => Ok(Some(if nonzero {
                angles::atan(x)? * 0.636_619_75
            } else {
                0.0
            })),
            1726 => {
                let forward = if nonzero { -angles::atan(z)? } else { 0.0 };
                let correction = max(min(-forward * -0.636_619_75, 1.0), -1.0);
                Ok(Some(max(min(normalized_aim_pitch - correction, 1.0), -1.0)))
            }
            _ => Ok(None),
        }
    }
}

/// B1D9C0/B1E530, native32-byte impact record at BipedFrame+328. The caller
/// feeds an actual impact drive through `update` where native572A90 does so;
/// B237E0's ordinary end-of-update path invokes `decay` with no drive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpactDecay {
    pub impulse: f32,
    pub initial_impulse: f32,
    pub amount: f32,
    pub decay_rate: f32,
    pub impulse_scale: f32,
    pub elapsed: f32,
    pub age: f32,
    pub frame: u32,
}
impl Default for ImpactDecay {
    fn default() -> Self {
        Self {
            impulse: 0.0,
            initial_impulse: 0.0,
            amount: 0.0,
            decay_rate: 5.0,
            impulse_scale: 1.0,
            elapsed: 0.0,
            age: 1000.0,
            frame: u32::MAX,
        }
    }
}
impl ImpactDecay {
    pub fn decay(&mut self, dt: f32) {
        self.age = min(1000.0, dt + self.age);
        self.update(dt, None);
    }
    pub fn update(&mut self, dt: f32, drive: Option<f32>) {
        if let Some(drive) = drive {
            if drive > 0.01 || drive < -0.01 {
                if self.amount + self.impulse < 0.0001 {
                    self.impulse = min((drive * 0.5) * self.impulse_scale, 0.5);
                    self.initial_impulse = self.impulse;
                }
                self.amount = clamp01(dt * drive + self.amount);
            }
        }
        if self.impulse <= 0.01 {
            self.impulse = 0.0;
        } else {
            self.impulse = max(0.0, self.impulse - (dt * self.initial_impulse) * 20.0);
        }
        if self.amount <= 0.0001 {
            self.amount = 0.0;
        } else {
            let progress = if self.initial_impulse <= 0.001 {
                1.0
            } else {
                1.0 - self.impulse / self.initial_impulse
            };
            let squared = progress * progress;
            self.amount *= 1.0
                - max(
                    min(
                        (squared * squared) * (dt * self.decay_rate),
                        f32::from_bits(0x3f7f_be77),
                    ),
                    0.001,
                );
        }
        self.elapsed = min(dt + self.elapsed, 100.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::convert::Infallible;

    struct CastFixture<const N: usize> {
        calls: [Option<SceneCast>; N],
        results: [Option<SceneHit>; N],
        count: usize,
    }
    impl<const N: usize> SceneQueries for CastFixture<N> {
        type Error = Infallible;
        fn cast(&mut self, query: &SceneCast) -> Result<Option<SceneHit>, Self::Error> {
            self.calls[self.count] = Some(*query);
            let result = self.results[self.count];
            self.count += 1;
            Ok(result)
        }
    }
    fn movement() -> MovementInput {
        MovementInput {
            quaternion: math::IDENTITY_ROTATION,
            position: [0.0; 4],
            velocity: [0.0; 4],
            flags: 0,
            time_scale: 1.0,
            parent: u32::MAX,
            stored_vertical_velocity: 0.0,
            gravity_scale: 1.0,
            surface_type: 0,
        }
    }
    fn facts() -> AirUpdateFacts {
        AirUpdateFacts {
            previous_flags: 0,
            previous_vertical_velocity: 0.0,
            reset_on_category: false,
            reset_on_vertical_transition: false,
            reset_on_previous_flag_10: false,
            selected_request_translation: [0.0; 4],
            air_config: AirConfig::NATIVE_DEFAULT,
            ground_config: GroundConfig::DISABLED,
        }
    }
    fn hit(position: Vector, normal: Vector) -> SceneHit {
        SceneHit {
            position,
            normal,
            entity: 0,
            fraction: 0.5,
            shape_index: -1,
            subshape: -1,
            native_properties: 1,
        }
    }
    fn fixture<const N: usize>(results: [Option<SceneHit>; N]) -> CastFixture<N> {
        CastFixture {
            calls: [None; N],
            results,
            count: 0,
        }
    }
    #[test]
    fn impact_has_linear_impulse_and_quartic_amount_decay() {
        let mut value = ImpactDecay::default();
        value.update(0.025, Some(2.0));
        assert_eq!(value.impulse, 0.25);
        assert_eq!(value.initial_impulse, 0.5);
        // impulse progress1/2, quartic1/16; dt*rate=1/8, factor127/128.
        assert_eq!(value.amount, 0.05 * (127.0 / 128.0));
        value.decay(0.025);
        assert_eq!(value.impulse, 0.0);
        assert_eq!(value.amount, (0.05 * (127.0 / 128.0)) * 0.875);
        assert_eq!(value.age, 1000.0);
        value.amount = 0.0001;
        value.decay(0.0);
        assert_eq!(value.amount, 0.0);
    }
    #[test]
    fn center_query_is_top_to_bottom_with_the_exact_native_packet() {
        let mut value = GroundSample::default();
        let config = GroundConfig::authored(0.0, -0.25, 0.5, true, false, 1.0, 0.0);
        let mut scene = fixture([Some(hit([2.0, 3.25, 4.0, 0.0], UP))]);
        value
            .update(movement(), [2.0, 3.0, 4.0, 0.0], config, Some(&mut scene))
            .unwrap();
        let query = scene.calls[0].unwrap();
        assert_eq!(query.start, [2.0, 3.5, 4.0, 0.0]);
        assert_eq!(query.end, [2.0, 2.75, 4.0, 0.0]);
        assert_eq!(query.filter.owner_mask, 0x18);
        assert_eq!(query.filter.category, 0x1081);
        assert_eq!(query.filter.model_flags, 0xe000);
        assert_eq!(query.filter.traversal_layers, 0xf);
        assert_eq!(query.filter.entity_include, 0x0001_0000_0000_0000);
        assert_eq!(query.filter.entity_exclude, 0);
        assert_eq!(query.shape.native_kind, 2);
        assert_eq!(query.shape.radius, 0.0);
        assert_eq!(query.shape.physics_margin.to_bits(), 0x3ba3_d70a);
        assert_eq!(value.height, 0.25);
        assert_eq!(value.normal, UP);
    }
    #[test]
    fn hexagon_miss_retries_center_and_preserves_retained_sample() {
        let mut value = GroundSample {
            normal: UP,
            height: 0.125,
        };
        let config = GroundConfig::authored(1.0, -0.25, 0.5, false, true, 1.0, 0.0);
        let mut scene = fixture([None, None]);
        value
            .update(movement(), [0.0; 4], config, Some(&mut scene))
            .unwrap();
        assert_eq!(scene.count, 2);
        assert_eq!(scene.calls[0].unwrap().start, [0.0, 0.5, 1.0, 0.0]);
        assert_eq!(scene.calls[1].unwrap().start, [0.0, 0.5, 0.0, 0.0]);
        assert_eq!(
            value,
            GroundSample {
                normal: UP,
                height: 0.125
            }
        );
    }
    #[test]
    fn hexagon_uses_two_native_triangles_and_minimum_height() {
        let mut value = GroundSample::default();
        let config = GroundConfig::authored(1.0, -0.25, 0.5, false, false, 1.0, 0.0);
        let points = [
            [0.0, 0.0, 1.0, 0.0],
            [0.866_025_4, 0.25, 0.5, 0.0],
            [0.866_025_4, -0.125, -0.5, 0.0],
            [0.0, -0.25, -1.0, 0.0],
            [-0.866_025_4, -0.125, -0.5, 0.0],
            [-0.866_025_4, 0.25, 0.5, 0.0],
        ];
        let mut scene = fixture(points.map(|p| Some(hit(p, UP))));
        value
            .update(movement(), [0.0; 4], config, Some(&mut scene))
            .unwrap();
        assert_eq!(value.height, -0.25);
        let raw = add(
            add(
                [0.0, EPS, 0.0, 0.0],
                cross(sub(points[2], points[0]), sub(points[4], points[0])),
            ),
            cross(sub(points[3], points[1]), sub(points[5], points[1])),
        );
        let expected = mul(raw, inverse_length_squared(dot(raw, raw)));
        assert_eq!(value.normal.map(f32::to_bits), expected.map(f32::to_bits));
        assert_eq!(scene.count, 6);
    }
    #[test]
    fn airborne_and_scene_absence_leave_ground_storage_untouched() {
        let mut value = GroundSample {
            normal: [0.0, 0.75, 0.25, 0.0],
            height: -0.125,
        };
        let original = value;
        let mut scene = fixture::<0>([]);
        let mut movement = movement();
        movement.flags = 4;
        let config = GroundConfig::authored(1.0, -0.25, 0.5, false, false, 1.0, 0.0);
        value
            .update(movement, [0.0; 4], config, Some(&mut scene))
            .unwrap();
        value
            .update::<CastFixture<0>>(movement, [0.0; 4], config, None)
            .unwrap();
        assert_eq!(value, original);
    }
    #[test]
    fn air_reset_carries_all_eight_chords_and_native_phase() {
        let mut value = AirPrediction::default();
        let mut movement = movement();
        movement.flags = 4;
        movement.velocity = [2.0, 0.0, 0.0, 0.0];
        let mut scene = fixture::<8>([None; 8]);
        assert!(
            value
                .update(movement, &facts(), 0.0, Some(&mut scene))
                .unwrap()
        );
        assert_eq!(value.velocity, [2.0, 5.0, 0.0, 0.0]);
        assert_eq!(scene.count, 8);
        assert_eq!(scene.calls[0].unwrap().start, [0.0; 4]);
        assert_eq!(scene.calls[0].unwrap().end, [1.0, 1.25, 0.0, 0.0]);
        assert_eq!(scene.calls[1].unwrap().start, [1.0, 1.25, 0.0, 0.0]);
        assert_eq!(scene.calls[1].unwrap().end, [2.0, 0.0, 0.0, 0.0]);
        assert_eq!(value.endpoint, [8.0, -60.0, 0.0, 0.0]);
        assert_eq!(value.endpoint_planar_squared, 64.0);
        assert_eq!(value.filtered_vertical, -60.0);
        assert_eq!(value.phase, 0.0);
        assert_eq!(value.specialized_parameter(43, 1.0), Some(0.0));
        assert_eq!(value.specialized_parameter(14, 1.0), None);
    }
    #[test]
    fn air_scene_absence_returns_clear_flags_signal_and_ages_outputs() {
        let mut value = AirPrediction {
            active: true,
            inactive_time: 0.49,
            phase: 0.75,
            ..AirPrediction::default()
        };
        assert!(
            !value
                .update::<CastFixture<0>>(movement(), &facts(), 0.02, None)
                .unwrap()
        );
        assert!(!value.active);
        assert_eq!(value.specialized_parameter(43, 1.0), Some(0.0));
        assert_eq!(value.specialized_parameter(44, 1.0), Some(-1.0));
    }
    #[test]
    fn air_tiny_and_overlong_segments_never_query_and_hit_flag_is_rejected() {
        let mut scene = fixture::<0>([]);
        assert_eq!(
            AirPrediction::segment([0.0; 4], [0.001, 0.0, 0.0, 0.0], &mut scene).unwrap(),
            None
        );
        let long = AirPrediction::segment([0.0; 4], [100.0, 0.0, 0.0, 0.0], &mut scene)
            .unwrap()
            .unwrap();
        assert_eq!(
            long[0].to_bits(),
            (inverse_length_squared(10_000.0) * 50.0 * 100.0).to_bits()
        );
        let mut blocked = hit([0.0; 4], UP);
        blocked.native_properties = 0x10001;
        let mut scene = fixture([Some(blocked)]);
        assert_eq!(
            AirPrediction::segment([0.0; 4], [1.0, 0.0, 0.0, 0.0], &mut scene).unwrap(),
            None
        );
    }
    #[test]
    fn air_accumulates_small_steps_before_advancing_the_retained_prediction() {
        let mut value = AirPrediction {
            active: true,
            axis: UP,
            velocity: [0.0, 4.0, 0.0, 0.0],
            vertical_velocity: [0.0, 4.0, 0.0, 0.0],
            gravity: -8.0,
            end_time: 1.0,
            accumulated_dt: 0.0,
            inactive_time: 0.0,
            ..AirPrediction::default()
        };
        let config = AirConfig {
            velocity_error_squared: 0.0,
            position_error_squared: 0.0,
            vertical_endpoint_error: 0.0,
            planar_endpoint_error: 0.0,
        };
        let mut scene = fixture::<0>([]);
        for expected in [1.0 / 256.0, 2.0 / 256.0] {
            value
                .advance(
                    [0.0; 4],
                    [0.0, 4.0, 0.0, 0.0],
                    1.0 / 256.0,
                    -8.0,
                    config,
                    &mut scene,
                )
                .unwrap();
            assert_eq!(value.accumulated_dt, expected);
            assert_eq!(value.elapsed, 0.0);
            assert_eq!(value.position, [0.0; 4]);
        }
        value
            .advance(
                [0.0; 4],
                [0.0, 4.0, 0.0, 0.0],
                1.0 / 256.0,
                -8.0,
                config,
                &mut scene,
            )
            .unwrap();
        assert_eq!(value.accumulated_dt, 0.0);
        assert_eq!(value.elapsed, 3.0 / 256.0);
        assert_eq!(value.position, [0.0, 0.046_325_684, 0.0, 0.0]);
        assert!(!value.recomputed);
        assert_eq!(scene.count, 0);
    }
    #[test]
    fn prior_ground_consumption_produces_native_slope_and_not_the_next_sample() {
        let mut frame = GroundFrame::default();
        let config = GroundConfig::authored(0.0, -0.25, 0.5, false, false, 1.0, 0.0);
        frame.consume_previous(
            GroundSample {
                normal: [0.0, 1.0, 1.0, 0.0],
                height: -0.125,
            },
            config,
            movement(),
            0.016,
        );
        assert_eq!(frame.height, -0.125);
        let z = frame.local_ratio_xz[1];
        assert_eq!(
            frame.parameter(1714, 0.0).unwrap(),
            Some(-angles::atan(z).unwrap() * 0.636_619_75)
        );
        assert_eq!(frame.parameter(1715, 0.0).unwrap(), Some(0.0));
        assert_eq!(
            frame.parameter(1726, 0.0).unwrap(),
            frame.parameter(1714, 0.0).unwrap().map(|value| -value)
        );
    }
}
