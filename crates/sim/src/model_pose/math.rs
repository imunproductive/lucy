//! Build 104319's numerical pose kernels; routing and asset decoding live elsewhere.
//!
//! Evidence: `LiveHeroPosePrograms.md` §§5–8,10; native E60910, 503AA0,
//! 5A9780, B19C80, E601D0, B1B190 and B18220. Every arithmetic expression
//! below preserves separate native operations (except explicit native CRT FMAs).

use lucy_simd::reciprocal_sqrt_estimate;

#[cfg(not(target_arch = "x86_64"))]
compile_error!(
    "Native pose normalization requires the x86-64 RSQRTPS seed; no rounded-sqrt fallback is supported."
);

pub type Quaternion = [f32; 4];
pub type MatrixColumns = [[f32; 4]; 4];

pub const IDENTITY_ROTATION: Quaternion = [0.0, 0.0, 0.0, 1.0];
pub const BLEND_MIN: f32 = 0.004;
pub const BLEND_FULL: f32 = 0.996;
const NORMAL_MIN: f32 = 1.175_494_4e-36;
const MASK_GRADIENT_EPSILON: f32 = 0.000_119_209_29;
const IK_ANTIPARALLEL: f32 = 5.684_342e-12;
const IK_DRIVER_LIMIT: f32 = 0.999_880_8;

/// Native 48-byte row: rotation +0, scale +16, translation +32.
/// Rotation is XYZW. Scale and translation retain all four lanes; translation
/// W is zero on asset decode, but arithmetic does not silently clear it.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sqt {
    pub rotation: Quaternion,
    pub scale: [f32; 4],
    pub translation: [f32; 4],
}

impl Sqt {
    pub const IDENTITY: Self = Self {
        rotation: IDENTITY_ROTATION,
        scale: [1.0; 4],
        translation: [0.0; 4],
    };

    pub const ZERO: Self = Self {
        rotation: [0.0; 4],
        scale: [0.0; 4],
        translation: [0.0; 4],
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathError {
    WidthMismatch,
    InvalidParentOrder,
    BoneOutOfRange,
    InvalidRange,
    ScratchTooSmall,
    InvalidSampleCount,
}

// SSE MIN/MAX return the second operand for unordered/equal comparisons. Rust's
// min/max have different NaN and signed-zero semantics.
fn min_sse(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

fn max_sse(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

fn negate(x: f32) -> f32 {
    f32::from_bits(x.to_bits() ^ 0x8000_0000)
}

fn dot_yxzw(a: Quaternion, b: Quaternion) -> f32 {
    ((a[1] * b[1] + a[0] * b[0]) + a[2] * b[2]) + a[3] * b[3]
}

fn norm_sequential(q: Quaternion) -> f32 {
    ((q[0] * q[0] + q[1] * q[1]) + q[2] * q[2]) + q[3] * q[3]
}

fn norm_hadd(q: Quaternion) -> f32 {
    (q[0] * q[0] + q[1] * q[1]) + (q[2] * q[2] + q[3] * q[3])
}

fn normalize_with_norm(q: Quaternion, n: f32) -> Quaternion {
    let r = reciprocal_sqrt_estimate(n);
    let factor = (3.0 - (r * r) * n) * (0.5 * r);
    q.map(|v| factor * v)
}

/// 503AA0: sequential near-zero test, then HADDPS reduction and RSQRTPS/Newton.
/// The identity branch is native here; it must NOT be added to `nlerp`.
pub fn normalize(q: Quaternion) -> Quaternion {
    if norm_sequential(q) < NORMAL_MIN {
        IDENTITY_ROTATION
    } else {
        normalize_with_norm(q, norm_hadd(q))
    }
}

/// 5A9780, including its strict negative hemisphere test and no zero guard.
pub fn nlerp(dst: Quaternion, mut src: Quaternion, weight: f32) -> Quaternion {
    if dot_yxzw(src, dst) < 0.0 {
        src = src.map(negate);
    }
    let q = core::array::from_fn(|i| dst[i] + (src[i] - dst[i]) * weight);
    normalize_with_norm(q, norm_sequential(q))
}

/// Hamilton XYZW multiplication Q(a,b), no normalization. Native vector terms
/// are cross + (b*a.w + a*b.w), with Y+X+Z order for the scalar dot product.
pub fn multiply(a: Quaternion, b: Quaternion) -> Quaternion {
    let c = cross_lanes(a, b);
    [
        c[0] + (b[0] * a[3] + a[0] * b[3]),
        c[1] + (b[1] * a[3] + a[1] * b[3]),
        c[2] + (b[2] * a[3] + a[2] * b[3]),
        a[3] * b[3] - ((a[1] * b[1] + a[0] * b[0]) + a[2] * b[2]),
    ]
}

pub fn conjugate(q: Quaternion) -> Quaternion {
    [negate(q[0]), negate(q[1]), negate(q[2]), q[3]]
}

fn cross_lanes(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let left = [a[1] * b[2], a[2] * b[0], a[0] * b[1], a[3] * b[3]];
    let right = [a[2] * b[1], a[0] * b[2], a[1] * b[0], a[3] * b[3]];
    core::array::from_fn(|i| left[i] - right[i])
}

/// Native SSE quaternion/vector rotation. W participates in the shuffles too;
/// for finite inputs it is preserved, not replaced with a homogeneous one.
pub fn rotate(q: Quaternion, v: [f32; 4]) -> [f32; 4] {
    let c = cross_lanes(q, v);
    let inner = core::array::from_fn(|i| c[i] + q[3] * v[i]);
    let outer = cross_lanes(q, inner);
    core::array::from_fn(|i| outer[i] * 2.0 + v[i])
}

/// E60910's per-sample accumulation over already decoded 48-byte rows.
/// Normal and additive samples use IDENTICAL math: the asset flag/command flag
/// match belongs to the caller. In particular no rest subtraction is performed.
/// Start with Sqt::ZERO and call `finish_sample` after the final sample.
#[expect(
    clippy::assign_op_pattern,
    reason = "E60910 preserves sample-before-accumulator SIMD operand order"
)]
pub fn accumulate_sample(dst: &mut Sqt, src: Sqt, weight: f32) {
    let subtract = dot_yxzw(src.rotation, dst.rotation) <= -f32::EPSILON;
    for i in 0..4 {
        let q = src.rotation[i] * weight;
        dst.rotation[i] = if subtract {
            dst.rotation[i] - q
        } else {
            q + dst.rotation[i]
        };
        dst.scale[i] = src.scale[i] * weight + dst.scale[i];
        dst.translation[i] = src.translation[i] * weight + dst.translation[i];
    }
}

pub fn finish_sample(dst: &mut Sqt) {
    dst.rotation = normalize(dst.rotation);
}

/// E60910's one-bone sampling. A single sample is copied RAW (weight unused,
/// no normalization); two/three samples accumulate in authored order.
pub fn sample_bone(samples: &[Sqt], weights: &[f32]) -> Result<Sqt, MathError> {
    if samples.len() != weights.len() {
        return Err(MathError::WidthMismatch);
    }
    match samples.len() {
        1 => Ok(samples[0]),
        2 | 3 => {
            let mut dst = Sqt::ZERO;
            for (&src, &weight) in samples.iter().zip(weights) {
                accumulate_sample(&mut dst, src, weight);
            }
            finish_sample(&mut dst);
            Ok(dst)
        }
        _ => Err(MathError::InvalidSampleCount),
    }
}

/// Mode1: no threshold, endpoint-copy optimization or clamping.
pub fn blend_normal(dst: &mut Sqt, src: Sqt, weight: f32) {
    dst.rotation = nlerp(dst.rotation, src.rotation, weight);
    for i in 0..4 {
        dst.scale[i] += (src.scale[i] - dst.scale[i]) * weight;
        dst.translation[i] += (src.translation[i] - dst.translation[i]) * weight;
    }
}

/// Interpolated mode0. Full-add is deliberately separate: scalar masks above
/// 0.996 use the unnormalized raw source, not nlerp(identity,src,1).
pub fn blend_additive(dst: &mut Sqt, src: Sqt, weight: f32) {
    let delta = Sqt {
        rotation: nlerp(IDENTITY_ROTATION, src.rotation, weight),
        scale: core::array::from_fn(|i| 1.0 + (src.scale[i] - 1.0) * weight),
        translation: core::array::from_fn(|i| 0.0 + (src.translation[i] - 0.0) * weight),
    };
    add_full(dst, delta);
}

#[expect(
    clippy::assign_op_pattern,
    reason = "B19C80 full additive mode preserves source-before-destination MULPS order"
)]
pub fn add_full(dst: &mut Sqt, src: Sqt) {
    let rotated = rotate(dst.rotation, src.translation);
    for (i, translated) in rotated.into_iter().enumerate() {
        dst.translation[i] += translated * dst.scale[i];
        dst.scale[i] = src.scale[i] * dst.scale[i];
    }
    dst.rotation = multiply(dst.rotation, src.rotation);
}

#[derive(Clone, Copy, Debug)]
pub enum Mask<'a> {
    Scalar(f32),
    Bones(&'a [f32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskedBlend {
    Additive,
    Normal,
}

/// Modes0/3. modifier==1 raises alpha towards1; all other values multiply.
/// Bone masks have only the GLOBAL alpha gate and NEVER per-bone/full-copy
/// gates. Scalar masks have both discontinuities, exactly as B19C80 does.
pub fn blend_masked(
    dst: &mut [Sqt],
    src: &[Sqt],
    alpha: f32,
    mask: Mask<'_>,
    modifier: u32,
    mode: MaskedBlend,
) -> Result<(), MathError> {
    if dst.len() != src.len() {
        return Err(MathError::WidthMismatch);
    }
    let effective = |value: f32| {
        if modifier == 1 {
            (1.0 - value) * alpha + value
        } else {
            alpha * value
        }
    };
    match mask {
        Mask::Scalar(value) => {
            let weight = effective(value);
            if weight >= BLEND_MIN {
                for (dst, &src) in dst.iter_mut().zip(src) {
                    match (mode, weight > BLEND_FULL) {
                        (MaskedBlend::Normal, true) => *dst = src,
                        (MaskedBlend::Additive, true) => add_full(dst, src),
                        (MaskedBlend::Normal, false) => blend_normal(dst, src, weight),
                        (MaskedBlend::Additive, false) => blend_additive(dst, src, weight),
                    }
                }
            }
        }
        Mask::Bones(values) => {
            if values.len() < dst.len() {
                return Err(MathError::WidthMismatch);
            }
            if modifier == 1 || alpha >= BLEND_MIN {
                for ((dst, &src), &value) in dst.iter_mut().zip(src).zip(values) {
                    let weight = effective(value);
                    match mode {
                        MaskedBlend::Normal => blend_normal(dst, src, weight),
                        MaskedBlend::Additive => blend_additive(dst, src, weight),
                    }
                }
            }
        }
    }
    Ok(())
}

/// Validate once when decoding when possible; slices entering numerical kernels
/// must have one signed-byte parent per bone, with roots=-1 and parents earlier.
fn validate_parents(parents: &[i8], count: usize) -> Result<(), MathError> {
    if parents.len() != count {
        return Err(MathError::WidthMismatch);
    }
    for (i, &parent) in parents.iter().enumerate() {
        if parent < -1 || (parent >= 0 && parent as usize >= i) {
            return Err(MathError::InvalidParentOrder);
        }
    }
    Ok(())
}

fn global_rotation(pose: &[Sqt], parents: &[i8], i: usize, scratch: &[Quaternion]) -> Quaternion {
    let parent = parents[i];
    if parent < 0 {
        pose[i].rotation
    } else {
        multiply(scratch[parent as usize], pose[i].rotation)
    }
}

/// Pure mode2 options. Indices are ZERO-based signed native payload indices;
/// no graph/bone-id routing is performed here. `last` is inclusive.
#[derive(Clone, Copy, Debug)]
pub struct DefaultMaskBlend {
    pub first: i16,
    pub last: i16,
    pub translation_bone: i16,
    pub translation_preservation: f32,
    pub hierarchy_compensation: f32,
    pub channel_668: f32,
}

/// Mode2 with caller-owned scratch (at least last+1 quaternions, native cap64).
/// None mask is the native no-combine path. Invalid indices return an error,
/// never an invented root-parent identity or a partly published approximation.
pub fn blend_default_mask(
    dst: &mut [Sqt],
    src: &[Sqt],
    parents: &[i8],
    mask: Option<&[f32]>,
    options: DefaultMaskBlend,
    scratch: &mut [Quaternion],
) -> Result<(), MathError> {
    let Some(mask) = mask else {
        return Ok(());
    };
    if dst.len() != src.len() || mask.len() < dst.len() {
        return Err(MathError::WidthMismatch);
    }
    validate_parents(parents, dst.len())?;
    let DefaultMaskBlend {
        first,
        last,
        translation_bone,
        translation_preservation,
        hierarchy_compensation,
        channel_668,
    } = options;
    if first < 0
        || first as usize > dst.len()
        || last < -1
        || (last >= 0 && last as usize >= dst.len())
    {
        return Err(MathError::InvalidRange);
    }
    let first = first as usize;
    let end = (i32::from(last) + 1) as usize;
    let h = hierarchy_compensation * channel_668;
    let preserve = last >= 0 && h >= BLEND_MIN;
    if preserve {
        if end > 64 || scratch.len() < end {
            return Err(MathError::ScratchTooSmall);
        }
        // Native dereferences scratch[parent] even for a root if this gradient
        // passes. Reject that unproved/malformed case before modifying dst.
        for i in first..end {
            let missing = 1.0 - mask[i];
            if parents[i] < 0
                && missing < 1.0
                && 0.0 < missing - MASK_GRADIENT_EPSILON
                && missing * h >= BLEND_MIN
            {
                return Err(MathError::InvalidParentOrder);
            }
        }
        for i in 0..end {
            scratch[i] = global_rotation(dst, parents, i, scratch);
        }
    }
    if translation_bone < 0 || translation_preservation < BLEND_MIN {
        dst[..first].copy_from_slice(&src[..first]);
        for i in first..end {
            blend_normal(&mut dst[i], src[i], mask[i]);
        }
    } else {
        for i in 0..end {
            let mut saved = dst[i].translation;
            if i < first {
                dst[i] = src[i];
            } else {
                blend_normal(&mut dst[i], src[i], mask[i]);
            }
            if i == translation_bone as usize {
                // Native fminf, not MINSS, at these two scalar call sites.
                saved[1] = dst[i].translation[1].min(saved[1]);
                let weight = 1.0_f32.min(translation_preservation);
                for (lane, old) in saved.into_iter().enumerate() {
                    dst[i].translation[lane] += (old - dst[i].translation[lane]) * weight;
                }
            }
        }
    }
    if preserve {
        let mut next_ancestor = 0;
        for i in first..end {
            let parent = parents[i];
            if parent >= 0 {
                while next_ancestor <= parent as usize {
                    scratch[next_ancestor] = global_rotation(dst, parents, next_ancestor, scratch);
                    next_ancestor += 1;
                }
            }
            let missing = 1.0 - mask[i];
            let parent_missing = if parent < 0 {
                0.0
            } else {
                1.0 - mask[parent as usize]
            };
            if missing < 1.0
                && parent_missing < missing - MASK_GRADIENT_EPSILON
                && missing * h >= BLEND_MIN
            {
                let candidate = multiply(conjugate(scratch[parent as usize]), scratch[i]);
                dst[i].rotation = nlerp(dst[i].rotation, candidate, missing * h);
            }
        }
    }
    Ok(())
}

/// E601D0 shortest-direction quaternion, including native antiparallel axes.
/// Neither direction is normalized first; both four-lane sums/products are
/// retained until the native quaternion XYZ/W assembly explicitly replaces W.
pub fn direction_delta(current: [f32; 4], target: [f32; 4]) -> Quaternion {
    let mid = core::array::from_fn(|i| (target[i] + current[i]) * 0.5);
    let cross = cross_lanes(current, mid);
    let mut q = [
        cross[0],
        cross[1],
        cross[2],
        (mid[1] * current[1] + mid[0] * current[0]) + mid[2] * current[2],
    ];
    let mut norm = dot_yxzw(q, q);
    if norm <= IK_ANTIPARALLEL {
        q = if current[0].abs() <= 0.5 {
            [0.0, current[2], negate(current[1]), 0.0]
        } else {
            [current[1], negate(current[0]), 0.0, 0.0]
        };
        norm = (q[1] * q[1] + q[0] * q[0]) + q[2] * q[2];
    }
    if norm < NORMAL_MIN {
        IDENTITY_ROTATION
    } else {
        normalize_with_norm(q, norm_hadd(q))
    }
}

/// E601D0 after target-direction construction. Indices are ZERO-based. The
/// strength field is intentionally absent: native copies it but never reads it.
/// The caller owns the global enable-byte policy and passes reusable scratch.
pub fn direction_ik_toward(
    pose: &mut [Sqt],
    parents: &[i8],
    bone: usize,
    reference_bone: usize,
    reference_direction: [f32; 4],
    target_direction: [f32; 4],
    scratch: &mut [Quaternion],
) -> Result<(), MathError> {
    validate_parents(parents, pose.len())?;
    if pose.is_empty() || bone >= pose.len() || reference_bone >= pose.len() {
        return Err(MathError::BoneOutOfRange);
    }
    let end = bone.max(reference_bone) + 1;
    if end > 64 || scratch.len() < end {
        return Err(MathError::ScratchTooSmall);
    }
    for i in 0..end {
        scratch[i] = global_rotation(pose, parents, i, scratch);
    }
    let current = rotate(scratch[reference_bone], reference_direction);
    let delta = direction_delta(current, target_direction);
    let global = multiply(delta, scratch[bone]);
    pose[bone].rotation = if parents[bone] < 0 {
        global
    } else {
        multiply(conjugate(scratch[parents[bone] as usize]), global)
    };
    Ok(())
}

/// Native CRT choice at dword_7FF78C1E084C. It is explicit: do not guess its
/// live value or replace either path with the host Rust sin/cos implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeTrig {
    Sse2,
    Fma3,
}

// The native sine/cosine entry points use DOUBLE intermediate arithmetic even
// though their arguments/results are f32. Only bounded pose angles (|x|<=pi)
// reach this private kernel; native huge-argument reducers are not pose paths.
const SIN_COEFF: [f64; 4] = [
    f64::from_bits(0xbfc5_5555_5555_5555),
    f64::from_bits(0x3f81_1111_1111_1111),
    f64::from_bits(0xbf2a_01a0_1a01_a01a),
    f64::from_bits(0x3ec7_1de3_a556_c734),
];
const COS_COEFF: [f64; 4] = [
    f64::from_bits(0x3fa5_5555_5555_5555),
    f64::from_bits(0xbf56_c16c_16c1_6c16),
    f64::from_bits(0x3efa_01a0_1a01_a019),
    f64::from_bits(0xbe92_7e4f_b778_9f5c),
];
const ONE_SIXTH: f64 = f64::from_bits(0x3fc5_5555_5555_5555);
const TWO_OVER_PI: f64 = f64::from_bits(0x3fe4_5f30_6dc9_c883);
const PI_OVER_TWO_HEAD: f64 = f64::from_bits(0x3ff9_21fb_5440_0000);
const PI_OVER_TWO_TAIL: f64 = f64::from_bits(0x3dd0_b461_1a62_6331);
const PI_OVER_TWO_TAIL_HEAD: f64 = f64::from_bits(0x3dd0_b461_1a60_0000);
const PI_OVER_TWO_TAIL_TAIL: f64 = f64::from_bits(0x3ba3_198a_2e03_7073);
const PI_OVER_FOUR: f64 = f64::from_bits(0x3fe9_21fb_5444_2d18);

fn sin_poly(x: f64, trig: NativeTrig) -> f64 {
    let z = x * x;
    match trig {
        NativeTrig::Sse2 => {
            let high = (SIN_COEFF[3] * z + SIN_COEFF[2]) * (z * z);
            let low = SIN_COEFF[1] * z + SIN_COEFF[0];
            x + (high + low) * (x * z)
        }
        NativeTrig::Fma3 => {
            let p = z.mul_add(SIN_COEFF[3], SIN_COEFF[2]);
            let p = p.mul_add(z, SIN_COEFF[1]);
            let p = p.mul_add(z, SIN_COEFF[0]);
            p.mul_add(x * z, x)
        }
    }
}

fn cos_poly(x: f64, trig: NativeTrig, reduced_sine: bool) -> f64 {
    let z = x * x;
    match trig {
        NativeTrig::Sse2 => {
            let high = (COS_COEFF[3] * z + COS_COEFF[2]) * (z * z);
            let low = COS_COEFF[1] * z + COS_COEFF[0];
            let head = -0.5 * z + 1.0;
            head + (high + low) * (z * z)
        }
        NativeTrig::Fma3 => {
            // B4119C0 uses FMA for the head; B4112E0/B4111B0 do not.
            let head = if reduced_sine {
                z.mul_add(-0.5, 1.0)
            } else {
                1.0 - z * 0.5
            };
            let p = z.mul_add(COS_COEFF[3], COS_COEFF[2]);
            let p = p.mul_add(z, COS_COEFF[1]);
            let p = p.mul_add(z, COS_COEFF[0]);
            p.mul_add(z * z, head)
        }
    }
}

fn reduce_pose_angle(x: f64, trig: NativeTrig) -> (f64, i32, u64) {
    let turns = match trig {
        NativeTrig::Sse2 => (x * TWO_OVER_PI + 0.5) as i32,
        NativeTrig::Fma3 => TWO_OVER_PI.mul_add(x, 0.5) as i32,
    };
    let n = f64::from(turns);
    let head = match trig {
        NativeTrig::Sse2 => x - PI_OVER_TWO_HEAD * n,
        NativeTrig::Fma3 => (-n).mul_add(PI_OVER_TWO_HEAD, x),
    };
    let mut reduced = head - PI_OVER_TWO_TAIL * n;
    let exponent = (reduced.to_bits() << 1) >> 53;
    if trig == NativeTrig::Sse2 && (x.to_bits() >> 52) - exponent > 15 {
        let head2 = head - PI_OVER_TWO_TAIL_HEAD * n;
        let error = (head - head2) - PI_OVER_TWO_TAIL_HEAD * n;
        let tail = PI_OVER_TWO_TAIL_TAIL * n - error;
        reduced = head2 - tail;
    }
    (reduced, turns, exponent)
}

fn pose_sin(angle: f32, trig: NativeTrig) -> f32 {
    let x = f64::from(angle);
    let abs = x.abs();
    if abs <= PI_OVER_FOUR {
        if abs < f64::from_bits(0x3f20_0000_0000_0000) {
            return angle;
        }
        if abs < f64::from_bits(0x3f80_0000_0000_0000) {
            let cube = (x * x) * x;
            return match trig {
                NativeTrig::Sse2 => (x - cube * ONE_SIXTH) as f32,
                NativeTrig::Fma3 => (-cube).mul_add(ONE_SIXTH, x) as f32,
            };
        }
        return sin_poly(x, trig) as f32;
    }
    let (r, quadrant, exponent) = reduce_pose_angle(abs, trig);
    let mut result = if trig == NativeTrig::Sse2 && exponent < 1010 {
        if quadrant & 1 != 0 {
            if exponent <= 990 {
                1.0
            } else {
                1.0 - (r * r) * 0.5
            }
        } else if exponent <= 990 {
            r
        } else {
            r - (ONE_SIXTH * r) * (r * r)
        }
    } else if quadrant & 1 != 0 {
        cos_poly(r, trig, true)
    } else {
        sin_poly(r, trig)
    };
    if ((quadrant >> 1) & 1 != 0) ^ angle.is_sign_negative() {
        result = match trig {
            NativeTrig::Sse2 => 0.0 - result,
            NativeTrig::Fma3 => -result,
        };
    }
    result as f32
}

fn pose_cos(angle: f32, trig: NativeTrig) -> f32 {
    let x = f64::from(angle);
    if x.abs() <= PI_OVER_FOUR {
        if trig == NativeTrig::Fma3 && x.abs() < f64::from_bits(0x3f80_0000_0000_0000) {
            if x.abs() < f64::from_bits(0x3f20_0000_0000_0000) {
                return 1.0;
            }
            return (-(x * 0.5)).mul_add(x, 1.0) as f32;
        }
        return cos_poly(x, trig, false) as f32;
    }
    let (r, quadrant, exponent) = reduce_pose_angle(x.abs(), trig);
    let mut result = if trig == NativeTrig::Sse2 && exponent < 1010 {
        if quadrant & 1 != 0 {
            if exponent <= 990 {
                r
            } else {
                r - (ONE_SIXTH * r) * (r * r)
            }
        } else if exponent <= 990 {
            1.0
        } else {
            1.0 - (r * r) * 0.5
        }
    } else if quadrant & 1 != 0 {
        sin_poly(r, trig)
    } else {
        cos_poly(r, trig, false)
    };
    if (quadrant + 1) & 2 != 0 {
        result = match trig {
            NativeTrig::Sse2 => 0.0 - result,
            NativeTrig::Fma3 => -result,
        };
    }
    result as f32
}

/// E60383–E603D1 plus A7596E0/A7593E0/A759560. Pitch is negated BEFORE
/// clamping; the X-then-Y identity-matrix operations retain native zero lanes.
pub fn direction_target(yaw: f32, pitch: f32, trig: NativeTrig) -> [f32; 4] {
    let b = max_sse(min_sse(negate(pitch), IK_DRIVER_LIMIT), -IK_DRIVER_LIMIT)
        * core::f32::consts::FRAC_PI_2;
    let a = max_sse(min_sse(yaw, IK_DRIVER_LIMIT), -IK_DRIVER_LIMIT) * core::f32::consts::PI;
    let sb = pose_sin(b, trig);
    let cb = pose_cos(b, trig);
    let sa = pose_sin(a, trig);
    let ca = pose_cos(a, trig);
    let x = 0.0_f32;
    let y = 0.0 * cb - 1.0 * sb;
    let z = 1.0 * cb + 0.0 * sb;
    [x * ca + z * sa, y, z * ca - x * sa, 0.0]
}

/// D0275504 / A69B250: optional Z(-roll*pi/2), X(-pitch*pi/2),
/// Y(yaw*pi), RIGHT-multiplied in that order. Small original axes are skipped.
pub fn euler_override(
    yaw: f32,
    pitch: f32,
    roll: f32,
    authored: Quaternion,
    trig: NativeTrig,
) -> Quaternion {
    let mut generated = IDENTITY_ROTATION;
    for (value, axis, multiplier) in [
        (roll, 2, core::f32::consts::FRAC_PI_2),
        (pitch, 0, core::f32::consts::FRAC_PI_2),
        (yaw, 1, core::f32::consts::PI),
    ] {
        // COMISS/JBE skips unordered original inputs too. Z/X negate before
        // MINSS/MAXSS, not after clamping (A69B2C4/A69B3CF).
        if value.abs() > f32::EPSILON {
            let signed = if axis == 1 { value } else { negate(value) };
            let angle = (max_sse(min_sse(signed, 1.0), -1.0) * multiplier) * 0.5;
            let mut q = [0.0; 4];
            q[axis] = pose_sin(angle, trig);
            q[3] = pose_cos(angle, trig);
            generated = multiply(generated, q);
        }
    }
    multiply(generated, authored)
}

/// B1B190 root: raw root quaternion is retained; only scale is collapsed.
pub fn compose_root(mut local: Sqt) -> Sqt {
    local.scale = uniform_scale(local.scale);
    local
}

fn uniform_scale(scale: [f32; 4]) -> [f32; 4] {
    let mean = ((scale[1] + scale[0]) + scale[2]) * 0.333_333_34;
    [max_sse(f32::EPSILON, mean); 4]
}

/// B1B190 nonroot. Parent scale ALWAYS affects translated position, even when
/// inherit_scale=false. Local scale W is ignored by the XYZ mean; result splats
/// to all four lanes. Nonroot quaternion normalization uses 503AA0.
pub fn compose_child(parent: Sqt, local: Sqt, inherit_scale: bool) -> Sqt {
    let rotation = normalize(multiply(parent.rotation, local.rotation));
    let rotated = rotate(parent.rotation, local.translation);
    let translation =
        core::array::from_fn(|i| rotated[i] * parent.scale[i] + parent.translation[i]);
    let scale = if inherit_scale {
        core::array::from_fn(|i| parent.scale[i] * local.scale[i])
    } else {
        local.scale
    };
    Sqt {
        rotation,
        scale: uniform_scale(scale),
        translation,
    }
}

/// In-place hierarchy composition, no scratch or allocation.
pub fn compose_hierarchy(
    pose: &mut [Sqt],
    parents: &[i8],
    inherit_scale: bool,
) -> Result<(), MathError> {
    validate_parents(parents, pose.len())?;
    for i in 0..pose.len() {
        pose[i] = if parents[i] < 0 {
            compose_root(pose[i])
        } else {
            compose_child(pose[parents[i] as usize], pose[i], inherit_scale)
        };
    }
    Ok(())
}

fn shuffle<const CONTROL: u8>(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[usize::from(CONTROL & 3)],
        a[usize::from((CONTROL >> 2) & 3)],
        b[usize::from((CONTROL >> 4) & 3)],
        b[usize::from(CONTROL >> 6)],
    ]
}

/// B18220's literal SSE column-vector matrix, including UNUSED fourth basis
/// lanes (which are not generally zero). Translation is copied as four lanes,
/// usually W=0, NOT an affine W=1. Consumers of geometry use XYZ only.
/// Scale is per-column, including nonuniform scales; no f64 recomputation.
pub fn matrix_columns(sqt: Sqt) -> MatrixColumns {
    let q = sqt.rotation;
    let twice = q.map(|v| v + v);
    let a = shuffle::<65>(q, q);
    let b = shuffle::<165>(twice, twice);
    let c = shuffle::<254>(q, q);
    let d = shuffle::<26>(twice, twice);
    let products_a = core::array::from_fn(|i| a[i] * b[i]);
    let products_b = core::array::from_fn(|i| c[i] * d[i]);
    let xx = [q[0] * twice[0]; 4];
    let col0 = core::array::from_fn(|i| {
        let a = if i == 0 {
            negate(products_a[i])
        } else {
            products_a[i]
        };
        let b = if i == 1 {
            negate(products_b[i])
        } else {
            products_b[i]
        };
        ((a - b) + if i == 0 { 1.0 } else { 0.0 }) * sqt.scale[0]
    });
    let packed = shuffle::<13>(products_a, xx);
    let a = shuffle::<24>(packed, packed);
    let b = shuffle::<49>(products_b, products_b);
    let col1 = core::array::from_fn(|i| {
        let a = if i == 1 { negate(a[i]) } else { a[i] };
        let b = if i == 2 { negate(b[i]) } else { b[i] };
        ((a - b) + if i == 1 { 1.0 } else { 0.0 }) * sqt.scale[1]
    });
    let a = shuffle::<14>(products_a, xx);
    let b = shuffle::<14>(products_b, products_a);
    let col2 = core::array::from_fn(|i| {
        let a = if i == 2 { negate(a[i]) } else { a[i] };
        let b = if i == 0 { negate(b[i]) } else { b[i] };
        ((a - b) + if i == 2 { 1.0 } else { 0.0 }) * sqt.scale[2]
    });
    [col0, col1, col2, sqt.translation]
}

/// Opcode7 adds XYZ with an explicitly zero W lane, retaining translation W.
#[expect(
    clippy::assign_op_pattern,
    reason = "Opcode7 preserves source-before-destination ADDPS, including the fourth lane"
)]
pub fn add_translation(pose: &mut Sqt, delta: [f32; 3]) {
    for (i, value) in [delta[0], delta[1], delta[2], 0.0].into_iter().enumerate() {
        pose.translation[i] = value + pose.translation[i];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(v: [f32; 4]) -> [u32; 4] {
        v.map(f32::to_bits)
    }

    pub(super) fn native_axis_fixture(magnitude: f32) -> f32 {
        // RSQRTPS seeds differ by CPU; retain exact native Newton arithmetic.
        // The SIMD bridge independently checks the intrinsic's raw result.
        let squared = magnitude * magnitude;
        let seed = reciprocal_sqrt_estimate(squared);
        magnitude * ((3.0 - (seed * seed) * squared) * (0.5 * seed))
    }

    #[test]
    fn native_layout_and_single_sample_are_raw() {
        assert_eq!(core::mem::size_of::<Sqt>(), 48);
        assert_eq!(core::mem::align_of::<Sqt>(), 16);
        assert_eq!(core::mem::offset_of!(Sqt, rotation), 0);
        assert_eq!(core::mem::offset_of!(Sqt, scale), 16);
        assert_eq!(core::mem::offset_of!(Sqt, translation), 32);
        let raw = Sqt {
            rotation: [0.0, 0.0, 0.0, 2.0],
            scale: [2.0, 3.0, 4.0, 5.0],
            translation: [6.0, 7.0, 8.0, 0.0],
        };
        // E60910 count==1 ignores weight and does not call 503AA0.
        assert_eq!(sample_bone(&[raw], &[0.25]), Ok(raw));
    }

    #[test]
    fn sampling_hemisphere_uses_accumulator_and_negative_epsilon() {
        let mut dst = Sqt::ZERO;
        let mut sample = Sqt {
            rotation: [1.0, 0.0, 0.0, 0.0],
            scale: [2.0; 4],
            translation: [4.0, 8.0, 12.0, 0.0],
        };
        accumulate_sample(&mut dst, sample, 0.25);
        sample.rotation = [-1.0, 0.0, 0.0, 0.0];
        accumulate_sample(&mut dst, sample, 0.75);
        assert_eq!(dst.rotation, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(dst.scale, [2.0; 4]);
        assert_eq!(dst.translation, [4.0, 8.0, 12.0, 0.0]);
        dst.rotation = [f32::EPSILON, 0.0, 0.0, 0.0];
        accumulate_sample(&mut dst, sample, 0.5);
        assert_eq!(dst.rotation[0], f32::EPSILON + 0.5);
        dst.rotation = [f32::EPSILON * 0.5, 0.0, 0.0, 0.0];
        accumulate_sample(&mut dst, sample, 0.5);
        assert_eq!(dst.rotation[0], -0.5 + f32::EPSILON * 0.5);
    }

    #[test]
    fn normalization_has_two_distinct_zero_contracts() {
        assert_eq!(normalize([0.0; 4]), IDENTITY_ROTATION);
        assert!(nlerp([0.0; 4], [0.0; 4], 0.5).into_iter().all(f32::is_nan));
        // 503AA0 uses this CPU's RSQRTPS seed, not a universal0x3f7ff000.
        assert_eq!(
            bits(normalize(IDENTITY_ROTATION)),
            [0, 0, 0, native_axis_fixture(1.0).to_bits()]
        );
    }

    #[test]
    fn normal_and_additive_keep_four_lane_arithmetic() {
        let src = Sqt {
            rotation: IDENTITY_ROTATION,
            scale: [3.0, 5.0, 7.0, 9.0],
            translation: [4.0, 8.0, 12.0, 16.0],
        };
        let mut normal = Sqt::IDENTITY;
        blend_normal(&mut normal, src, 0.25);
        assert_eq!(normal.scale, [1.5, 2.0, 2.5, 3.0]);
        assert_eq!(normal.translation, [1.0, 2.0, 3.0, 4.0]);
        let mut additive = Sqt {
            rotation: [0.0, 0.0, 1.0, 0.0],
            scale: [2.0, 3.0, 4.0, 5.0],
            translation: [10.0, 20.0, 30.0, 40.0],
        };
        blend_additive(&mut additive, src, 0.25);
        assert_eq!(additive.scale, [3.0, 6.0, 10.0, 15.0]);
        assert_eq!(additive.translation, [8.0, 14.0, 42.0, 60.0]);
    }

    #[test]
    fn scalar_mask_full_branch_is_discontinuous_and_array_is_not() {
        let src = [Sqt {
            rotation: [0.0, 0.0, 0.0, 2.0],
            scale: [2.0; 4],
            translation: [10.0; 4],
        }];
        let mut scalar = [Sqt::IDENTITY];
        blend_masked(
            &mut scalar,
            &src,
            0.997,
            Mask::Scalar(1.0),
            0,
            MaskedBlend::Normal,
        )
        .unwrap();
        assert_eq!(scalar, src);
        let mut array = [Sqt::IDENTITY];
        blend_masked(
            &mut array,
            &src,
            0.997,
            Mask::Bones(&[1.0]),
            0,
            MaskedBlend::Normal,
        )
        .unwrap();
        assert_ne!(array[0].rotation, src[0].rotation);
        // f32(10 * f32(0.997)) is a halfway case, rounded EVEN down; it is
        // not the independently rounded decimal literal 9.97.
        assert_eq!(array[0].translation, [f32::from_bits(0x411f_851e); 4]);
        let before = scalar;
        blend_masked(
            &mut scalar,
            &src,
            0.003,
            Mask::Bones(&[1.0]),
            0,
            MaskedBlend::Normal,
        )
        .unwrap();
        assert_eq!(scalar, before);
        let mut raised = [Sqt::IDENTITY];
        blend_masked(
            &mut raised,
            &src,
            0.0,
            Mask::Bones(&[0.5]),
            1,
            MaskedBlend::Normal,
        )
        .unwrap();
        assert_eq!(raised[0].translation, [5.0; 4]);
    }

    #[test]
    fn default_mask_copies_prefix_and_preserves_translation_with_y_minimum() {
        let mut dst = [Sqt::IDENTITY; 3];
        dst[1].translation = [10.0, 1.0, 30.0, 0.0];
        let mut src = [Sqt::IDENTITY; 3];
        src[0].translation = [2.0, 3.0, 4.0, 0.0];
        src[1].translation = [2.0, 5.0, 6.0, 0.0];
        src[2].translation = [8.0, 10.0, 12.0, 0.0];
        blend_default_mask(
            &mut dst,
            &src,
            &[-1, 0, 1],
            Some(&[1.0, 0.5, 0.25]),
            DefaultMaskBlend {
                first: 1,
                last: 2,
                translation_bone: 1,
                translation_preservation: 0.5,
                hierarchy_compensation: 0.0,
                channel_668: 1.0,
            },
            &mut [[0.0; 4]; 64],
        )
        .unwrap();
        assert_eq!(dst[0], src[0]);
        assert_eq!(dst[1].translation, [8.0, 2.0, 24.0, 0.0]);
        assert_eq!(dst[2].translation, [2.0, 2.5, 3.0, 0.0]);
    }

    #[test]
    fn hierarchy_scale_flag_never_disables_translation_scale() {
        let root = compose_root(Sqt {
            scale: [2.0, 4.0, 6.0, 100.0],
            ..Sqt::IDENTITY
        });
        assert_eq!(root.scale, [4.0; 4]);
        let child = Sqt {
            scale: [3.0, 6.0, 9.0, 200.0],
            translation: [1.0, 2.0, 3.0, 0.0],
            ..Sqt::IDENTITY
        };
        let inherited = compose_child(root, child, true);
        let independent = compose_child(root, child, false);
        assert_eq!(inherited.translation, [4.0, 8.0, 12.0, 0.0]);
        assert_eq!(independent.translation, inherited.translation);
        assert_eq!(inherited.scale, [24.0; 4]);
        assert_eq!(independent.scale, [6.0; 4]);
        let tiny = compose_root(Sqt {
            scale: [-1.0; 4],
            rotation: [0.0, 0.0, 0.0, 2.0],
            ..Sqt::IDENTITY
        });
        assert_eq!(tiny.scale, [f32::EPSILON; 4]);
        assert_eq!(tiny.rotation[3], 2.0);
    }

    #[test]
    fn matrix_is_native_columns_with_nonuniform_scale_and_ignored_fourth_lanes() {
        // B18220 exact products for q=(1,2,3,4), no normalization in publisher.
        let matrix = matrix_columns(Sqt {
            rotation: [1.0, 2.0, 3.0, 4.0],
            scale: [2.0, 3.0, 5.0, 99.0],
            translation: [7.0, 8.0, 9.0, 0.0],
        });
        assert_eq!(
            matrix,
            [
                [-50.0, 56.0, -20.0, 8.0],
                [-60.0, -57.0, 60.0, -42.0],
                [110.0, 20.0, -45.0, -30.0],
                [7.0, 8.0, 9.0, 0.0]
            ]
        );
    }

    #[test]
    fn direction_ik_antiparallel_uses_both_native_axis_branches() {
        #[cfg(target_arch = "x86_64")]
        {
            assert_eq!(
                bits(direction_delta([0.0, 0.0, 1.0, 0.0], [0.0, 0.0, -1.0, 0.0])),
                [0, native_axis_fixture(1.0).to_bits(), 0x8000_0000, 0]
            );
            assert_eq!(
                bits(direction_delta([1.0, 0.0, 0.0, 0.0], [-1.0, 0.0, 0.0, 0.0])),
                [0, (-native_axis_fixture(1.0)).to_bits(), 0, 0]
            );
        }
        assert_eq!(direction_delta([0.0; 4], [0.0; 4]), IDENTITY_ROTATION);
        for trig in [NativeTrig::Sse2, NativeTrig::Fma3] {
            assert_eq!(direction_target(0.0, 0.0, trig), [0.0, 0.0, 1.0, 0.0]);
            // A69B250 skips axes at EXACT epsilon, returning raw authored Q.
            assert_eq!(
                euler_override(f32::EPSILON, -f32::EPSILON, 0.0, IDENTITY_ROTATION, trig),
                IDENTITY_ROTATION
            );
        }
    }
}

#[cfg(test)]
mod gradient_and_direction_fixtures {
    use super::*;

    #[test]
    fn native_default_mask_compensates_a_world_rotation_gradient() {
        let mut dst = [Sqt::IDENTITY; 2];
        let src = [
            Sqt {
                rotation: [0.0, 0.0, 1.0, 0.0],
                ..Sqt::IDENTITY
            },
            Sqt::IDENTITY,
        ];
        // B19C80 mode2: root copied, child locally blended, then missing*h=1
        // restores the OLD child world orientation relative to the NEW root.
        blend_default_mask(
            &mut dst,
            &src,
            &[-1, 0],
            Some(&[1.0, 0.5]),
            DefaultMaskBlend {
                first: 1,
                last: 1,
                translation_bone: -1,
                translation_preservation: 0.0,
                hierarchy_compensation: 2.0,
                channel_668: 1.0,
            },
            &mut [[0.0; 4]; 64],
        )
        .unwrap();
        assert_eq!(dst[0].rotation, [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(
            dst[1].rotation.map(f32::to_bits),
            [0, 0, (-tests::native_axis_fixture(1.0)).to_bits(), 0]
        );
    }

    #[test]
    fn zero_bone_mask_still_normalizes_instead_of_skipping() {
        let mut dst = [Sqt {
            rotation: [0.0, 0.0, 0.0, 2.0],
            ..Sqt::IDENTITY
        }];
        blend_masked(
            &mut dst,
            &[Sqt::IDENTITY],
            0.5,
            Mask::Bones(&[0.0]),
            0,
            MaskedBlend::Normal,
        )
        .unwrap();
        assert_eq!(
            dst[0].rotation.map(f32::to_bits),
            [0, 0, 0, tests::native_axis_fixture(2.0).to_bits()]
        );
    }

    #[test]
    fn native_direction_target_uses_normalized_drivers_and_signed_pitch() {
        for trig in [NativeTrig::Sse2, NativeTrig::Fma3] {
            // Native float pi/2 argument: sin=1, cos=-4.37113883e-8.
            assert_eq!(
                direction_target(0.5, 0.0, trig).map(f32::to_bits),
                [0x3f80_0000, 0, 0xb33b_bd2e, 0],
            );
            assert_eq!(
                direction_target(0.0, 0.5, trig).map(f32::to_bits),
                [0, 0x3f35_04f3, 0x3f35_04f3, 0],
            );
        }
    }

    #[test]
    fn direction_ik_changes_only_rotation_and_does_not_renormalize_local() {
        let original = Sqt {
            // A forbidden final normalize would destroy this nonunit magnitude.
            rotation: [0.0, 0.0, 0.0, 0.5],
            scale: [2.0, 3.0, 4.0, 5.0],
            translation: [6.0, 7.0, 8.0, 0.0],
        };
        let mut pose = [original];
        direction_ik_toward(
            &mut pose,
            &[-1],
            0,
            0,
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0, 0.0],
            &mut [[0.0; 4]; 64],
        )
        .unwrap();
        assert_eq!(
            pose[0].rotation,
            [0.0, tests::native_axis_fixture(1.0) * 0.5, 0.0, 0.0]
        );
        assert_eq!(pose[0].scale, original.scale);
        assert_eq!(pose[0].translation, original.translation);
    }
}
