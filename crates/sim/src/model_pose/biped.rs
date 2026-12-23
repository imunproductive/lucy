//! Retained build-104319 Biped3P input producer (9260236F).
//!
//! Native source: LiveHeroPoseInputs.md and LiveHeroPoseBiped.md. This module
//! deliberately owns neither the request bank nor the runtime world. Requests
//! cross the B1D3A0 copy boundary as six complete typed rows. Native world-query
//! and emitted-program metadata producers are fallible, required interfaces.

use super::math;
use lucy_simd::{reciprocal_estimate, reciprocal_sqrt_estimate};

const EPS: f32 = 0.000_119_209_29;
const TINY: f32 = 0.000_000_119_209_29;
const PI: f32 = std::f32::consts::PI;
const TAU: f32 = std::f32::consts::TAU;
const INV_PI: f32 = 0.318_309_87;
const INV_TAU: f32 = 0.159_154_94;
const HALF_PI_INV: f32 = 0.636_619_75;
const AIR_MASK: u32 = 0x0080_000c;
const CATEGORY: u64 = 0x0280_0000_0000_0000;
const ALIAS: u64 = 0x0c80_0000_0000_0000;
const CHANNEL: u64 = 0x0d80_0000_0000_0000;
const FNV: u32 = 2_166_136_261;

fn min(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}
fn max(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}
fn clamp(x: f32, lo: f32, hi: f32) -> f32 {
    max(min(x, hi), lo)
}
fn dot(a: [f32; 4], b: [f32; 4]) -> f32 {
    (a[1] * b[1] + a[0] * b[0]) + a[2] * b[2]
}
fn add(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| a[i] - b[i])
}
fn scale(a: [f32; 4], k: f32) -> [f32; 4] {
    a.map(|v| v * k)
}
fn rsqrt(x: f32) -> f32 {
    let r = reciprocal_sqrt_estimate(x);
    (3.0 - x * (r * r)) * (r * 0.5)
}
fn reciprocal(x: f32) -> f32 {
    let r = reciprocal_estimate(x);
    (2.0 - x * r) * r
}

/// Native sign-dependent 1.5/exponent-bit reduction. Not `%`, rem_euclid,
/// double-precision modulo, nor the CRT A75AFC0 implementation.
fn wrap(x: f32, factor: f32, period: f32) -> f32 {
    let (factor, period) = if x < 0.0 {
        (-factor, -period)
    } else {
        (factor, period)
    };
    let mut bits = (factor * x + 1.5).to_bits();
    let exponent = ((bits >> 23).wrapping_sub(127)) as i8;
    if exponent > 0 {
        bits = (bits.wrapping_shl(exponent as u32) & 0x007f_ffff) | 0x3f80_0000;
    }
    (f32::from_bits(bits) - 1.5) * period
}
fn wrap_pi(x: f32) -> f32 {
    wrap(x, INV_TAU, TAU)
}
fn wrap_normalized(x: f32) -> f32 {
    wrap(x, 0.5, 2.0)
}

/// A69B820(target,current,alpha), used by BOTH locomotion return branches.
fn phase_lerp(target: f32, current: f32, alpha: f32) -> f32 {
    let current = (current + current) - 1.0;
    let delta = wrap_normalized(((target + target) - 1.0) - current);
    let value = wrap_normalized(delta * alpha + current) + 1.0;
    let value = if value < EPS || value > 1.999_880_8 {
        0.0
    } else {
        value
    };
    value * 0.5
}

/// A75B010's native proportional approach, including epsilon and overshoot.
fn approach(rate: f32, current: f32, target: f32, dt: f32, epsilon: f32) -> f32 {
    let delta = target - current;
    if delta.abs() <= epsilon {
        return target;
    }
    let step = (delta * rate) * dt;
    if (delta >= 0.0 && step > delta) || (delta < 0.0 && step < delta) {
        target
    } else {
        step + current
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BipedError {
    NativeMathUnavailable,
    LocomotionEvaluationUnavailable,
    WorldProducerUnavailable,
    InvalidTickQuantum,
}

/// The two CRT calls are different: B410A04 is atan2f, B411A48 is atanf.
/// A75AFC0 is CRT angle normalization (bounded angles need only one subtraction).
/// A caller must connect exact native kernels; host libm parity is not assumed.
pub trait NativeAngles {
    fn atan2(&mut self, y: f32, x: f32) -> Result<f32, BipedError>;
    fn atan(&mut self, x: f32) -> Result<f32, BipedError>;
    fn normalize(&mut self, angle: f32) -> Result<f32, BipedError>;
}

/// 9288D2C6, inline at 9260236F+8. All fields are authored, even zero values.
#[derive(Clone, Copy, Debug)]
pub struct TurnParameters {
    /// m_8F5C8462, descriptor+16.
    pub category_disabling_turn: u64,
    /// m_946D26E1, +24; m_1E8E92CC,+28.
    pub segment_degrees: f32,
    pub residual_limit_degrees: f32,
    /// m_54A12FD0,+32; m_1E2C4675,+36.
    pub rate_a_degrees: f32,
    pub rate_b_degrees: f32,
    /// m_20FDCFD4,+40; m_FDE68C76,+44; m_46715402,+48.
    pub profile_a: f32,
    pub profile_b: f32,
    pub speed_to_threshold: f32,
    /// m_AAA3BF24,+52 (inverted by B21E40).
    pub disable_record_yaw_correction: bool,
}

/// 1AC9AD09 inline descriptor+104. B21E40 swaps the first two floats
/// into B1BAE0's min/max argument order, and likewise the second pair.
#[derive(Clone, Copy, Debug)]
pub struct LocomotionParameters {
    pub max_percent: f32,           // m_F59C2982,+104
    pub min_percent: f32,           // m_FDE9FD5F,+108
    pub alternate_max_percent: f32, // m_B93FC63C,+112
    pub alternate_min_percent: f32, // m_1C8AB680,+116
    pub evaluate_each_update: bool, // m_D5BD125F,+120
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScriptedAlias {
    pub alias: u64,         // 8C8C0627.m_animAlias
    pub residual_min: f32,  // m_3AE19A5A.X
    pub residual_max: f32,  // m_3AE19A5A.Y
    pub minimum_phase: f32, // m_ECF77C3E
    pub reset_latch: bool,  // m_1D4B8A76
}

/// The separately embedded world-helper configuration is passed to the native
/// world producer without inventing values for a missing embedded instance.
#[derive(Clone, Copy, Debug)]
pub struct AirParameters {
    pub velocity_error: f32,     // 90A7ED45.m_49E588F9,+8
    pub position_error: f32,     // m_DFB938B5,+12
    pub vertical_error: f32,     // m_19200BF3,+16
    pub planar_error: f32,       // m_497FCCBA,+20
    pub reset_on_category: bool, // m_045DF1C0,+24
    pub reset_on_flag: bool,     // m_F95CD266,+25
}
#[derive(Clone, Copy, Debug)]
pub struct GroundParameters {
    pub blend: f32,                    // E0AB3A20.m_905D7AF5,+8
    pub rate: f32,                     // m_C4CF79DF,+12
    pub radius: f32,                   // m_AF53E766,+16
    pub lower: f32,                    // m_8B7B8174,+20
    pub upper: f32,                    // m_C006DE45,+24
    pub add_request_translation: bool, // m_8A322195,+28
    pub retain_on_miss: bool,          // m_A454E722,+29
}
#[derive(Clone, Debug)]
pub struct BipedConfig {
    pub turn: TurnParameters,
    pub locomotion: LocomotionParameters,
    pub scripted_aliases: Box<[ScriptedAlias]>,
    pub air: Option<AirParameters>,       // m_A6400617,descriptor+88
    pub ground: Option<GroundParameters>, // m_045D3D91,descriptor+96
    pub impact_decay: f32,                // m_37258175,+124, retained only if >0
    pub impact_scale: f32,                // m_8F2AC198,+128, retained only if >0
    pub stop_duration: f32,               // m_5F21028B,+132, floored at0
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelectedRequest {
    pub alias: u64,
    pub category: u64,
    pub phase: f32,
    pub custom: [f32; 3],
    /// Actual alias metadata's C4C5D924 row, not a category-name heuristic.
    pub snap_metadata: Option<ScriptedAlias>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectedRequests {
    pub rows: [SelectedRequest; 6],
    /// Request set+192,+200,+208; also included in the native phase cache key.
    pub auxiliary_categories: [u64; 3],
    /// Request set+224, supplied to the ground producer after locomotion.
    pub ground_translation: [f32; 4],
    pub suppress_turn: bool,        // +245
    pub enable_snap_metadata: bool, // +246
}

/// Snapshot of native mover facts. The two rotations intentionally differ:
/// B72870 reads raw movement+80; B72760 includes the supplied parent transform.
#[derive(Clone, Copy, Debug)]
pub struct MovementInput {
    pub frame: u32,
    pub flags: u32,
    pub time_scale: f32,
    pub encoded_pitch: i16,
    pub movement_rotation: [f32; 4],
    pub resolved_rotation: [f32; 4],
    pub animation_velocity: [f32; 4], // B73CF0, not B73D60
    pub world_velocity: [f32; 4],     // B73D60, including platform velocity
    pub position: [f32; 4],           // B72A50
    pub input: [i8; 2],               // mover+32,+33
    pub secondary_input: [i8; 2],     // mover+34,+35
    pub last_input_frame: u32,        // mover+36, FFFFFFFF is meaningful
    pub parent_identity: u32,         // B24650's effective parent,0 is native null
    pub platform_transform: Option<[[f32; 4]; 4]>, // B72CB0 result
    pub field_208: u32,               // present only with flag0x40; animation value, not a pointer
    pub vertical_velocity: f32,       // mover+148
    pub gravity_scale: f32,           // mover+24; B1E7F0 multiplies by -10
    pub surface_type: u8,             // mover+268; flags0x80 and type2..5 clear air bits
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameSelector {
    Current,
    Record,
}

#[derive(Clone, Copy, Debug)]
pub struct UpdateInput<'a> {
    pub movement: &'a MovementInput,
    pub requests: Option<&'a SelectedRequests>,
    pub dt: f32,
    pub tick_quantum_us: u64,
    pub stop_detection: bool,       // update-context+56
    pub frozen: bool,               // update-context+57
    pub has_compiled_set: bool,     // update-context+8 is non-null
    pub bypass_base: bool,          // specialized producer's frame+549
    pub disable_air_category: bool, // specialized producer's frame+551
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct YawState {
    min_rate: f32,
    max_rate: f32,
    limit: f32,
    segment: f32,
    coefficient: f32,
    profile_min: f32,
    profile_max: f32,
    base: f32,
    progress: f32,
    target: f32,
    omega: f32,
    direction: u32,
    presentation: u32,
    checked: bool,
    reversed: bool,
    just_reset: bool,
    present_turns: bool,
    platform_yaw: f32,
    residual: f32,
    previous_allow: bool,
    enabled: bool,
}
impl YawState {
    fn new(p: TurnParameters) -> Self {
        let mut s = Self {
            min_rate: f32::from_bits(1_074_137_746),
            max_rate: f32::from_bits(1_076_333_878),
            limit: f32::from_bits(1_070_141_403),
            segment: f32::from_bits(1_074_137_746),
            coefficient: 0.1,
            profile_min: 1.2,
            profile_max: 1.4,
            base: 0.0,
            progress: 0.0,
            target: f32::MAX,
            omega: 0.0,
            direction: 0,
            presentation: 0,
            checked: false,
            reversed: false,
            just_reset: true,
            present_turns: true,
            platform_yaw: 0.0,
            residual: 0.0,
            previous_allow: false,
            enabled: false,
        };
        let segment = p.segment_degrees * 0.017_453_292;
        if segment < EPS || segment > 6.283_066_3 {
            s.segment = 0.0;
            return s;
        }
        s.enabled = true;
        if segment > 0.0 {
            s.segment = segment;
        }
        let limit = p.residual_limit_degrees * 0.017_453_292;
        if limit > 0.0 {
            s.limit = limit;
        }
        s.limit = min(s.segment * 0.9, s.limit);
        if p.speed_to_threshold > 0.0 {
            s.coefficient = p.speed_to_threshold;
        }
        let a = p.rate_a_degrees * 0.017_453_292;
        let b = p.rate_b_degrees * 0.017_453_292;
        let (a, b) = if a > b { (b, a) } else { (a, b) };
        if a > 0.0 {
            s.min_rate = a;
        }
        if b > 0.0 {
            s.max_rate = b;
        }
        let (a, b) = if p.profile_a > p.profile_b {
            (p.profile_b, p.profile_a)
        } else {
            (p.profile_a, p.profile_b)
        };
        if a > 0.0 {
            s.profile_min = a;
        }
        if b > 0.0 {
            s.profile_max = b;
        }
        s
    }
    fn effective_base(&self) -> f32 {
        if self.direction != 0 {
            self.progress + self.base
        } else {
            self.base
        }
    }
    fn normalized_residual(&self) -> f32 {
        if self.target == f32::MAX {
            0.0
        } else {
            wrap_pi(self.target - self.effective_base()) * INV_PI
        }
    }
    // A673390 clears active progress BEFORE the sentinel-residual calculation.
    fn reset(&mut self, target: f32, residual_radians: f32) {
        self.progress = 0.0;
        self.target = f32::MAX;
        self.omega = 0.0;
        self.direction = 0;
        self.checked = false;
        self.reversed = false;
        let correction = if residual_radians == f32::MAX {
            self.normalized_residual() * -PI
        } else {
            -residual_radians
        };
        self.base = wrap_pi(clamp(correction, -self.limit, self.limit) + target);
        self.target = target;
        self.just_reset = true;
    }
    fn threshold(&self) -> f32 {
        self.limit - max(min(self.omega * self.coefficient, self.limit * 0.5), 0.0)
    }
    fn requested_segment(&self, threshold: f32) -> Option<(u32, f32)> {
        let delta = wrap_pi(self.target - self.effective_base());
        let magnitude = delta.abs();
        if magnitude <= threshold {
            return None;
        }
        if delta <= 0.0 {
            Some((
                1,
                min(self.segment - (magnitude - self.limit), self.segment),
            ))
        } else {
            Some((2, max(magnitude - self.limit, 0.0)))
        }
    }
    fn start(&mut self, threshold: f32) {
        self.checked = true;
        if let Some((direction, progress)) = self.requested_segment(threshold) {
            self.direction = direction;
            self.progress = progress;
            self.presentation = u32::from(self.present_turns) + 1;
            if direction == 1 {
                self.presentation = 1;
                self.base = wrap_pi(self.base - self.segment);
            }
            self.reversed = false;
        } else {
            self.progress = 0.0;
        }
    }
    #[expect(
        clippy::assign_op_pattern,
        reason = "A673E90 preserves the native source-before-retained-value ADDSS operand order"
    )]
    fn continue_segment(&mut self, threshold: f32, dt: f32) {
        if let Some((direction, mut progress)) = self.requested_segment(threshold) {
            if self.direction == direction {
                progress = if direction == 2 {
                    max(self.progress, self.progress + progress)
                } else {
                    min(self.progress, self.progress - (self.segment - progress))
                };
                self.progress = progress;
            } else if self.present_turns {
                self.reversed = true;
                self.presentation = u32::from(direction != 1) + 1;
            }
            self.direction = direction;
            if direction == 2 {
                while self.progress > self.segment {
                    self.progress -= self.segment;
                    self.base = wrap_pi(self.base + self.segment);
                }
            } else {
                while self.progress < 0.0 {
                    self.progress += self.segment;
                    self.base = wrap_pi(self.base - self.segment);
                }
            }
        }
        let speed_weight = if self.max_rate > self.min_rate {
            clamp(
                (self.omega * 1.5 - self.min_rate) / (self.max_rate - self.min_rate),
                0.0,
                1.0,
            )
        } else {
            0.0
        };
        let mut p = clamp(self.progress / self.segment, 0.0, 1.0);
        if self.direction == 1 {
            p = 1.0 - p;
        }
        let triangle = if p > 0.5 { 2.0 - (p + p) } else { p + p };
        let rate = ((self.max_rate - self.min_rate) * speed_weight + self.min_rate) * dt;
        let mut step = rate * ((self.profile_max - self.profile_min) * triangle + self.profile_min);
        if self.direction != 2 {
            step = -step;
        }
        self.progress = step + self.progress;
        if (self.direction == 2 && self.progress >= self.segment)
            || (self.direction == 1 && self.progress <= 0.0)
        {
            if self.direction == 2 {
                self.progress = self.segment;
                self.base = wrap_pi(self.segment + self.base);
            } else {
                self.progress = 0.0;
            }
            self.checked = false;
            self.direction = 0;
        }
    }
    fn update_target(&mut self, target: f32, dt: f32, suppress: bool) {
        if !self.just_reset {
            let speed = if dt >= EPS {
                wrap_pi(self.target - target).abs() / dt
            } else {
                0.0
            };
            self.omega = (speed - self.omega) * 0.033_333_335 + self.omega;
        }
        self.just_reset = false;
        if self.direction != 0
            || !self.checked
            || (target - self.target).abs() > 0.000_001_192_092_9
        {
            self.target = target;
            let threshold = self.threshold();
            if suppress {
                self.direction = 0;
            } else if self.direction != 0 {
                self.continue_segment(threshold, dt);
            } else {
                self.start(threshold);
            }
        }
    }
    fn correct_base(&mut self, normalized_yaw: f32) {
        // A673500 explicitly reloads yaw+8 (limit), NOT the speed-shrunk threshold.
        self.base = wrap_pi(normalized_yaw * PI);
        if self.direction == 0 {
            self.start(self.limit);
        } else {
            self.continue_segment(self.limit, 0.0);
        }
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "A673250 keeps the independent native turn-control inputs explicit"
    )]
    fn update(
        &mut self,
        target: f32,
        dt: f32,
        allow: bool,
        snap: bool,
        suppress: bool,
        reparent: bool,
        platform_yaw: f32,
    ) {
        if !self.enabled || dt == 0.0 {
            return;
        }
        if snap || (allow && !self.previous_allow) {
            self.reset(target, self.residual * PI);
        } else if reparent {
            let delta = wrap_pi(self.platform_yaw - platform_yaw);
            self.target = wrap_pi(delta + self.target);
            self.base = wrap_pi(delta + self.base);
        }
        self.update_target(target, dt, suppress);
        self.residual = if snap {
            0.0
        } else if allow {
            self.normalized_residual()
        } else {
            max((1.0 - dt) - dt, 0.0) * self.residual
        };
        self.platform_yaw = platform_yaw;
        self.previous_allow = allow && !snap;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PhaseState {
    phase: f32,
    distance: f32,
    rate: f32,
    min: f32,
    max: f32,
    alternate_phase: f32,
    alternate_distance: f32,
    alternate_rate: f32,
    alternate_min: f32,
    alternate_max: f32,
    channel_low: u32,
    hash: u32,
    evaluate_each_update: bool,
}
impl PhaseState {
    fn new(p: LocomotionParameters) -> Self {
        let mut s = Self {
            phase: 0.0,
            distance: 6.0,
            rate: 0.0,
            min: 0.25,
            max: 1.5,
            alternate_phase: 0.0,
            alternate_distance: 6.0,
            alternate_rate: 0.0,
            alternate_min: 0.25,
            alternate_max: 1.5,
            channel_low: 0,
            hash: FNV,
            evaluate_each_update: p.evaluate_each_update,
        };
        if p.min_percent >= 0.0 {
            s.min = p.min_percent * 0.01;
        }
        if p.max_percent > EPS {
            s.max = p.max_percent * 0.01;
        }
        if p.alternate_min_percent >= 0.0 {
            s.alternate_min = p.alternate_min_percent * 0.01;
        }
        if p.alternate_max_percent > EPS {
            s.alternate_max = p.alternate_max_percent * 0.01;
        }
        s
    }
    fn decay(&mut self, dt: f32) {
        let k = clamp(dt * 8.0, 0.0, 1.0);
        self.phase = phase_lerp(0.0, self.phase, k);
        self.alternate_phase = phase_lerp(0.0, self.alternate_phase, k);
    }
}

/// Metadata rows stay in authored order. B1F230 uses the first positive matching
/// row, not a map's last value. The caller retains these with compiled assets.
#[derive(Clone, Copy, Debug)]
pub struct ChannelMetadata {
    pub channel: u64,
    pub value: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct EmittedSample<'a> {
    pub channel: u64,
    pub duration: f32, // pose-row+16, NOT a guessed stride period
    pub metadata: &'a [ChannelMetadata],
}
#[derive(Clone, Copy, Debug)]
pub enum LocomotionCommand<'a> {
    Sample(EmittedSample<'a>),
    /// Opcode5 with payload mode1; other blends are intentionally ignored here.
    BlendModeOne(f32),
    Other,
}
pub trait LocomotionEvaluation {
    /// Called at B1E500, after B24650 and before the air/ground helpers. `view`
    /// is the SAME selected current/record biped frame, including OLD phases;
    /// selected requests are this update's B1D3A0 copy. The parent resolves the
    /// compiled default root with native parameter precedence and emits commands
    /// in native order. It must not recursively update the biped.
    fn evaluate<'a>(
        &'a mut self,
        view: ParameterView<'_>,
        requests: Option<&SelectedRequests>,
    ) -> Result<&'a [LocomotionCommand<'a>], BipedError>;
}

fn cycle_distance(sample: EmittedSample<'_>, alternate: bool) -> [f32; 2] {
    let index = match sample.channel.checked_sub(CHANNEL) {
        Some(0x44..=0x47) => (sample.channel - CHANNEL - 0x44) as usize,
        Some(0x9f..=0xa2) => (sample.channel - CHANNEL - 0x9f + 4) as usize,
        _ => return [-1.0, -1.0],
    };
    let primary = CHANNEL + [0x4c, 0x4d, 0x4e, 0x4f, 0xa3, 0xa4, 0xa5, 0xa6][index];
    let secondary = CHANNEL + 0xd05 + index as u64;
    let mut result = [-1.0, -1.0];
    for row in sample.metadata {
        if result[0] < 0.0 && row.channel == primary && row.value > 0.004 {
            result[0] = row.value;
        }
        if alternate && result[1] < 0.0 && row.channel == secondary && row.value > 0.004 {
            result[1] = row.value;
        }
    }
    result
}
fn hash_bytes(mut hash: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        hash = (hash ^ u32::from(byte)).wrapping_mul(16_777_619);
    }
    hash
}
fn phase_hash(base: &BaseFrame, requests: Option<&SelectedRequests>) -> u32 {
    let hash = hash_bytes(FNV, &base.category.to_le_bytes());
    let heading = base.secondary_heading * 5.092_958;
    let rounded = (if heading >= 0.0 {
        heading + 0.5
    } else {
        heading - 0.5
    }) as i32;
    let mut hash = hash_bytes(hash, &rounded.to_le_bytes());
    if let Some(requests) = requests {
        for row in requests.rows {
            hash = hash_bytes(hash, &row.alias.to_le_bytes());
            hash = hash_bytes(hash, &row.category.to_le_bytes());
        }
        for category in requests.auxiliary_categories {
            hash = hash_bytes(hash, &category.to_le_bytes());
        }
    }
    hash
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BaseFrame {
    frame: u32,
    timestamps: [u32; 7], // +4..28; elapsed lookup indices0..4
    previous_category: u64,
    category: u64,
    secondary: [f32; 4],
    combined_input: [f32; 4],
    rotation: [f32; 4],
    rotation_yaw: f32,
    local_heading: f32,
    secondary_magnitude: f32,
    secondary_heading: f32,
    planar_squared: f32,
    stopped_duration: f32,
    input_heading: f32,
    input_duration: f32,
    velocity_heading: f32,
    world_heading: f32,
    smoothed_world_heading: f32,
    filtered_local_heading: f32,
    folded_world_heading: f32,
    filtered_planar_speed: f32,
    local_velocity: [f32; 3],
    signed_xy_speed: f32,
    planar_speed: f32,
    time_scale: f32,
    signed_yz_speed: f32,
    speed: f32,
    stop_duration: f32,
    remaining_stop: f32,
    moving: bool,
    stopped: bool,
}
impl BaseFrame {
    fn new(stop_duration: f32) -> Self {
        Self {
            frame: 0,
            timestamps: [0; 7],
            previous_category: CATEGORY + 6,
            category: 0,
            secondary: [0.0; 4],
            combined_input: [0.0; 4],
            rotation: [0.0; 4],
            rotation_yaw: 0.0,
            local_heading: 0.0,
            secondary_magnitude: 0.0,
            secondary_heading: 0.0,
            planar_squared: 0.0,
            stopped_duration: 100.0,
            input_heading: 0.0,
            input_duration: 100.0,
            velocity_heading: 0.0,
            world_heading: 0.0,
            smoothed_world_heading: 0.0,
            filtered_local_heading: 0.0,
            folded_world_heading: 0.0,
            filtered_planar_speed: 0.0,
            local_velocity: [0.0; 3],
            signed_xy_speed: 0.0,
            planar_speed: 0.0,
            time_scale: 1.0,
            signed_yz_speed: 0.0,
            speed: 0.0,
            stop_duration: max(0.0, stop_duration),
            remaining_stop: 0.0,
            moving: false,
            stopped: false,
        }
    }
    fn elapsed(&self, index: usize, quantum: u64) -> f32 {
        elapsed(self.frame, self.timestamps[index], quantum)
    }
    fn stopping(&self, quantum: u64) -> bool {
        self.remaining_stop > EPS && self.elapsed(0, quantum) < self.remaining_stop
    }
}
fn elapsed(frame: u32, stamp: u32, quantum: u64) -> f32 {
    let delta = if stamp == u32::MAX {
        frame
    } else if frame >= stamp {
        frame.wrapping_sub(stamp)
    } else {
        return 0.0;
    };
    delta as f32 / (1_000_000.0 / quantum_float(quantum))
}
fn elapsed_product(frame: u32, stamp: u32, quantum: u64) -> f32 {
    let delta = if stamp == u32::MAX {
        frame
    } else if frame >= stamp {
        frame.wrapping_sub(stamp)
    } else {
        return 0.0;
    };
    (0.000_001 / (1.0 / quantum_float(quantum))) * delta as f32
}
fn quantum_float(quantum: u64) -> f32 {
    let value = (quantum as i64) as f32;
    if (quantum as i64) < 0 {
        value + 1.844_674_4e19
    } else {
        value
    }
}
fn decode_input(input: [i8; 2]) -> ([f32; 4], f32) {
    let v = [
        max(-1.0, input[0] as f32 * 0.007_874_016),
        0.0,
        max(-1.0, input[1] as f32 * 0.007_874_016),
        0.0,
    ];
    let squared = dot(v, v);
    if squared < 0.004 {
        return (v, 0.0);
    }
    let inverse = rsqrt(squared);
    if squared > 0.996 {
        (scale(v, inverse), 1.0)
    } else {
        (v, reciprocal(inverse))
    }
}
fn angle<A: NativeAngles>(angles: &mut A, v: [f32; 4], minimum: f32) -> Result<f32, BipedError> {
    if v[2] * v[2] + v[0] * v[0] <= minimum {
        Ok(0.0)
    } else {
        angles.atan2(v[0], v[2])
    }
}
fn angle_approach<A: NativeAngles>(
    angles: &mut A,
    rate: f32,
    current: f32,
    target: f32,
    dt: f32,
    epsilon: f32,
) -> Result<f32, BipedError> {
    let delta = target - current;
    if delta.abs() > PI {
        let offset = TAU - delta.abs();
        let target = (if delta > 0.0 { -offset } else { offset }) + current;
        angles.normalize(approach(rate, current, target, dt, epsilon))
    } else {
        Ok(approach(rate, current, target, dt, epsilon))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ImpactState {
    impulse: f32,
    initial: f32,
    amount: f32,
    decay: f32,
    gain: f32,
    age: f32,
    since_update: f32,
}
impl ImpactState {
    fn new(config: &BipedConfig) -> Self {
        Self {
            impulse: 0.0,
            initial: 0.0,
            amount: 0.0,
            decay: if config.impact_decay > 0.0 {
                config.impact_decay
            } else {
                5.0
            },
            gain: if config.impact_scale > 0.0 {
                config.impact_scale
            } else {
                1.0
            },
            age: 0.0,
            since_update: 1000.0,
        }
    }
    #[expect(
        clippy::assign_op_pattern,
        reason = "B1E530 preserves the native decay-factor-before-retained-value MULSS order"
    )]
    fn update(&mut self, dt: f32) {
        self.impulse = if self.impulse <= 0.01 {
            0.0
        } else {
            max(0.0, self.impulse - (dt * self.initial) * 20.0)
        };
        if self.amount <= 0.0001 {
            self.amount = 0.0;
        } else {
            let v = if self.initial <= 0.001 {
                1.0
            } else {
                1.0 - self.impulse / self.initial
            };
            self.amount =
                (1.0 - clamp(((v * v) * (v * v)) * (dt * self.decay), 0.001, 0.999)) * self.amount;
        }
        self.age = min(dt + self.age, 100.0);
    }
}

/// Retained B1DA00 result from the preceding updater call. B24EE0 reads it
/// BEFORE this call's locomotion evaluation and BEFORE B1DA00 overwrites it.
#[derive(Clone, Copy, Debug)]
pub struct GroundProduced {
    pub normal: [f32; 4],
    pub height: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct AirUpdateFacts {
    pub previous_flags: u32,
    pub previous_vertical_velocity: f32,
    pub reset_on_category: bool,
}

/// Required world-produced result, at B1E7F0/B1DA00's exact ordered boundary.
/// These are native quantities, not normalized pose parameters or defaults.
#[derive(Clone, Copy, Debug)]
pub struct WorldProduced {
    pub has_air_prediction: bool, // B1E7F0 return; clears old/current air flags when false
    pub air_phase: f32,           // B1E7F0 retained state+144 (B237E0 getter43)
    pub ground_normal: [f32; 4],  // B1DA00 retained normal
    pub ground_height: f32,
}
/// World owns collision queries and their retained trajectory/sampling state.
/// This interface is mandatory even when the authored ground config is absent:
/// the native air helper can still run. Returning unavailable is an error.
pub trait WorldProducer {
    fn update_air_then_ground(
        &mut self,
        input: &UpdateInput<'_>,
        view: ParameterView<'_>,
        air: Option<AirParameters>,
        ground: Option<GroundParameters>,
        facts: AirUpdateFacts,
    ) -> Result<WorldProduced, BipedError>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BipedFrame {
    base: BaseFrame,
    yaw: YawState,
    phase: PhaseState,
    impact: ImpactState,
    first_position: [f32; 4],
    ground_normal: [f32; 4],
    ground_xz: [f32; 2],
    ground_height: f32,
    slope_pitch: f32,
    slope_roll: f32,
    first_position_marker: f32,
    air_category: u64,
    air_count: f32,
    relative_heading: f32,
    pitch: f32,
    movement_rotation: [f32; 4],
    movement_yaw: f32,
    movement_pitch: f32,
    movement_frame: u32,
    flags: u32,
    field_208: u32,
    vertical_velocity: f32,
    category_aux: u64,
    previous_category_aux: u64,
    previous_flags: u32,
    previous_vertical_velocity: f32,
    published_yaw: f32,
    parent_identity: u32,
    snap_latch: bool,
    bypass_base: bool,
    frozen: bool,
    disable_air_category: bool,
    impact_output: f32,
}
impl BipedFrame {
    fn new(config: &BipedConfig) -> Self {
        Self {
            base: BaseFrame::new(config.stop_duration),
            yaw: YawState::new(config.turn),
            phase: PhaseState::new(config.locomotion),
            impact: ImpactState::new(config),
            first_position: [0.0; 4],
            ground_normal: [0.0, 1.0, 0.0, 0.0],
            ground_xz: [0.0; 2],
            ground_height: 0.0,
            slope_pitch: 0.0,
            slope_roll: 0.0,
            first_position_marker: -1.0,
            air_category: 0,
            air_count: 0.0,
            relative_heading: 0.0,
            pitch: 0.0,
            movement_rotation: [0.0; 4],
            movement_yaw: 0.0,
            movement_pitch: 0.0,
            movement_frame: 0,
            flags: 0,
            field_208: 0,
            vertical_velocity: 0.0,
            category_aux: 0,
            previous_category_aux: 0,
            previous_flags: 0,
            previous_vertical_velocity: 0.0,
            published_yaw: 0.0,
            parent_identity: 0,
            snap_latch: false,
            bypass_base: false,
            frozen: false,
            disable_air_category: false,
            impact_output: 0.0,
        }
    }
}

/// Immutable callback/lookup snapshot. No requests/default fallback is done by
/// this view. In particular phase47 belongs to the PARENT's B1CD30 request bank.
#[derive(Clone, Copy)]
pub struct ParameterView<'a> {
    frame: &'a BipedFrame,
    tick_quantum_us: u64,
}
impl ParameterView<'_> {
    pub fn lookup(self, key: u32, out: &mut u64) -> bool {
        self.frame.lookup(key, self.tick_quantum_us, out)
    }
}

/// E5F490 retains24 frames. Only the separate1498 row is needed by B24120.
/// Missing-yaw is the native FLT_MAX sentinel, NOT a missing producer's zero.
#[derive(Clone, Copy, Debug)]
pub struct RecordedYaw {
    pub frame: u32,
    pub normalized_yaw: f32,
}
#[derive(Clone, Copy, Debug)]
struct YawHistory {
    rows: [RecordedYaw; 24],
    newest: usize,
    len: usize,
}
impl YawHistory {
    fn new() -> Self {
        Self {
            rows: [RecordedYaw {
                frame: u32::MAX,
                normalized_yaw: f32::MAX,
            }; 24],
            newest: 0,
            len: 0,
        }
    }
    fn push(&mut self, row: RecordedYaw) -> bool {
        // E5F490 ignores equal/older frames and decrements the physical slot.
        if self.len > 0 && row.frame <= self.rows[self.newest].frame {
            return false;
        }
        self.newest = (self.newest + 23) % 24;
        self.rows[self.newest] = row;
        self.len = (self.len + 1).min(24);
        true
    }
    fn newest_frame(&self) -> Option<u32> {
        if self.len == 0 {
            None
        } else {
            Some(self.rows[self.newest].frame)
        }
    }
    // B24120/ADE4E0 check the PHYSICAL ring slot against count, even before
    // the ring fills. Preserve that guard rather than exposing unadmitted data.
    fn value(&self, slot: usize) -> f32 {
        if slot < self.len {
            self.rows[slot].normalized_yaw
        } else {
            0.0
        }
    }
    fn sample(&self, frame: u32) -> Option<(f32, bool)> {
        if self.len == 0
            || frame > self.rows[self.newest].frame
            || frame < self.rows[(self.newest + self.len - 1) % 24].frame
        {
            return None;
        }
        let mut slot = self.newest;
        let mut newer = None;
        while frame < self.rows[slot].frame {
            newer = Some(slot);
            slot = (slot + 1) % 24;
        }
        let row = self.rows[slot];
        let mut value = self.value(slot);
        if value == f32::MAX {
            return Some((value, false));
        }
        if frame > row.frame {
            if let Some(next) = newer {
                let next_frame = self.rows[next].frame;
                if next_frame > row.frame {
                    let next_value = self.value(next);
                    if next_value == f32::MAX {
                        return Some((value, false));
                    }
                    let delta = wrap_normalized(next_value - value);
                    value += (frame - row.frame) as f32 / (next_frame - row.frame) as f32 * delta;
                }
            }
        }
        Some((value, true))
    }
}

/// Allocation-free native updater snapshot, separate from model-pose history.
#[derive(Clone, Copy, Debug)]
pub struct RetainedState {
    current: BipedFrame,
    record: BipedFrame,
    history: YawHistory,
    ground: GroundProduced,
    tick_quantum_us: u64,
}

#[derive(Debug)]
pub struct Biped {
    config: BipedConfig,
    current: BipedFrame,
    record: BipedFrame,
    history: YawHistory,
    tick_quantum_us: u64,
    ground: GroundProduced,
}
impl Biped {
    pub fn new(mut config: BipedConfig, tick_quantum_us: u64) -> Result<Self, BipedError> {
        if tick_quantum_us == 0 {
            return Err(BipedError::InvalidTickQuantum);
        }
        // B23CE0 retains FIRST duplicate alias and omits phase>0.99988079 rows.
        for row in &mut config.scripted_aliases {
            if row.residual_min > row.residual_max {
                std::mem::swap(&mut row.residual_min, &mut row.residual_max);
            }
            row.minimum_phase = max(0.0, row.minimum_phase);
        }
        let current = BipedFrame::new(&config);
        Ok(Self {
            config,
            current,
            record: current,
            history: YawHistory::new(),
            tick_quantum_us,
            ground: GroundProduced {
                normal: [0.0; 4],
                height: 0.0,
            },
        })
    }
    pub fn view(&self, selector: FrameSelector) -> ParameterView<'_> {
        ParameterView {
            frame: match selector {
                FrameSelector::Current => &self.current,
                FrameSelector::Record => &self.record,
            },
            tick_quantum_us: self.tick_quantum_us,
        }
    }
    pub fn lookup(&self, key: u32, selector: FrameSelector, out: &mut u64) -> bool {
        self.view(selector).lookup(key, out)
    }
    /// B21850, explicit configuration/restore boundary, not an automatic render
    /// tick history shift. Parent model frame-pool history is independent.
    pub fn copy_current_to_record(&mut self) {
        self.record = self.current;
    }
    pub fn push_recorded_yaw(&mut self, row: RecordedYaw) -> bool {
        self.history.push(row)
    }
    /// B1E530's optional-impulse entry, for the separately scheduled specialized
    /// updater. B237E0 itself calls it with no impulse through B1D9C0.
    pub fn update_impact(&mut self, dt: f32, impulse: Option<f32>) {
        if let Some(impulse) = impulse {
            self.current.add_impact(dt, impulse);
        }
        self.current.impact.update(dt);
    }
    pub fn save_state(&self) -> RetainedState {
        RetainedState {
            current: self.current,
            record: self.record,
            history: self.history,
            ground: self.ground,
            tick_quantum_us: self.tick_quantum_us,
        }
    }
    pub fn restore_state(&mut self, state: RetainedState) {
        self.current = state.current;
        self.record = state.record;
        self.history = state.history;
        self.ground = state.ground;
        self.tick_quantum_us = state.tick_quantum_us;
    }
    /// B225F0 invalidates frame+200 only for these native update reasons.
    pub fn notify_update_reason(&mut self, reason: i32, preserve_stop: bool) {
        if reason == 0 || reason == 4 || ((1..=2).contains(&reason) && !preserve_stop) {
            self.current.base.remaining_stop = 0.0;
        }
    }
    /// B21CC0 record reconstruction calls B24650(dt0), NOT B237E0. It must not
    /// evaluate locomotion metadata, air/ground queries, or advance retained yaw.
    pub fn reconstruct_record<A: NativeAngles>(
        &mut self,
        input: &UpdateInput<'_>,
        angles: &mut A,
    ) -> Result<(), BipedError> {
        let input = UpdateInput {
            dt: 0.0,
            stop_detection: false,
            ..*input
        };
        self.record.update_movement(
            &self.config,
            &self.history,
            self.ground,
            &input,
            false,
            angles,
        )
    }
    pub fn update<A: NativeAngles, L: LocomotionEvaluation, W: WorldProducer>(
        &mut self,
        input: &UpdateInput<'_>,
        angles: &mut A,
        locomotion: &mut L,
        world: &mut W,
    ) -> Result<(), BipedError> {
        if input.tick_quantum_us == 0 {
            return Err(BipedError::InvalidTickQuantum);
        }
        self.tick_quantum_us = input.tick_quantum_us;
        self.current.frozen = input.frozen;
        self.current.disable_air_category = input.disable_air_category;
        self.current.bypass_base = input.bypass_base;
        if input.frozen {
            match self.current.base.category {
                x if x == CATEGORY + 6 || x == CATEGORY + 0x22e => {
                    self.current.base.category = CATEGORY + 9
                }
                x if x == CATEGORY + 0x15 || x == CATEGORY + 0x22f => {
                    self.current.base.category = CATEGORY + 5
                }
                _ => {}
            }
            self.current.air_category =
                if !self.current.disable_air_category && input.movement.flags & 0x2000 != 0 {
                    CATEGORY + 4
                } else {
                    0
                };
            return Ok(());
        }
        self.current.update_movement(
            &self.config,
            &self.history,
            self.ground,
            input,
            true,
            angles,
        )?;
        self.current.update_locomotion(input, locomotion)?;
        let reset_on_category = self.config.air.is_some_and(|p| p.reset_on_category)
            && self.current.previous_category_aux != CATEGORY + 0x1e3
            && self.current.category_aux == CATEGORY + 0x1e3;
        let facts = AirUpdateFacts {
            previous_flags: self.current.previous_flags,
            previous_vertical_velocity: self.current.previous_vertical_velocity,
            reset_on_category,
        };
        let produced = world.update_air_then_ground(
            input,
            self.view(FrameSelector::Current),
            self.config.air,
            self.config.ground,
            facts,
        )?;
        if !produced.has_air_prediction {
            self.current.flags &= !AIR_MASK;
            self.current.previous_flags &= !AIR_MASK;
        }
        self.ground = GroundProduced {
            normal: produced.ground_normal,
            height: produced.ground_height,
        };
        self.current.impact.since_update = min(1000.0, input.dt + self.current.impact.since_update);
        self.current.impact_output = if self.current.base.elapsed(2, self.tick_quantum_us) >= 0.5 {
            0.0
        } else {
            produced.air_phase
        };
        self.current.impact.update(input.dt);
        Ok(())
    }
}

fn inverse_rotate(q: [f32; 4], v: [f32; 4]) -> [f32; 4] {
    #[expect(
        clippy::eq_op,
        reason = "Native SIMD cross product subtracts its W products, including non-finite propagation"
    )]
    fn cross(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
            a[3] * b[3] - a[3] * b[3],
        ]
    }
    let t = add(cross(v, q), scale(v, q[3]));
    add(scale(cross(t, q), 2.0), v)
}

impl BaseFrame {
    // B1EB10 and B20A70, including their different dt-zero branches.
    #[expect(
        clippy::too_many_arguments,
        reason = "B1EB10 keeps movement, clock, mode flags and history inputs distinct"
    )]
    fn update<A: NativeAngles>(
        &mut self,
        m: &MovementInput,
        dt: f32,
        snap_time: bool,
        category_1ef: bool,
        stop_detection: bool,
        previous_flags: u32,
        quantum: u64,
        angles: &mut A,
    ) -> Result<(), BipedError> {
        self.frame = m.frame;
        if snap_time {
            self.timestamps[6] = m.frame;
        }
        if stop_detection {
            self.stopped = false;
        }
        let velocity = m.animation_velocity.map(|v| v / m.time_scale);
        self.time_scale = min(m.time_scale, 1.0);
        self.rotation = m.resolved_rotation;
        let forward = math::rotate(self.rotation, [0.0, 0.0, 1.0, 0.0]);
        self.rotation_yaw = angle(angles, forward, EPS)?;
        let axes = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ];
        self.local_velocity = axes.map(|axis| dot(math::rotate(self.rotation, axis), velocity));
        let [x, y, z] = self.local_velocity;
        let estimate_sqrt = |s: f32| {
            if s == 0.0 {
                0.0
            } else {
                reciprocal_sqrt_estimate(s) * s
            }
        };
        let xy = estimate_sqrt(y * y + x * x);
        self.signed_xy_speed = if x < 0.0 { -xy } else { xy };
        self.planar_speed = estimate_sqrt(z * z + x * x);
        let yz = estimate_sqrt(z * z + y * y);
        self.signed_yz_speed = if z < 0.0 { -yz } else { yz };
        self.speed = estimate_sqrt((y * y + x * x) + z * z);
        if dt < EPS || self.planar_speed > self.filtered_planar_speed {
            self.filtered_planar_speed = self.planar_speed;
        } else {
            self.filtered_planar_speed = approach(
                8.0,
                self.filtered_planar_speed,
                self.planar_speed,
                dt,
                0.004,
            );
        }
        if m.last_input_frame != u32::MAX {
            self.timestamps[0] = m.last_input_frame;
        } else if self.timestamps[0] == u32::MAX {
            self.timestamps[0] = m.frame.saturating_sub(6000);
        }

        let (input, input_magnitude) = decode_input(m.input);
        let (secondary, secondary_magnitude) = decode_input(m.secondary_input);
        if secondary_magnitude > EPS
            && (0..3).any(|i| (self.secondary[i] - secondary[i]).abs() > EPS)
        {
            self.secondary_heading = angles.atan2(-secondary[0], secondary[2])?;
        }
        self.secondary = secondary;
        self.secondary_magnitude = secondary_magnitude;
        let local = [-velocity[0], 0.0, velocity[2], 0.0];
        let world = inverse_rotate(m.resolved_rotation, velocity);
        let planar = [world[0], 0.0, world[2], 0.0];
        let planar_squared = dot(planar, planar);
        let mut pitch = 0.0;
        if dot(world, world) > 0.004 {
            pitch = if world[2] * world[2] + world[0] * world[0] <= EPS {
                0.0
            } else {
                angles.atan(world[1] * rsqrt(world[2] * world[2] + world[0] * world[0]))?
            };
        }
        if dt == 0.0 {
            self.filtered_local_heading = pitch;
        } else {
            self.filtered_local_heading = angle_approach(
                angles,
                16.0,
                self.filtered_local_heading,
                pitch,
                dt,
                0.017_453,
            )?;
        }
        let mut long_idle = false;
        if planar_squared > EPS {
            self.velocity_heading = angles.atan2(world[0], world[2])?;
        } else {
            long_idle = self.elapsed(0, quantum) > 0.1;
        }
        if dt <= EPS {
            self.local_heading = wrap_pi(self.velocity_heading - self.rotation_yaw);
            self.world_heading = self.velocity_heading;
        } else if dot(local, local) > EPS {
            let difference = wrap_pi(angles.atan2(local[0], local[2])? - self.local_heading);
            self.local_heading = wrap_pi(difference * min(1.0, dt * 16.0) + self.local_heading);
            self.world_heading = wrap_pi(self.rotation_yaw + self.local_heading);
        }
        self.combined_input = add(scale(planar, input_magnitude * 0.2), input);
        let squared = dot(self.combined_input, self.combined_input);
        if squared > 1.0 {
            self.combined_input = scale(self.combined_input, rsqrt(squared));
        }
        let mut folded = self.velocity_heading;
        if folded < -1.574_796_3 {
            folded += PI;
        } else if folded > 1.574_796_3 {
            folded += -PI;
        }
        if dt == 0.0 || long_idle {
            self.smoothed_world_heading = self.velocity_heading;
            self.folded_world_heading = folded;
        } else {
            self.smoothed_world_heading = angle_approach(
                angles,
                12.0,
                self.smoothed_world_heading,
                self.velocity_heading,
                dt,
                0.017_453,
            )?;
            self.folded_world_heading = angle_approach(
                angles,
                12.0,
                self.folded_world_heading,
                folded,
                dt,
                0.017_453,
            )?;
        }
        if input_magnitude <= EPS {
            self.timestamps[1] = self.frame;
        } else {
            let elapsed = self.elapsed(0, quantum);
            if elapsed > dt + EPS {
                self.stopped_duration = elapsed;
            }
            self.planar_squared = planar_squared;
            if m.flags & AIR_MASK == 0 {
                self.input_heading = if local[0].abs() > 0.0 || local[2].abs() > 0.0 {
                    angles.atan2(-local[0], local[2])?
                } else {
                    self.rotation_yaw
                };
            }
            self.timestamps[0] = self.frame;
            self.input_duration = self.elapsed(1, quantum);
        }
        self.moving = self.elapsed(0, quantum) < 0.1;
        if !self.moving {
            let since_snap = elapsed_product(self.frame, self.timestamps[6], quantum);
            if since_snap < 0.67 {
                let weight = min(1.0, 1.0 - since_snap * 1.492_537_3);
                if weight > EPS {
                    self.moving = weight * self.planar_speed > 3.0;
                    if self.moving {
                        self.timestamps[0] = self.frame;
                    }
                }
            }
        }
        if m.flags & 9 == 9 || m.flags & 4 != 0 {
            self.timestamps[4] = self.frame;
        }
        let air = category_1ef
            || (m.flags & AIR_MASK != 0
                && (previous_flags == u32::MAX || previous_flags & 8 == 0 || m.flags & 4 == 0));
        if air {
            self.category = if m.flags & 9 == 8 {
                CATEGORY + 0x22e + u64::from(self.previous_category == CATEGORY + 0x15)
            } else {
                self.previous_category
            };
            self.timestamps[2] = self.frame;
            self.remaining_stop = 0.0;
        } else {
            self.timestamps[3] = self.frame;
            if m.flags & 2 != 0 {
                self.timestamps[5] = self.frame;
            }
            if stop_detection {
                let mut threshold = if [
                    CATEGORY + 0x65,
                    CATEGORY + 5,
                    CATEGORY + 0x15,
                    CATEGORY + 0x22f,
                ]
                .contains(&self.category)
                {
                    0.1
                } else {
                    0.5
                };
                if m.time_scale > 1.0 {
                    threshold /= m.time_scale;
                }
                if threshold > self.filtered_planar_speed {
                    self.stopped = self.elapsed(1, quantum) >= 0.75;
                }
            }
            self.moving &= !self.stopped;
            let alternate = self.timestamps[5] == self.frame;
            if self.moving {
                self.previous_category = CATEGORY + 0x15;
                self.category = if alternate {
                    CATEGORY + 0x65
                } else {
                    CATEGORY + 5
                };
                self.remaining_stop = if alternate { 0.0 } else { self.stop_duration };
            } else {
                if !self.stopping(quantum) || alternate {
                    self.remaining_stop = 0.0;
                    self.category = if alternate {
                        CATEGORY + 0x66
                    } else {
                        CATEGORY + 9
                    };
                } else {
                    self.category = CATEGORY + 5;
                }
                self.previous_category = CATEGORY + 6;
            }
        }
        Ok(())
    }
}

impl BipedFrame {
    fn snap_flags(
        &mut self,
        config: &BipedConfig,
        requests: Option<&SelectedRequests>,
    ) -> (bool, bool, bool) {
        let mut latch = self.snap_latch;
        let mut any_row = false;
        let mut snap = false;
        let mut category_250 = false;
        let mut category_1ef = false;
        if let Some(requests) = requests {
            for selected in requests.rows {
                if selected.alias == 0 {
                    continue;
                }
                category_250 |= selected.category == CATEGORY + 0x250;
                category_1ef |= selected.category == CATEGORY + 0x1ef;
                if self.yaw.segment == 0.0 {
                    continue;
                }
                let metadata = if requests.enable_snap_metadata && !snap {
                    selected.snap_metadata
                } else {
                    None
                };
                if let Some(row) = metadata {
                    if latch {
                        any_row = true;
                        snap = true;
                    } else if row.minimum_phase <= selected.phase {
                        any_row = true;
                        let lo = min(row.residual_min, row.residual_max);
                        let hi = max(row.residual_min, row.residual_max);
                        snap = self.yaw.residual <= lo || self.yaw.residual >= hi;
                    }
                    latch &= !row.reset_latch;
                }
                if !snap {
                    // B23CE0 skips invalid rows BEFORE duplicate-alias admission.
                    if let Some(row) = config.scripted_aliases.iter().find(|row| {
                        row.alias != 0
                            && row.alias == selected.alias
                            && row.minimum_phase <= 0.999_880_8
                    }) {
                        if latch {
                            any_row = true;
                            snap = true;
                        } else if row.minimum_phase <= selected.phase {
                            any_row = true;
                            snap = self.yaw.residual <= row.residual_min
                                || self.yaw.residual >= row.residual_max;
                        }
                        latch &= !row.reset_latch;
                    }
                }
            }
        }
        self.snap_latch = any_row || snap;
        (snap && !latch, category_250, category_1ef)
    }
    fn update_movement<A: NativeAngles>(
        &mut self,
        config: &BipedConfig,
        history: &YawHistory,
        ground: GroundProduced,
        input: &UpdateInput<'_>,
        current: bool,
        angles: &mut A,
    ) -> Result<(), BipedError> {
        let m = input.movement;
        let zero_dt = input.dt == 0.0;
        self.bypass_base = input.bypass_base;
        self.disable_air_category = input.disable_air_category;
        if let Some(requests) = input.requests {
            self.previous_category_aux = self.category_aux;
            self.category_aux = requests.auxiliary_categories[2];
        }
        self.previous_flags = self.flags;
        self.previous_vertical_velocity = self.vertical_velocity;
        self.movement_frame = m.frame;
        self.flags = m.flags;
        let pitch = m.encoded_pitch as f32 * 0.000_095_873_8;
        self.movement_pitch = -angles.normalize(pitch)?;
        self.movement_rotation = m.resolved_rotation;
        self.movement_yaw = angle(
            angles,
            math::rotate(m.resolved_rotation, [0.0, 0.0, 1.0, 0.0]),
            EPS,
        )?;
        self.field_208 = if m.flags & 0x40 != 0 { m.field_208 } else { 0 };
        self.vertical_velocity = m.vertical_velocity;
        let (snap, category_250, category_1ef) = self.snap_flags(config, input.requests);
        if self.bypass_base {
            self.base.rotation = m.resolved_rotation;
            self.base.rotation_yaw = self.movement_yaw;
            self.base.timestamps[0] = m.last_input_frame;
        } else {
            self.base.update(
                m,
                input.dt,
                category_250,
                category_1ef,
                input.stop_detection,
                self.previous_flags,
                input.tick_quantum_us,
                angles,
            )?;
        }
        if zero_dt {
            self.previous_flags = m.flags;
            self.previous_vertical_velocity = m.vertical_velocity;
        }
        if self.first_position_marker < 0.0 {
            self.first_position_marker = 0.0;
            self.first_position = m.position;
        }
        let old_air = self.previous_flags & AIR_MASK;
        let new_air = self.flags & AIR_MASK;
        if old_air != new_air {
            if new_air == 0 {
                self.air_count = 0.0;
            } else if self.flags & 4 != 0 && old_air == 0 {
                self.air_count = 1.0;
            } else if (self.previous_category_aux != CATEGORY + 0x1e3
                && self.category_aux == CATEGORY + 0x1e3)
                || (self.previous_flags & 4 != 0 && self.flags & 8 != 0)
            {
                self.air_count += 1.0;
            }
        }
        self.update_ground(config, input, ground, angles)?;
        self.air_category = if self.disable_air_category || self.flags & 0x2000 == 0 {
            0
        } else {
            CATEGORY + 4
        };
        let mut allow = self.flags & AIR_MASK == 0 && !self.base.moving && !zero_dt;
        if allow
            && config.turn.category_disabling_turn != 0
            && input
                .requests
                .is_some_and(|r| r.auxiliary_categories[1] == config.turn.category_disabling_turn)
        {
            allow = false;
        }
        if !zero_dt {
            let suppress = input.requests.is_some_and(|r| r.suppress_turn)
                && !self.base.moving
                && self.flags & AIR_MASK == 0;
            let mut platform_yaw = 0.0;
            if m.parent_identity != 0 && m.parent_identity & 0x1fff_ffff != 0x1fff_ffff {
                if let Some(transform) = m.platform_transform {
                    platform_yaw = -angle(angles, transform[2], EPS)?;
                }
            }
            let reparent = !snap && self.parent_identity != m.parent_identity;
            if self.yaw.segment != 0.0 {
                let raw_yaw = angle(
                    angles,
                    math::rotate(m.movement_rotation, [0.0, 0.0, 1.0, 0.0]),
                    0.004,
                )?;
                self.yaw.update(
                    -raw_yaw,
                    input.dt,
                    allow,
                    snap,
                    suppress,
                    reparent,
                    platform_yaw,
                );
                if allow && self.yaw.direction != 0 {
                    self.base.remaining_stop = 0.0;
                }
            }
        }
        self.parent_identity = m.parent_identity;
        if current {
            if !config.turn.disable_record_yaw_correction
                && history.newest_frame().unwrap_or(0) >= m.frame
            {
                self.correct_history(history, input.requests, zero_dt, input.tick_quantum_us);
            }
            self.published_yaw = self.yaw.residual;
        }
        self.relative_heading =
            wrap_normalized((self.base.secondary_heading - self.movement_yaw) * INV_PI);
        self.pitch = clamp(pitch * -HALF_PI_INV, -1.0, 1.0);
        Ok(())
    }
    fn correct_history(
        &mut self,
        history: &YawHistory,
        requests: Option<&SelectedRequests>,
        zero_dt: bool,
        quantum: u64,
    ) {
        if self.yaw.segment == 0.0 {
            return;
        }
        let mut standing = self.yaw.direction == 0 && self.base.elapsed(0, quantum) > 0.5;
        if standing {
            if let Some(requests) = requests {
                for i in [0, 4] {
                    let alias = requests.rows[i].alias;
                    if alias != 0
                        && alias != ALIAS + 0x45c
                        && alias != ALIAS + 0x476
                        && alias != ALIAS + 0x477
                        && alias != ALIAS + 0x49c
                    {
                        standing = false;
                        break;
                    }
                }
            }
        }
        if standing || zero_dt {
            let (recovered, complete) = history.sample(self.movement_frame).unwrap_or((0.0, true));
            if (complete && standing) || zero_dt {
                let base = self.yaw.base * INV_PI;
                let difference = wrap_normalized(recovered - base);
                if difference.abs() > 0.04 {
                    self.yaw.correct_base(wrap_normalized(difference + base));
                    self.yaw.residual = self.yaw.normalized_residual();
                }
            }
        }
    }
    #[expect(
        clippy::assign_op_pattern,
        reason = "B1FCB0/B20410 preserve increment-before-retained-phase ADDSS order"
    )]
    fn update_locomotion<L: LocomotionEvaluation>(
        &mut self,
        input: &UpdateInput<'_>,
        evaluation: &mut L,
    ) -> Result<(), BipedError> {
        let category = self.base.category;
        if (category != CATEGORY + 5 && category != CATEGORY + 0x65) || !input.has_compiled_set {
            self.phase.decay(input.dt);
            return Ok(());
        }
        let every_update = self.phase.evaluate_each_update;
        let hash = phase_hash(&self.base, input.requests);
        if every_update || hash != self.phase.hash {
            let view = ParameterView {
                frame: self,
                tick_quantum_us: input.tick_quantum_us,
            };
            let commands = evaluation.evaluate(view, input.requests)?;
            if every_update {
                let mut distances = [0.0; 2];
                let mut durations = [0.0; 2];
                let mut count = 0;
                let mut blend = 0.0;
                self.phase.hash = 0;
                for command in commands {
                    match *command {
                        LocomotionCommand::Sample(sample) if count < 2 && sample.channel != 0 => {
                            let distance = cycle_distance(sample, false)[0];
                            if distance > 0.0 {
                                self.phase.channel_low = sample.channel as u32;
                                distances[count] = distance;
                                durations[count] = sample.duration;
                                count += 1;
                            }
                        }
                        LocomotionCommand::BlendModeOne(weight) => blend = weight,
                        _ => {}
                    }
                }
                if count >= 1 {
                    // Native caps using OLD distance, before writing evaluated distance.
                    let mut upper = self.phase.max;
                    let time_scale = input.movement.time_scale;
                    if time_scale > TINY && time_scale < 1.0 {
                        upper /= time_scale;
                    }
                    let mut speed = min(self.base.planar_speed, self.phase.distance * upper);
                    if !self.base.stopping(input.tick_quantum_us) {
                        let mut lower = self.phase.distance * self.phase.min;
                        if time_scale > 1.0 {
                            lower /= time_scale;
                        }
                        speed = max(speed, lower);
                    }
                    let mut distance = distances[0];
                    let mut duration = durations[0];
                    if count == 2 {
                        distance += (distances[1] - distance) * blend;
                        duration += (durations[1] - duration) * blend;
                    }
                    self.phase.distance = distance;
                    self.phase.rate = 1.0 / (duration * distance);
                    self.phase.phase = (speed * input.dt) * self.phase.rate + self.phase.phase;
                    if self.phase.phase >= 1.0 {
                        self.phase.phase -= 1.0;
                    }
                    self.phase.alternate_phase = self.phase.phase;
                }
                return Ok(());
            }
            self.phase.hash = hash;
            self.phase.channel_low = 0;
            let mut found_primary = false;
            let mut found_alternate = false;
            for command in commands {
                if let LocomotionCommand::Sample(sample) = *command {
                    if sample.channel == 0 {
                        continue;
                    }
                    let distances = cycle_distance(sample, true);
                    let primary = if found_primary { -1.0 } else { distances[0] };
                    let alternate = if found_alternate { -1.0 } else { distances[1] };
                    if primary > 0.0 || alternate > 0.0 {
                        self.phase.channel_low = sample.channel as u32;
                    }
                    if primary > 0.0 {
                        self.phase.distance = primary;
                        self.phase.rate = 1.0 / (primary * sample.duration);
                        found_primary = true;
                    }
                    if alternate > 0.0 {
                        self.phase.alternate_distance = alternate;
                        self.phase.alternate_rate = 1.0 / (alternate * sample.duration);
                        found_alternate = true;
                    }
                }
            }
        }
        let alternate = category == CATEGORY + 0x65 || category == CATEGORY + 0x66;
        let time_scale = input.movement.time_scale;
        let mut upper = if alternate {
            self.phase.alternate_max
        } else {
            self.phase.max
        };
        if time_scale > TINY && time_scale < 1.0 {
            upper /= time_scale;
        }
        let mut speed = min(self.base.planar_speed, self.phase.distance * upper);
        if !self.base.stopping(input.tick_quantum_us) {
            let mut lower = if alternate {
                self.phase.alternate_min
            } else {
                self.phase.min
            };
            if time_scale > 1.0 {
                lower /= time_scale;
            }
            speed = max(speed, self.phase.distance * lower);
        }
        let distance = speed * input.dt;
        self.phase.phase = distance * self.phase.rate + self.phase.phase;
        if self.phase.phase >= 1.0 {
            self.phase.phase -= 1.0;
        }
        if alternate {
            self.phase.alternate_phase =
                distance * self.phase.alternate_rate + self.phase.alternate_phase;
            if self.phase.alternate_phase >= 1.0 {
                self.phase.alternate_phase -= 1.0;
            }
        } else {
            self.phase.alternate_phase = self.phase.phase;
        }
        Ok(())
    }
    fn update_ground<A: NativeAngles>(
        &mut self,
        config: &BipedConfig,
        input: &UpdateInput<'_>,
        produced: GroundProduced,
        angles: &mut A,
    ) -> Result<(), BipedError> {
        self.ground_xz = [0.0; 2];
        let Some(parameters) = config.ground else {
            return Ok(());
        };
        let rate = max(0.0, parameters.rate);
        if rate == f32::MAX {
            return Ok(());
        }
        let mut normal = [0.0, 1.0, 0.0, 0.0];
        let mut height = 0.0;
        if self.flags & AIR_MASK == 0 {
            if produced.normal[1] > EPS && parameters.upper + EPS > parameters.lower {
                normal = produced.normal;
            }
            let blend = clamp(parameters.blend, 0.0, 1.0);
            if blend < 0.999_880_8 {
                normal = add(
                    scale(sub(normal, [0.0, 1.0, 0.0, 0.0]), blend),
                    [0.0, 1.0, 0.0, 0.0],
                );
            }
            let squared = dot(normal, normal);
            if squared < 1.175_494_4e-36 {
                normal = [0.0, 1.0, 0.0, 0.0];
            } else {
                let inverse = rsqrt(squared);
                normal = scale(normal, inverse);
                if inverse * squared < 0.0 {
                    normal = [0.0, 1.0, 0.0, 0.0];
                }
            }
            height = produced.height;
        }
        if rate <= EPS {
            self.ground_normal = normal;
            self.ground_height = height;
        } else {
            let weight = min(1.0, rate * input.dt);
            let normal = add(
                scale(sub(normal, self.ground_normal), weight),
                self.ground_normal,
            );
            let squared = dot(normal, normal);
            if squared < 1.175_494_4e-36 {
                self.ground_normal = [0.0, 1.0, 0.0, 0.0];
            } else {
                let inverse = rsqrt(squared);
                self.ground_normal = scale(normal, inverse);
                if inverse * squared < 0.0 {
                    self.ground_normal = [0.0, 1.0, 0.0, 0.0];
                }
            }
            self.ground_height = (height - self.ground_height) * weight + self.ground_height;
        }
        if self.ground_normal[1] > 0.004 {
            let projected = scale(self.ground_normal, reciprocal(self.ground_normal[1]));
            let projected = inverse_rotate(input.movement.resolved_rotation, projected);
            self.ground_xz = [projected[0], projected[2]];
        }
        if self.ground_xz[0] * self.ground_xz[0] + self.ground_xz[1] * self.ground_xz[1] > EPS {
            self.slope_pitch = -angles.atan(self.ground_xz[1])?;
            self.slope_roll = angles.atan(self.ground_xz[0])?;
        } else {
            self.slope_pitch = 0.0;
            self.slope_roll = 0.0;
        }
        Ok(())
    }
    fn add_impact(&mut self, dt: f32, impulse: f32) {
        if impulse > 0.01 || impulse < -0.01 {
            if self.impact.amount + self.impact.impulse < 0.0001 {
                let value = min((impulse * 0.5) * self.impact.gain, 0.5);
                self.impact.impulse = value;
                self.impact.initial = value;
            }
            self.impact.amount = clamp(dt * impulse + self.impact.amount, 0.0, 1.0);
        }
    }
    fn lookup(&self, key: u32, quantum: u64, out: &mut u64) -> bool {
        let base = &self.base;
        let value = match key {
            14 => {
                if self.flags & AIR_MASK != 0 {
                    self.air_count
                } else {
                    0.0
                }
            }
            16 => self.movement_pitch * INV_PI,
            // This write occurs even though native returns false; callers must
            // fall through to B1CD30 with the SAME output cell.
            18 => {
                write_float(out, max(self.first_position_marker, 0.0));
                return false;
            }
            19 => self.relative_heading,
            20 => self.pitch,
            25 => self.movement_yaw * INV_PI,
            43 => {
                if base.elapsed(2, quantum) >= 0.5 {
                    0.0
                } else {
                    self.impact_output
                }
            }
            49 => self.impact.impulse,
            50 => self.impact.amount,
            81 => self.impact.since_update,
            138 => {
                *out = self.air_category;
                return true;
            }
            181 => clamp(
                (self.yaw.segment - self.yaw.progress) / self.yaw.segment,
                0.0,
                1.0,
            ),
            182 => self.published_yaw,
            183 => {
                *out = CATEGORY + 0x68 + u64::from(self.yaw.presentation == 2);
                return true;
            }
            184 => {
                if self.yaw.progress >= EPS {
                    min(1.0, self.yaw.progress / self.yaw.segment)
                } else {
                    1.0
                }
            }
            227 => f32::from_bits(self.field_208),
            429 => self.phase.phase,
            705 => self.phase.alternate_phase,
            1225 => 1.0 - clamp(self.pitch * self.pitch, 0.0, 1.0),
            1498 => self.yaw.base * INV_PI,
            1714 => self.slope_pitch * HALF_PI_INV,
            1715 => self.slope_roll * HALF_PI_INV,
            1726 => clamp(
                self.pitch - clamp(-self.slope_pitch * -HALF_PI_INV, -1.0, 1.0),
                -1.0,
                1.0,
            ),
            _ => return base.lookup(key, quantum, out),
        };
        write_float(out, value);
        true
    }
}
fn write_float(out: &mut u64, value: f32) {
    *out = (*out & 0xffff_ffff_0000_0000) | u64::from(value.to_bits());
}
impl BaseFrame {
    fn lookup(&self, key: u32, quantum: u64, out: &mut u64) -> bool {
        let value = match key {
            6 => self.smoothed_world_heading * INV_PI,
            7 => {
                if self.elapsed(0, quantum) >= 0.004 {
                    0.0
                } else {
                    self.secondary[2]
                }
            }
            8 => {
                if self.elapsed(0, quantum) >= 0.004 {
                    0.0
                } else {
                    self.secondary[0]
                }
            }
            9 => self.secondary_heading * -INV_PI,
            10 => {
                if self.elapsed(0, quantum) >= 0.004 {
                    0.0
                } else {
                    self.secondary_magnitude
                }
            }
            11 => self.elapsed(0, quantum),
            12 => self.elapsed(1, quantum),
            13 => self.planar_squared,
            24 => {
                *out = self.category;
                return true;
            }
            25 => self.rotation_yaw * INV_PI,
            26 => self.time_scale * self.planar_speed,
            71 => self.elapsed(2, quantum),
            134 => self.stopped_duration,
            135 => self.input_duration,
            142 => self.combined_input[2],
            143 => self.combined_input[0],
            147 => self.elapsed(4, quantum),
            163 => self.elapsed(3, quantum),
            309 => normalize_bounded(self.rotation_yaw - self.input_heading) * INV_PI,
            565 => self.local_velocity[0],
            566 => self.local_velocity[2],
            625 => self.speed,
            626 => self.signed_xy_speed,
            627 => self.signed_yz_speed,
            665 => self.velocity_heading * INV_PI,
            765 => self.local_velocity[1],
            905 => self.folded_world_heading * INV_PI,
            1346 => self.filtered_local_heading * INV_PI,
            1507 => self.world_heading * INV_PI,
            1510 => self.local_heading * INV_PI,
            1685 => max(self.elapsed(2, quantum), self.elapsed(3, quantum)),
            _ => return false,
        };
        write_float(out, value);
        true
    }
}

fn normalize_bounded(mut angle: f32) -> f32 {
    if angle > PI {
        angle += -TAU;
    } else if angle < -PI {
        angle += TAU;
    }
    angle
}

/// Decoded B221E0 boundary. The parent owns B1C230's movement animation-block
/// codec and B1CD30(key229); neither is reinterpreted from pointers here.
#[derive(Clone, Copy, Debug)]
pub struct RecordInput<'a> {
    pub movement: &'a MovementInput,
    pub replace_current_base: bool,
    pub selected_category_229: u64,
    /// None is the ACTUAL absent record bit and stores FLT_MAX, not zero.
    pub normalized_yaw: Option<f32>,
    pub tick_quantum_us: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordParameters {
    pub frame: u32,
    /// E600F0 keys [0x80000009,24,229,0x800005DA], exact u64 cells.
    pub values: [u64; 4],
}
/// `B1EB10` as `B221E0` calls it: the base fields of one movement record on
/// their own, with its key 9 cell.
fn record_base<A: NativeAngles>(
    movement: &MovementInput,
    tick_quantum_us: u64,
    angles: &mut A,
) -> Result<(BaseFrame, u64), BipedError> {
    if tick_quantum_us == 0 {
        return Err(BipedError::InvalidTickQuantum);
    }
    let mut base = BaseFrame::new(0.0);
    base.update(
        movement,
        0.0,
        false,
        false,
        true,
        u32::MAX,
        tick_quantum_us,
        angles,
    )?;
    let mut heading = 0;
    base.lookup(9, tick_quantum_us, &mut heading);
    Ok((base, heading))
}

/// What the record history keeps of one movement record without an animation
/// block, for the hit test's crossfades.
pub fn history_row<A: NativeAngles>(
    movement: &MovementInput,
    tick_quantum_us: u64,
    angles: &mut A,
) -> Result<super::eval::HistoryRow, BipedError> {
    let (base, heading) = record_base(movement, tick_quantum_us, angles)?;
    Ok(super::eval::HistoryRow {
        heading,
        category: base.category,
    })
}

impl Biped {
    pub fn ingest_record<A: NativeAngles>(
        &mut self,
        input: RecordInput<'_>,
        angles: &mut A,
    ) -> Result<RecordParameters, BipedError> {
        let (base, heading) = record_base(input.movement, input.tick_quantum_us, angles)?;
        if input.replace_current_base {
            self.current.base = base;
        }
        let yaw = input.normalized_yaw.unwrap_or(f32::MAX);
        self.history.push(RecordedYaw {
            frame: input.movement.frame,
            normalized_yaw: yaw,
        });
        Ok(RecordParameters {
            frame: input.movement.frame,
            values: [
                heading,
                base.category,
                input.selected_category_229,
                u64::from(yaw.to_bits()),
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Native descriptor/runtime defaults, not a hero profile. All tests below
    // exercise scalar native kernels; none need assets, a world, or a game.
    fn config() -> BipedConfig {
        BipedConfig {
            turn: TurnParameters {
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
            locomotion: LocomotionParameters {
                max_percent: 125.0,
                min_percent: 25.0,
                alternate_max_percent: 125.0,
                alternate_min_percent: 25.0,
                evaluate_each_update: false,
            },
            scripted_aliases: Box::new([]),
            air: None,
            ground: None,
            impact_decay: 0.0,
            impact_scale: 0.0,
            stop_duration: 0.0,
        }
    }
    fn unit_turn() -> YawState {
        let mut s = YawState::new(config().turn);
        s.segment = 1.0;
        s.limit = 0.5;
        s.min_rate = 1.0;
        s.max_rate = 1.0;
        s.profile_min = 1.0;
        s.profile_max = 1.0;
        s.coefficient = 0.0;
        s.base = 0.0;
        s.target = 0.0;
        s.just_reset = true;
        s
    }
    #[test]
    fn yaw_initialization_allow_transition_and_zero_dt() {
        // A673250 target=FLT_MAX; B24650 excludes dt0 altogether.
        let mut s = YawState::new(config().turn);
        assert_eq!(s.target.to_bits(), f32::MAX.to_bits());
        assert_eq!(s.normalized_residual().to_bits(), 0);
        let before = s;
        s.update(1.0, 0.0, true, true, false, true, 2.0);
        assert_eq!(s, before);
        // B1E6C0 newly-allow reset preserves the old residual in radians.
        s.residual = 0.125;
        let expected_base = wrap_pi(-(0.125 * PI));
        s.update(0.0, 0.125, true, false, false, false, 0.0);
        assert_eq!(s.base.to_bits(), expected_base.to_bits());
        assert!(s.previous_allow);
        assert_eq!(s.direction, 0);
        assert_eq!(
            s.residual.to_bits(),
            (wrap_pi(-expected_base) * INV_PI).to_bits()
        );
    }
    #[test]
    fn yaw_segment_start_completion_and_reversal() {
        // A673D90 starts at max(abs(delta)-limit,0) WITHOUT advancing dt.
        let mut s = unit_turn();
        s.update_target(1.0, 0.25, false);
        assert_eq!(s.direction, 2);
        let first = wrap_pi(1.0) - 0.5;
        assert_eq!(s.progress.to_bits(), first.to_bits());
        s.update_target(1.0, 0.25, false);
        // A673E90 re-wraps the residual:0x3f00000a adds0x35200000 carry before dt.
        assert_eq!(s.progress.to_bits(), 0x3f40_0005);
        s.update_target(1.0, 0.5, false);
        assert_eq!(s.direction, 0);
        assert_eq!(s.progress.to_bits(), 1.0_f32.to_bits());
        assert_eq!(s.base.to_bits(), wrap_pi(1.0).to_bits());
        let mut s = unit_turn();
        s.update_target(1.0, 0.25, false);
        s.update_target(-1.0, 0.0, false);
        assert_eq!(s.direction, 1);
        assert_eq!(s.presentation, 1);
        assert!(s.reversed);
        assert_eq!(s.progress.to_bits(), first.to_bits());
    }
    #[test]
    fn yaw_reparent_rotates_retained_base_and_target_before_update() {
        // A6735A0 delta is OLD platform yaw minus NEW platform yaw.
        let mut s = unit_turn();
        s.platform_yaw = 1.0;
        s.checked = true;
        s.just_reset = false;
        let delta = wrap_pi(1.0 - 0.5);
        s.update(delta, 0.125, false, false, false, true, 0.5);
        assert_eq!(s.base.to_bits(), wrap_pi(delta).to_bits());
        assert_eq!(s.target.to_bits(), wrap_pi(delta).to_bits());
        assert_eq!(s.platform_yaw.to_bits(), 0.5_f32.to_bits());
        assert_eq!(s.direction, 0);
    }
    #[test]
    fn wrapped_phase_decay_takes_short_route_across_cycle_boundary() {
        // A69B820(0,7/8,1/2)=15/16, NOT7/16. Exact binary inputs.
        assert_eq!(phase_lerp(0.0, 0.875, 0.5).to_bits(), 0.9375_f32.to_bits());
        assert_eq!(phase_lerp(0.0, 0.125, 0.5).to_bits(), 0.0625_f32.to_bits());
        let mut phase = PhaseState::new(config().locomotion);
        phase.phase = 0.875;
        phase.alternate_phase = 0.125;
        phase.decay(0.0625);
        assert_eq!(phase.phase.to_bits(), 0.9375_f32.to_bits());
        assert_eq!(phase.alternate_phase.to_bits(), 0.0625_f32.to_bits());
        phase.decay(0.125);
        assert_eq!(phase.phase.to_bits(), 0);
        assert_eq!(phase.alternate_phase.to_bits(), 0);
    }
    #[test]
    fn authored_cycle_metadata_uses_first_positive_matching_row() {
        let metadata = [
            ChannelMetadata {
                channel: CHANNEL + 0x4c,
                value: 0.004,
            },
            ChannelMetadata {
                channel: CHANNEL + 0x4c,
                value: 2.0,
            },
            ChannelMetadata {
                channel: CHANNEL + 0x4c,
                value: 4.0,
            },
            ChannelMetadata {
                channel: CHANNEL + 0xd05,
                value: 3.0,
            },
        ];
        let sample = EmittedSample {
            channel: CHANNEL + 0x44,
            duration: 0.75,
            metadata: &metadata,
        };
        assert_eq!(cycle_distance(sample, true), [2.0, 3.0]);
        assert_eq!(cycle_distance(sample, false), [2.0, -1.0]);
        assert_eq!(
            cycle_distance(
                EmittedSample {
                    channel: CHANNEL + 0x48,
                    ..sample
                },
                true
            ),
            [-1.0, -1.0]
        );
    }
    #[test]
    fn record_and_current_lookup_keep_float_cells_and_alias_width_distinct() {
        let mut b = Biped::new(config(), 16000).unwrap();
        b.current.published_yaw = 0.25;
        b.record.published_yaw = -0.5;
        let mut out = 0xdead_beef_0000_0000;
        assert!(b.lookup(182, FrameSelector::Current, &mut out));
        assert_eq!(out, 0xdead_beef_3e80_0000);
        assert!(b.lookup(182, FrameSelector::Record, &mut out));
        assert_eq!(out, 0xdead_beef_bf00_0000);
        b.current.base.category = CATEGORY + 0x65;
        assert!(b.lookup(24, FrameSelector::Current, &mut out));
        assert_eq!(out, CATEGORY + 0x65);
        b.current.first_position_marker = 2.0;
        out = 0x1234_5678_ffff_ffff;
        assert!(!b.lookup(18, FrameSelector::Current, &mut out));
        assert_eq!(out, 0x1234_5678_4000_0000);
        // Phase47 must fall through unchanged to the parent's B1CD30 service.
        assert!(!b.lookup(47, FrameSelector::Current, &mut out));
        assert_eq!(out, 0x1234_5678_4000_0000);
        b.copy_current_to_record();
        assert_eq!(b.current, b.record);
    }
    #[test]
    fn recorded_yaw_wrap_interpolation_and_native_frame_admission() {
        let mut h = YawHistory::new();
        assert!(h.push(RecordedYaw {
            frame: 100,
            normalized_yaw: 0.875
        }));
        assert_eq!(h.sample(100), Some((0.0, true))); // slot23 >= count1
        assert!(!h.push(RecordedYaw {
            frame: 100,
            normalized_yaw: 0.0
        }));
        assert!(!h.push(RecordedYaw {
            frame: 99,
            normalized_yaw: 0.0
        }));
        let mut h = YawHistory::new();
        for frame in 0..22 {
            assert!(h.push(RecordedYaw {
                frame,
                normalized_yaw: 0.0
            }));
        }
        assert!(h.push(RecordedYaw {
            frame: 100,
            normalized_yaw: 0.875
        }));
        assert!(h.push(RecordedYaw {
            frame: 104,
            normalized_yaw: -0.875
        }));
        // Wrapped delta=+1/4 rather than-7/4; B24120 leaves the final sum
        // unwrapped until its comparison/correction step.
        assert_eq!(h.sample(102).unwrap().0.to_bits(), 1.0_f32.to_bits());
        // Native interpolates the sparse21→100 segment: (22-21)/(100-21)*0.875.
        assert_eq!(h.sample(22), Some(((1.0_f32 / 79.0) * 0.875, true)));
        for frame in 105..130 {
            assert!(h.push(RecordedYaw {
                frame,
                normalized_yaw: 0.0
            }));
        }
        assert_eq!(h.len, 24);
        assert_eq!(h.sample(104), None);
        assert_eq!(h.newest_frame(), Some(129));
    }
    #[test]
    fn scripted_alias_snapping_obeys_phase_interval_and_category_facts() {
        let mut c = config();
        c.scripted_aliases = Box::new([ScriptedAlias {
            alias: ALIAS + 7,
            residual_min: -0.25,
            residual_max: 0.25,
            minimum_phase: 0.5,
            reset_latch: true,
        }]);
        let mut frame = BipedFrame::new(&c);
        frame.yaw.residual = 0.5;
        let mut requests = SelectedRequests {
            rows: [SelectedRequest::default(); 6],
            auxiliary_categories: [0; 3],
            ground_translation: [0.0; 4],
            suppress_turn: false,
            enable_snap_metadata: false,
        };
        requests.rows[3] = SelectedRequest {
            alias: ALIAS + 7,
            category: CATEGORY + 0x250,
            phase: 0.25,
            custom: [0.0; 3],
            snap_metadata: None,
        };
        assert_eq!(frame.snap_flags(&c, Some(&requests)), (false, true, false));
        assert!(!frame.snap_latch);
        requests.rows[3].phase = 0.5;
        assert_eq!(frame.snap_flags(&c, Some(&requests)), (true, true, false));
        assert!(frame.snap_latch);
        requests.rows[3].alias = 0;
        assert_eq!(frame.snap_flags(&c, Some(&requests)), (false, false, false));
        assert!(!frame.snap_latch);
    }

    /// Reinhardt's authored turn (`0040000000000044`, `9288D2C6`: 100°
    /// segment, 90° limit, 120/150°/s, 1.2/1.4, 0.1), standing (allow), one
    /// 16 ms command per call, the aim yaw held at 0 for 30 frames and then
    /// at `degrees`. Returns (residual, base) bits per frame.
    fn reinhardt_turn(degrees: &[f32]) -> Vec<(u32, u32)> {
        let mut yaw = YawState::new(TurnParameters {
            category_disabling_turn: 0,
            segment_degrees: 100.0,
            residual_limit_degrees: 90.0,
            rate_a_degrees: 120.0,
            rate_b_degrees: 150.0,
            profile_a: 1.2,
            profile_b: 1.4,
            speed_to_threshold: 0.1,
            disable_record_yaw_correction: false,
        });
        degrees
            .iter()
            .map(|&degrees| {
                yaw.update(
                    degrees * 0.017_453_292,
                    0.016,
                    true,
                    false,
                    false,
                    false,
                    0.0,
                );
                (yaw.residual.to_bits(), yaw.base.to_bits())
            })
            .collect()
    }

    /// The client's own yaw state (`B1BBB0` + `B1E6C0`, run through the probe
    /// on the same inputs, 2026-12-05) keeps a 60° turn as residual 1/3
    /// (60°/180°) for good: a leg segment starts only beyond the 90° limit
    /// (min of 0.9 x 100° and 90°). Every frame matched bit for bit.
    #[test]
    fn a_60_degree_turn_leaves_a_third_residual_without_turning_the_legs() {
        let frames = reinhardt_turn(&[&[0.0; 30][..], &[60.0; 250]].concat());
        assert_eq!(frames[29], (0, 0));
        for &frame in &frames[30..] {
            assert_eq!(frame, (0x3eaa_aaa8, 0));
        }
    }

    /// Native, beyond the limit: a 100° turn runs one segment; the residual
    /// falls 0.5, ..., and the base takes the segment at frame 60.
    #[test]
    fn a_100_degree_turn_runs_one_leg_segment() {
        let frames = reinhardt_turn(&[&[0.0; 30][..], &[100.0; 200]].concat());
        assert_eq!(frames[30], (0x3f00_0000, 0));
        assert_eq!(frames[31], (0x3ef7_88f0, 0));
        assert_eq!(frames[45], (0x3e70_d610, 0));
        assert_eq!(frames[59], (0x3c25_4100, 0));
        for &frame in &frames[60..] {
            assert_eq!(frame, (0x8000_0000, 0x3fdf_66f4));
        }
    }

    /// Native: turning back 90° from the 60° residual leaves -1/6 (-30°).
    #[test]
    fn turning_back_inside_the_limit_moves_only_the_residual() {
        let frames = reinhardt_turn(&[&[0.0; 30][..], &[60.0; 120], &[-30.0; 120]].concat());
        assert_eq!(frames[149], (0x3eaa_aaa8, 0));
        for &frame in &frames[150..] {
            assert_eq!(frame, (0xbe2a_aab0, 0));
        }
    }
}
