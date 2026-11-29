//! Build104319 specialized input wrapper and movement animation-record codec.
//!
//! Pure facts only: no world, VM, request arbitration, or movement simulation.
//! See LiveHeroPoseInputBridge.md for native sources and unresolved adapters.
use super::{
    biped, math,
    terrain::{AirPrediction, ImpactDecay},
};
use lucy_simd::{reciprocal_estimate, reciprocal_sqrt_estimate};

const EPS: f32 = 0.000_119_209_29;
const INV_PI: f32 = 0.318_309_87;
fn min(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}
fn max(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}
fn clamp(x: f32, a: f32, b: f32) -> f32 {
    max(min(x, b), a)
}
fn dot(a: [f32; 4], b: [f32; 4]) -> f32 {
    (a[1] * b[1] + a[0] * b[0]) + a[2] * b[2]
}
fn inv_length(n: f32) -> f32 {
    let r = reciprocal_sqrt_estimate(n);
    (3.0 - (r * r) * n) * (r * 0.5)
}
fn reciprocal(n: f32) -> f32 {
    let r = reciprocal_estimate(n);
    (2.0 - n * r) * r
}
fn wrap(x: f32) -> f32 {
    let (k, p) = if x < 0.0 { (-0.5, -2.0) } else { (0.5, 2.0) };
    let mut v = k * x + 1.5;
    let e = ((v.to_bits() >> 23) as i8).wrapping_sub(127);
    if e > 0 {
        v = f32::from_bits((v.to_bits().wrapping_shl(e as u32) & 0x7f_ffff) | 0x3f80_0000);
    }
    (v - 1.5) * p
}

/// Actual component39 fields used by ACB6A0. No local-player/grounded inference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControllerFacts {
    pub field_56: u8,
    pub flags_96: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateFlags {
    pub stop_detection: bool,
    pub frozen: bool,
    pub bypass_base: bool,
    pub disable_air_category: bool,
}
impl UpdateFlags {
    pub fn biped_input<'a>(
        self,
        movement: &'a biped::MovementInput,
        requests: Option<&'a biped::SelectedRequests>,
        dt: f32,
        tick_quantum_us: u64,
        has_compiled_set: bool,
    ) -> biped::UpdateInput<'a> {
        biped::UpdateInput {
            movement,
            requests,
            dt,
            tick_quantum_us,
            has_compiled_set,
            stop_detection: self.stop_detection,
            frozen: self.frozen,
            bypass_base: self.bypass_base,
            disable_air_category: self.disable_air_category,
        }
    }
}
impl ControllerFacts {
    pub fn update_flags(self, dt: f32, events: &EventState) -> UpdateFlags {
        let skipped = self.flags_96 & 1 != 0
            || dt
                .partial_cmp(&0.000_011_920_929)
                .is_none_or(|order| order.is_lt());
        let frozen = skipped || self.flags_96 & 2 != 0;
        UpdateFlags {
            stop_detection: self.field_56 == 0,
            frozen,
            bypass_base: frozen,
            disable_air_category: events.disable_air_category,
        }
    }
}
/// B23770's retained kind3 flag and kind2 event-serial deduplication.
/// Initial zero/FFFFFFFF are B23700/B1D2D0 initialization, not missing facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventState {
    pub disable_air_category: bool,
    pub impact_serial: u32,
    pub category_low: u32,
}
impl Default for EventState {
    fn default() -> Self {
        Self {
            disable_air_category: false,
            impact_serial: u32::MAX,
            category_low: 0,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdaterEvent {
    Impact { drive: f32, serial: u32 },
    DisableAirCategory { payload: u8 },
}
impl EventState {
    pub fn apply(&mut self, event: UpdaterEvent, impact: &mut ImpactDecay) {
        match event {
            UpdaterEvent::DisableAirCategory { payload } => {
                self.disable_air_category = payload & 1 != 0
            }
            UpdaterEvent::Impact { drive, serial } => {
                if drive > 0.0 && serial != self.impact_serial {
                    raise_impact(impact, drive);
                    impact.age = 0.0;
                    self.impact_serial = serial;
                }
            }
        }
    }
    /// B26A00/AC9350: evaluated model channel0D8:26E4, with its real category
    /// resource's A699300 ancestry IDs. Zero does NOT clear the retained flag.
    pub fn observe_model_category(&mut self, category: u64, ancestors: &[u32]) {
        if category == 0 || category as u32 == self.category_low {
            return;
        }
        self.category_low = category as u32;
        self.disable_air_category = category == 0x0280_0000_0000_0210
            || (category & 0x0fff_0000_0000_0000 == 0x0280_0000_0000_0000
                && ancestors.contains(&0x210));
    }
}
/// B1B800 is an impulse RAISE operation, not B1E530's optional drive branch.
/// The same canonical primary impact record must be shared with biped.
#[expect(
    clippy::assign_op_pattern,
    reason = "B1B800 preserves delta-before-retained-amount ADDSS operand order"
)]
pub fn raise_impact(value: &mut ImpactDecay, drive: f32) {
    let target = drive * value.impulse_scale;
    if target > value.impulse {
        let a = clamp(value.amount, 0.0, 1.0);
        let a2 = a * a;
        let a4 = a2 * a2;
        value.initial_impulse = target;
        value.elapsed = 0.0;
        let delta = target - value.impulse;
        value.impulse = target;
        value.amount = (1.0 - a4 * a4) * delta + value.amount;
    }
}
/// A9E0E00 result plus its float cell. Status<=2 is the native success test;
/// a missing/unimplemented lookup must not be represented as status3.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScalarRead {
    pub status: i32,
    pub value: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct ScriptFacts {
    /// Component3 reads, in native short-circuit order:73,72,247,248.
    pub impact_times: [ScalarRead; 4],
    /// Actual component3 cells326,2139,327. Only326's success negates X;
    /// A9E0E00 always writes the returned float cell, regardless of status.
    pub direction: [ScalarRead; 3],
}
/// External process RNG draw consumed by349060 ONLY on a qualified reaction.
/// It is signed i32, NOT an unsigned unit float. Native transforms it here.
pub trait ReactionRandom {
    fn next_native_i32(&mut self) -> i32;
}
/// Only native CRT kernels are callbacks, never wrapper algorithms.
/// cos=B410E50, sin=B411350; match the selected native CRT dispatch mode.
pub trait WrapperAngles: biped::NativeAngles {
    fn sin_cos(&mut self, radians: f32) -> Result<(f32, f32), biped::BipedError>;
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpecializedState {
    pub directional: [ImpactDecay; 4],
    pub reaction_yaw: f32,
    pub reaction_pitch: f32,
    pub age_104: f32,
    pub reaction_age: f32,
    pub burst_age: f32,
    pub previous_direction_squared: f32,
    pub crouch: f32,
    pub reaction_strength: f32,
    pub elapsed_motion: f32,
    pub forward_marker: f32,
    pub forward_scale: f32,
    /// B1D760: yaw,pitch,smoothed angular velocity XY,smoothed delta XY.
    pub angular: [f32; 6],
    pub previous_flags: u32,
    pub flags: u32,
    pub field_172: u32,
    pub speed: f32,
    pub movement_response: f32,
    pub keyed_response: f32,
    pub standing_heading: f32,
    pub standing_age: f32,
    pub longest_standing_age: f32,
    pub slope: f32,
    pub own_entity: f32,
}
impl Default for SpecializedState {
    fn default() -> Self {
        let d = ImpactDecay {
            decay_rate: 10.0,
            impulse_scale: 0.5,
            elapsed: 100.0,
            ..ImpactDecay::default()
        };
        Self {
            directional: [d; 4],
            reaction_yaw: 0.0,
            reaction_pitch: 0.0,
            age_104: 0.0,
            reaction_age: 1000.0,
            burst_age: 0.0,
            previous_direction_squared: 0.0,
            crouch: 0.0,
            reaction_strength: 0.0,
            elapsed_motion: 1000.0,
            forward_marker: 0.0,
            forward_scale: 0.0,
            angular: [0.0; 6],
            previous_flags: 0,
            flags: 0,
            field_172: 0,
            speed: 0.0,
            movement_response: 0.0,
            keyed_response: 0.0,
            standing_heading: f32::MAX,
            standing_age: 0.0,
            longest_standing_age: 0.0,
            slope: 0.0,
            own_entity: 0.0,
        }
    }
}
impl SpecializedState {
    /// 5719A0 then573750, BEFORE B237E0. Missing component3 is native None;
    /// unavailable adapters must fail before calling this method, not use None.
    /// impulse_scale_global is dword_BC11A6C, initialized1 but mutable.
    pub fn before_update<A: WrapperAngles, R: ReactionRandom>(
        &mut self,
        dt: f32,
        script: Option<&ScriptFacts>,
        primary: &mut ImpactDecay,
        impulse_scale_global: f32,
        angles: &mut A,
        random: &mut R,
    ) -> Result<(), biped::BipedError> {
        if dt < primary.age {
            if let Some(script) = script {
                let threshold = min(primary.elapsed, 0.1);
                if script
                    .impact_times
                    .iter()
                    .any(|r| r.status <= 2 && r.value < threshold)
                {
                    raise_impact(primary, 0.2);
                    primary.age = -dt;
                }
            }
        }
        self.age_104 = min(1000.0, dt + self.age_104);
        self.reaction_age = min(1000.0, dt + self.reaction_age);
        self.burst_age = if self.reaction_age <= 0.75 {
            dt + self.burst_age
        } else {
            0.0
        };
        let Some(script) = script else { return Ok(()) };
        let mut v = [0.0; 4];
        for (i, r) in script.direction.iter().enumerate() {
            v[i] = r.value;
        }
        if script.direction[0].status <= 2 {
            v[0] = -v[0];
        }
        let n = dot(v, v);
        let qualifies =
            self.reaction_age >= 0.1 && n > 0.004 && n > self.previous_direction_squared * 1.5625;
        self.previous_direction_squared = n;
        if !qualifies {
            return Ok(());
        }
        let inverse = inv_length(n);
        v = v.map(|x| x * inverse);
        v[1] *= 0.5;
        let planar = v[2] * v[2] + v[0] * v[0];
        let yaw = if planar <= EPS {
            0.0
        } else {
            angles.atan2(v[0], v[2])?
        };
        let pitch = if planar <= EPS {
            0.0
        } else {
            -angles.atan(inv_length(planar) * v[1])?
        };
        let magnitude = min(20.0, (impulse_scale_global / inverse) * 0.05);
        let draw = random.next_native_i32() as f32 * 2.328_306_4e-10;
        let jitter = draw * (1.1 - 0.9) + 0.9;
        let amplitude = jitter * magnitude;
        v = v.map(|x| x * amplitude);
        let mut triggered = false;
        if v[0] > 0.004 {
            raise_impact(&mut self.directional[0], v[0]);
            triggered = true;
        } else if v[0] < -0.004 {
            raise_impact(&mut self.directional[1], -v[0]);
            triggered = true;
        }
        if v[2] > 0.004 {
            raise_impact(&mut self.directional[2], v[2]);
            triggered = true;
        } else if v[2] < -0.004 {
            raise_impact(&mut self.directional[3], -v[2]);
            triggered = true;
        }
        if triggered {
            let age = clamp(self.burst_age, 0.0, 1.0);
            self.reaction_age = 0.0;
            self.reaction_yaw = yaw * INV_PI;
            self.reaction_pitch = pitch * 0.636_619_75;
            self.reaction_strength = ((1.0 - age) * (1.0 - age)) * 0.65 + amplitude * 0.35;
        }
        Ok(())
    }
}

/// Genuine post-B237E0 base fields; base.heading is frame+120 radians,
/// elapsed_timestamp0 is B1B930(frame+4,frameId), NOT render time.
#[derive(Clone, Copy, Debug)]
pub struct BaseFacts {
    pub heading: f32,
    pub elapsed_timestamp0: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct ResponseEntry {
    pub key: u32,
    pub value: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct ResponseFacts<'a> {
    /// Actual B45F50 component/metadata facts, not an already-evaluated callback.
    pub airborne_movement_response: Option<MovementResponse<'a>>,
    /// Actual component80 five keyed rows, with component31+220 lookup key.
    pub keyed: Option<(&'a [ResponseEntry; 5], u32)>,
}

#[derive(Clone, Copy, Debug)]
pub struct CurvePoint {
    pub time: f32,
    pub value: f32,
}
/// 23FDD0's indexed values resolved at asset load; row order is preserved.
/// A valid native curve has at least one row. No invented empty-curve value.
#[derive(Clone, Copy, Debug)]
pub struct LinearCurve<'a> {
    pub first: CurvePoint,
    pub rest: &'a [CurvePoint],
}
impl LinearCurve<'_> {
    pub fn evaluate(self, x: f32) -> f32 {
        let mut prior = self.first;
        if x <= prior.time {
            return prior.value;
        }
        for &next in self.rest {
            if x <= next.time {
                let t = (x - prior.time) / (next.time - prior.time);
                return t * (next.value - prior.value) + prior.value;
            }
            prior = next;
        }
        prior.value
    }
}
#[derive(Clone, Copy, Debug)]
pub struct MovementResponse<'a> {
    /// Actual component51 availability and ADC1E0 disable result.
    pub enabled: bool,
    /// ACEDE0 movement axis and component28+864 input vector.
    pub axis: [f32; 4],
    pub input: [f32; 4],
    /// Selected51F090/AEFA50 curve and AEFAE0 denominator, after ACED50's
    /// optional override (curve+0 and denominator+12). None is native absence.
    pub curve: Option<(LinearCurve<'a>, f32)>,
}
impl MovementResponse<'_> {
    pub fn evaluate(self) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        let n = (self.axis[0] * self.axis[0] + self.axis[1] * self.axis[1])
            + self.axis[2] * self.axis[2];
        if n < 1.175_494_4e-36 {
            return 0.0;
        }
        let inverse = inv_length(dot(self.axis, self.axis));
        let axis = self.axis.map(|v| v * inverse);
        let projection = dot(axis, self.input);
        let projected = axis.map(|v| v * projection);
        let n = dot(projected, projected);
        let length = if n <= 1.175_494_4e-36 {
            0.0
        } else {
            n * inv_length(n)
        };
        let Some((curve, denominator)) = self.curve else {
            return 0.0;
        };
        if denominator.abs() <= f32::EPSILON {
            return 0.0;
        }
        curve.evaluate(clamp(length / denominator.abs(), 0.0, 1.0))
    }
}
#[derive(Clone, Copy, Debug)]
pub struct GroundFacts {
    pub normal: [f32; 4],
    pub sampling_enabled: bool,
}
/// Native world-controller type predicate and493990 equality, not an inferred
/// local-player bit. False predicate retains the old own_entity output.
#[derive(Clone, Copy, Debug)]
pub enum OwnEntityFacts {
    OtherWorldType,
    MatchingWorldType { same_entity: bool },
}
impl SpecializedState {
    /// 572560 AFTER B237E0. has_component1 is the genuine component lookup.
    #[expect(
        clippy::assign_op_pattern,
        reason = "B1D760 preserves the native delta-before-retained-angular-value ADDSS order"
    )]
    pub fn after_update<A: WrapperAngles>(
        &mut self,
        dt: f32,
        movement: &biped::MovementInput,
        base: BaseFacts,
        has_component1: bool,
        responses: ResponseFacts<'_>,
        angles: &mut A,
    ) -> Result<(), biped::BipedError> {
        self.previous_flags = self.flags;
        self.flags = movement.flags;
        let target = if self.flags & 2 != 0 { 1.0 } else { 0.0 };
        self.crouch = clamp(
            ((target - self.crouch) * dt) * 12.0 + self.crouch,
            -1.0,
            1.0,
        );
        let v = movement.animation_velocity;
        let n = dot(v, v);
        self.speed = if n > EPS {
            clamp((n * inv_length(n)) * 0.2, 0.0, 1.0)
        } else {
            0.0
        };
        let planar = [v[0], 0.0, v[2], 0.0];
        let pn = dot(planar, planar);
        if pn <= 0.004 {
            self.forward_marker = f32::MAX;
        } else {
            let mut forward = math::rotate(movement.resolved_rotation, [0.0, 0.0, 1.0, 0.0]);
            forward[1] = 0.0;
            let forward_inverse = inv_length(dot(forward, forward));
            let planar_inverse = inv_length(pn);
            let a = forward.map(|x| x * forward_inverse);
            let b = planar.map(|x| x * planar_inverse);
            let target = clamp(dot(a, b), 0.0, 1.0);
            if self.forward_marker == f32::MAX {
                self.forward_marker = target;
                self.forward_scale = target;
            } else {
                self.forward_scale = clamp(dt * 8.0, 0.0, 1.0)
                    * clamp(target - self.forward_scale, -0.25, 0.25)
                    + self.forward_scale;
            }
        }
        if !has_component1 {
            return Ok(());
        }
        if dt >= EPS {
            let f = math::rotate(movement.resolved_rotation, [0.0, 0.0, 1.0, 0.0]);
            let yaw = if f[0].abs() > 0.0 || f[2].abs() > 0.0 {
                angles.atan2(f[0], f[2])?
            } else {
                0.0
            };
            let mover_pitch = angles.normalize(movement.encoded_pitch as f32 * 0.000_095_873_8)?;
            let pitch = clamp(
                native_asin(clamp(-f[1], -1.0, 1.0)) + mover_pitch,
                -1.570_677_2,
                1.570_677_2,
            );
            let dp = angles.normalize(pitch - self.angular[1])?;
            let dy = angles.normalize(yaw - self.angular[0])?;
            let r = reciprocal(dt);
            let u = clamp(dt * 12.0, 0.0, 1.0);
            let dy = dy * r - self.angular[2];
            let dp = r * dp - self.angular[3];
            self.angular[2] = dy * u + self.angular[2];
            self.angular[3] = dp * u + self.angular[3];
            self.angular[4] = (dy - self.angular[4]) * u + self.angular[4];
            self.angular[5] = (dp - self.angular[5]) * u + self.angular[5];
            self.angular[0] = yaw;
            self.angular[1] = pitch;
        }
        for d in &mut self.directional {
            d.update(dt, None);
        }
        if self.flags & 0x80000c != 0 {
            self.movement_response = 0.0;
            if let Some(value) = responses.airborne_movement_response {
                self.movement_response = value.evaluate();
            }
        }
        if let Some((rows, key)) = responses.keyed {
            self.keyed_response = rows.iter().find(|r| r.key == key).map_or(0.0, |r| r.value);
        }
        let heading = base.heading * -INV_PI;
        if base.elapsed_timestamp0 >= EPS {
            self.elapsed_motion = base.elapsed_timestamp0;
            self.standing_heading = f32::MAX;
            self.standing_age = 0.0;
            self.longest_standing_age = 0.0;
        } else if self.standing_heading != f32::MAX
            && wrap(heading - self.standing_heading).abs() <= 0.325
        {
            self.standing_heading =
                wrap(wrap(heading - self.standing_heading) * (dt * 8.0) + self.standing_heading);
            self.standing_age = min(100.0, dt + self.standing_age);
            self.longest_standing_age = max(self.longest_standing_age, self.standing_age);
        } else {
            self.longest_standing_age = self.standing_age;
            self.standing_age = 0.0;
            self.standing_heading = heading;
        }
        Ok(())
    }
    /// 573420, final wrapper stage. base309 is B231C0 CURRENT lookup radians/pi.
    pub fn finish_update<A: WrapperAngles>(
        &mut self,
        dt: f32,
        movement: &biped::MovementInput,
        ground: GroundFacts,
        base309: f32,
        own: OwnEntityFacts,
        angles: &mut A,
    ) -> Result<(), biped::BipedError> {
        let mut target = 0.0;
        if ground.normal[1] > EPS && ground.sampling_enabled {
            let mut normal = ground.normal;
            if let Some(m) = movement.platform_transform {
                normal = [dot(m[0], normal), dot(m[1], normal), dot(m[2], normal), 0.0];
            }
            let f = math::rotate(movement.movement_rotation, [0.0, 0.0, 1.0, 0.0]);
            let yaw = if f[2] * f[2] + f[0] * f[0] <= 0.004 {
                0.0
            } else {
                angles.atan2(f[0], f[2])?
            };
            let yaw = angles.normalize(yaw - base309 * std::f32::consts::PI)?;
            let (s, c) = angles.sin_cos(yaw * 0.5)?;
            let local = math::rotate([0.0, -s, 0.0, c], normal);
            // Native vector is (0,local.y,-local.z,0), then5724E0 and sign XOR twice.
            let n = local[2] * local[2];
            if n > EPS {
                target = angles.atan(inv_length(n) * local[1])?;
            }
        }
        self.slope = clamp(
            (((target * INV_PI - self.slope) * dt) * 12.0) + self.slope,
            -1.0,
            1.0,
        );
        if let OwnEntityFacts::MatchingWorldType { same_entity } = own {
            self.own_entity = if same_entity { 1.0 } else { 0.0 };
        }
        Ok(())
    }
    /// 572470->573CF0 only. Unhandled keys fall back to B231C0 CURRENT in
    /// the caller; a supplied current/record selector bypasses this method.
    /// trajectory lookup38..44/1045 remains in AirPrediction, not duplicated.
    pub fn lookup(&self, key: u32, out: &mut u64) -> bool {
        let value = match key {
            36 => self.angular[2] * INV_PI,
            37 => self.angular[3] * INV_PI,
            56 => self.directional[0].impulse - self.directional[1].impulse,
            57 => self.directional[0].amount - self.directional[1].amount,
            63 => self.directional[2].impulse - self.directional[3].impulse,
            64 => self.directional[2].amount - self.directional[3].amount,
            68 => self.reaction_strength,
            77 => self.reaction_yaw,
            78 => self.reaction_pitch,
            79 => self.reaction_age,
            150 => self.angular[4] * INV_PI,
            151 => self.angular[5] * INV_PI,
            239 => self.movement_response,
            240 => self.keyed_response,
            336 => self.crouch,
            467 => self.slope,
            1085 => self.standing_age,
            1086 => self.longest_standing_age,
            1489 => self.elapsed_motion,
            2024 => self.own_entity,
            _ => return false,
        };
        *out = (*out & 0xffff_ffff_0000_0000) | u64::from(value.to_bits());
        true
    }
    pub fn lookup_without_selector(
        &self,
        key: u32,
        out: &mut u64,
        air: &AirPrediction,
        base: &biped::Biped,
    ) -> bool {
        if self.lookup(key, out) {
            return true;
        }
        if let Some(value) = air.specialized_parameter(key, self.forward_scale) {
            *out = (*out & 0xffff_ffff_0000_0000) | u64::from(value.to_bits());
            return true;
        }
        base.lookup(key, biped::FrameSelector::Current, out)
    }
}

/// B413594 finite [-1,1] native asinf, SQRTSS and f32 rational operations.
fn native_asin(x: f32) -> f32 {
    let exp = ((x.to_bits() >> 23) & 255) as i32 - 127;
    if exp < -14 {
        return x;
    }
    if x == 1.0 {
        return std::f32::consts::FRAC_PI_2;
    }
    if x == -1.0 {
        return -std::f32::consts::FRAC_PI_2;
    }
    let mut a = x.abs();
    let z = if exp < -1 { a * a } else { (1.0 - a) * 0.5 };
    let root = if exp < -1 { 0.0 } else { z.sqrt() };
    if exp >= -1 {
        a = root;
    }
    let r = ((((-0.013_381_929 - z * 0.003_961_374_5) * z - f32::from_bits(0x3d67_8bdd)) * z
        + 0.184_161_6)
        * z)
        / (1.104_969_6 - z * 0.836_411_3);
    let result = if exp < -1 {
        r * a + a
    } else {
        let truncated = f32::from_bits(root.to_bits() & 0xffff_0000);
        let correction = (z - truncated * truncated) / (truncated + root);
        // The native high part is one ULP below FRAC_PI_4.
        f32::from_bits(0x3f49_0fda)
            - (((root * 2.0) * r - (0.000_000_075_497_894 - correction * 2.0))
                - (f32::from_bits(0x3f49_0fda) - truncated * 2.0))
    };
    result.copysign(x)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    Truncated,
    AliasNotInDictionary,
    OutOfRange,
    OutputTooSmall,
}
/// Quantized cells stay separate from decoded f32s, avoiding inverse-quantizer
/// guesses. Dictionary encoding chooses the first matching native1-based entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodedRow {
    pub alias: u32,
    pub category: u16,
    pub phase: u16,
    pub custom: [u16; 3],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationCells {
    /// First byte: the caller's pre-B1C230 presence/header byte (only bit0 used).
    pub header: u8,
    /// B1C230 request-set+244,+245,+246 in low three bits; high bits retained.
    pub request_flags: u8,
    pub rows: [EncodedRow; 6],
    pub auxiliary: [u16; 3],
    pub translation: [u16; 3],
    pub scalar: u8,
    /// B221E0's following packed byte: bit0 replaces base; bit7 marks yaw present.
    pub record_flags: u8,
    pub normalized_yaw: u8,
}
/// Dictionary stores raw alias IDs, native1-based indices. None is the actual
/// uncompressed 32-bit alias path, not an unavailable dictionary fallback.
#[derive(Clone, Copy, Debug)]
pub enum AliasEncoding<'a> {
    Raw,
    Dictionary(&'a [u32]),
}
struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl Reader<'_> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        let end = self.offset.checked_add(N).ok_or(CodecError::Truncated)?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(CodecError::Truncated)?;
        let value = slice.try_into().map_err(|_| CodecError::Truncated)?;
        self.offset = end;
        Ok(value)
    }
    fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.bytes::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.bytes()?))
    }
    fn u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
}
impl AnimationCells {
    /// The source reader's nominal capacity needs a spare byte (end>=capacity
    /// fails). Here slice length describes readable payload, not native capacity;
    /// truncation returns an error instead of fabricating its zero-error reads.
    pub fn decode(bytes: &[u8], aliases: AliasEncoding<'_>) -> Result<(Self, usize), CodecError> {
        let mut r = Reader { bytes, offset: 0 };
        let header = r.u8()?;
        let request_flags = r.u8()?;
        let mut rows = [EncodedRow {
            alias: 0,
            category: 0,
            phase: 0,
            custom: [0; 3],
        }; 6];
        for (i, row) in rows.iter_mut().enumerate() {
            row.alias = match aliases {
                AliasEncoding::Raw => r.u32()?,
                AliasEncoding::Dictionary(ids) => {
                    let id = r.u16()?;
                    if id == 0 {
                        0
                    } else {
                        ids.get(usize::from(id - 1)).copied().unwrap_or(0)
                    }
                }
            };
            row.category = r.u16()?;
            row.phase = if i == 0 { r.u16()? } else { u16::from(r.u8()?) };
        }
        for row in &mut rows {
            for c in &mut row.custom {
                *c = r.u16()?;
            }
        }
        let mut auxiliary = [0; 3];
        for c in &mut auxiliary {
            *c = r.u16()?;
        }
        let mut translation = [0; 3];
        for c in &mut translation {
            *c = r.u16()?;
        }
        let scalar = r.u8()?;
        let record_flags = r.u8()?;
        let normalized_yaw = r.u8()?;
        Ok((
            Self {
                header,
                request_flags,
                rows,
                auxiliary,
                translation,
                scalar,
                record_flags,
                normalized_yaw,
            },
            r.offset,
        ))
    }
    /// Re-emit exact native primitive cells into caller-owned storage. No heap
    /// allocation, resource truncation, dictionary substitution or float roundtrip.
    pub fn encode(&self, out: &mut [u8], aliases: AliasEncoding<'_>) -> Result<usize, CodecError> {
        let mut ids = [0u16; 6];
        if let AliasEncoding::Dictionary(table) = aliases {
            for (i, row) in self.rows.iter().enumerate() {
                if row.alias != 0 {
                    let index = table
                        .iter()
                        .position(|&id| id == row.alias)
                        .ok_or(CodecError::AliasNotInDictionary)?;
                    ids[i] = u16::try_from(index + 1).map_err(|_| CodecError::OutOfRange)?;
                }
            }
        }
        if self.rows[1..].iter().any(|row| row.phase > 255) {
            return Err(CodecError::OutOfRange);
        }
        let size = match aliases {
            AliasEncoding::Raw => 96,
            AliasEncoding::Dictionary(_) => 84,
        };
        if out.len() < size {
            return Err(CodecError::OutputTooSmall);
        }
        let mut cursor = 0;
        let mut put = |bytes: &[u8]| {
            out[cursor..cursor + bytes.len()].copy_from_slice(bytes);
            cursor += bytes.len();
        };
        put(&[self.header, self.request_flags]);
        for (i, row) in self.rows.iter().enumerate() {
            match aliases {
                AliasEncoding::Raw => put(&row.alias.to_le_bytes()),
                AliasEncoding::Dictionary(_) => put(&ids[i].to_le_bytes()),
            }
            put(&row.category.to_le_bytes());
            if i == 0 {
                put(&row.phase.to_le_bytes());
            } else {
                put(&[row.phase as u8]);
            }
        }
        for row in &self.rows {
            for c in row.custom {
                put(&c.to_le_bytes());
            }
        }
        for c in self.auxiliary {
            put(&c.to_le_bytes());
        }
        for c in self.translation {
            put(&c.to_le_bytes());
        }
        put(&[self.scalar, self.record_flags, self.normalized_yaw]);
        Ok(cursor)
    }
    /// B1C230 decoded request rows plus B1CD30(key229). Snap metadata belongs
    /// to the selected authored set and is supplied explicitly by the caller.
    pub fn requests(&self, snap: [Option<biped::ScriptedAlias>; 6]) -> biped::SelectedRequests {
        let rows = core::array::from_fn(|i| {
            let row = self.rows[i];
            biped::SelectedRequest {
                alias: resource(row.alias, 0x0c80_0000_0000_0000),
                category: resource(u32::from(row.category), 0x0280_0000_0000_0000),
                phase: if i == 0 {
                    (row.phase as f32 - 32768.0) * 0.000_015_259_255 + 0.5
                } else {
                    (row.phase as f32 - 128.0) * 0.003_937_008 + 0.5
                },
                custom: row.custom.map(decode_coordinate),
                snap_metadata: snap[i],
            }
        });
        let t = self.translation.map(decode_coordinate);
        biped::SelectedRequests {
            rows,
            auxiliary_categories: self
                .auxiliary
                .map(|id| resource(u32::from(id), 0x0280_0000_0000_0000)),
            ground_translation: [t[0], t[1], t[2], 0.0],
            suppress_turn: self.request_flags & 2 != 0,
            enable_snap_metadata: self.request_flags & 4 != 0,
        }
    }
    pub fn record_input<'a>(
        &self,
        movement: &'a biped::MovementInput,
        tick_quantum_us: u64,
    ) -> biped::RecordInput<'a> {
        biped::RecordInput {
            movement,
            replace_current_base: self.record_flags & 1 != 0,
            selected_category_229: resource(u32::from(self.auxiliary[1]), 0x0280_0000_0000_0000),
            normalized_yaw: if self.record_flags & 128 != 0 {
                Some(decode_signed(self.normalized_yaw))
            } else {
                None
            },
            tick_quantum_us,
        }
    }
    /// B1CD30 key306 and585 are not part of SelectedRequests' biped-only DTO.
    pub fn request_scalar(&self) -> f32 {
        decode_signed(self.scalar)
    }
    pub fn request_flag_585(&self) -> bool {
        self.request_flags & 1 != 0
    }
}
fn resource(id: u32, prefix: u64) -> u64 {
    if id == 0 { 0 } else { u64::from(id) | prefix }
}
fn decode_coordinate(x: u16) -> f32 {
    (x as f32 - 32768.0) * 0.000_976_592_3
}
fn decode_signed(x: u8) -> f32 {
    (x as f32 - 128.0) * 0.007_874_016
}
/// Native A689630 writer. Rejects non-native-admissible inputs instead of Rust's
/// saturating float cast; the primitive itself has no saturating float clamp.
pub fn encode_signed(x: f32) -> Result<u8, CodecError> {
    let value = x * 127.0 + 128.5;
    if !value.is_finite() || value < 0.0 || value >= 256.0 {
        return Err(CodecError::OutOfRange);
    }
    Ok((value as i32) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controller_flags_are_native_not_movement_inference() {
        let mut e = EventState::default();
        let mut i = ImpactDecay::default();
        let c = ControllerFacts {
            field_56: 0,
            flags_96: 0,
        };
        assert_eq!(
            c.update_flags(0.016, &e),
            UpdateFlags {
                stop_detection: true,
                frozen: false,
                bypass_base: false,
                disable_air_category: false
            }
        );
        assert!(c.update_flags(0.0, &e).bypass_base);
        e.apply(UpdaterEvent::DisableAirCategory { payload: 2 }, &mut i);
        assert!(!e.disable_air_category);
        e.apply(UpdaterEvent::DisableAirCategory { payload: 3 }, &mut i);
        assert!(e.disable_air_category);
        e.apply(
            UpdaterEvent::Impact {
                drive: 0.25,
                serial: 10,
            },
            &mut i,
        );
        assert_eq!((i.impulse, i.amount, i.age), (0.25, 0.25, 0.0));
        e.apply(
            UpdaterEvent::Impact {
                drive: 0.5,
                serial: 10,
            },
            &mut i,
        );
        assert_eq!(i.impulse, 0.25);
    }
    #[test]
    fn b1b800_raises_with_eighth_power_not_drive_update() {
        let mut i = ImpactDecay {
            amount: 0.5,
            ..ImpactDecay::default()
        };
        raise_impact(&mut i, 0.25);
        assert_eq!(i.amount, 0.5 + (1.0 - 1.0 / 256.0) * 0.25);
        assert_eq!(i.elapsed, 0.0);
        raise_impact(&mut i, 0.125);
        assert_eq!(i.impulse, 0.25);
    }
    fn cells() -> AnimationCells {
        AnimationCells {
            header: 1,
            request_flags: 7,
            rows: [EncodedRow {
                alias: 0x12345678,
                category: 0x229,
                phase: 128,
                custom: [32768, 32769, 32767],
            }; 6],
            auxiliary: [1, 0x1e3, 3],
            translation: [32768, 32769, 32767],
            scalar: 128,
            record_flags: 129,
            normalized_yaw: 255,
        }
    }
    #[test]
    fn record_cells_preserve_widths_flags_and_history_category() {
        let mut c = cells();
        c.rows[0].phase = 65535;
        let mut bytes = [0; 96];
        let n = c.encode(&mut bytes, AliasEncoding::Raw).unwrap();
        assert_eq!(n, 96);
        assert_eq!(&bytes[2..6], &0x12345678u32.to_le_bytes());
        let (d, used) = AnimationCells::decode(&bytes[..n], AliasEncoding::Raw).unwrap();
        assert_eq!((d, used), (c, n));
        let rows = d.requests([None; 6]);
        assert_eq!(rows.auxiliary_categories[1], 0x0280_0000_0000_01e3);
        assert_eq!(rows.rows[0].custom[1], 0.000_976_592_3);
        assert!(rows.suppress_turn && rows.enable_snap_metadata && d.request_flag_585());
        assert_eq!(decode_signed(255), 1.0);
        assert_eq!(decode_signed(128), 0.0);
        for end in 0..n {
            assert_eq!(
                AnimationCells::decode(&bytes[..end], AliasEncoding::Raw),
                Err(CodecError::Truncated)
            );
        }
    }
    #[test]
    fn dictionary_is_one_based_and_never_guesses_missing_aliases() {
        let c = cells();
        let mut bytes = [0; 96];
        let table = [0x12345678];
        let n = c
            .encode(&mut bytes, AliasEncoding::Dictionary(&table))
            .unwrap();
        assert_eq!(n, 84);
        assert_eq!(&bytes[2..4], &[1, 0]);
        assert_eq!(
            AnimationCells::decode(&bytes[..n], AliasEncoding::Dictionary(&table))
                .unwrap()
                .0,
            c
        );
        assert_eq!(
            c.encode(&mut bytes, AliasEncoding::Dictionary(&[])),
            Err(CodecError::AliasNotInDictionary)
        );
        bytes[2] = 2;
        assert_eq!(
            AnimationCells::decode(&bytes[..n], AliasEncoding::Dictionary(&table))
                .unwrap()
                .0
                .rows[0]
                .alias,
            0
        );
    }
    #[test]
    fn specialized_lookup_is_current_only_and_preserves_high_word() {
        let s = SpecializedState {
            standing_age: 2.0,
            slope: -0.25,
            ..SpecializedState::default()
        };
        let mut bits = 0xfeed_face_0000_0000;
        assert!(s.lookup(1085, &mut bits));
        assert_eq!(bits, 0xfeed_face_4000_0000);
        assert!(s.lookup(467, &mut bits));
        assert_eq!(bits, 0xfeed_face_be80_0000);
        assert!(!s.lookup(182, &mut bits));
        assert_eq!(bits, 0xfeed_face_be80_0000);
        assert!(!s.lookup(43, &mut bits));
    }
    #[test]
    fn native_signed_quantizer_and_asin_endpoints() {
        assert_eq!(encode_signed(-1.0), Ok(1));
        assert_eq!(encode_signed(0.0), Ok(128));
        assert_eq!(encode_signed(1.0), Ok(255));
        assert_eq!(encode_signed(f32::NAN), Err(CodecError::OutOfRange));
        assert_eq!(native_asin(-0.0).to_bits(), 0x8000_0000);
        assert_eq!(native_asin(1.0), std::f32::consts::FRAC_PI_2);
        assert_eq!(native_asin(-1.0), -std::f32::consts::FRAC_PI_2);
    }
    #[test]
    fn category_210_is_authored_ancestry_and_zero_retains_it() {
        let mut e = EventState::default();
        e.observe_model_category(0x0280_0000_0000_0300, &[0x210]);
        assert!(e.disable_air_category);
        e.observe_model_category(0, &[]);
        assert!(e.disable_air_category);
        e.observe_model_category(0x0280_0000_0000_0301, &[]);
        assert!(!e.disable_air_category);
        e.observe_model_category(0x0280_0000_0000_0210, &[]);
        assert!(e.disable_air_category);
    }
    #[test]
    fn movement_response_uses_curve_of_projected_native_input() {
        let rest = [CurvePoint {
            time: 1.0,
            value: 0.5,
        }];
        let curve = LinearCurve {
            first: CurvePoint {
                time: 0.0,
                value: 0.0,
            },
            rest: &rest,
        };
        assert_eq!(curve.evaluate(0.5), 0.25);
        let axis = [0.0, 1.0, 0.0, 0.0];
        let response = MovementResponse {
            enabled: true,
            axis,
            input: [3.0, 1.0, 4.0, 0.0],
            curve: Some((curve, 2.0)),
        };
        // Derive using the actual CPU's native estimate, not a rounded sqrt.
        let unit = axis.map(|v| v * inv_length(1.0));
        let p = unit.map(|v| v * dot(unit, response.input));
        let n = dot(p, p);
        assert_eq!(
            response.evaluate(),
            curve.evaluate(clamp((n * inv_length(n)) / 2.0, 0.0, 1.0))
        );
    }
}
