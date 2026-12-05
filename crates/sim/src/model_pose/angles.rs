//! Build 104319's scalar angle kernels, transcribed from native instructions.
//!
//! Evidence: `LiveHeroPoseAngles.md`. B410A04/B411A48 are unconditional SSE2
//! kernels with f64 intermediates, NOT the dispatched sine/cosine kernels in
//! `math.rs`. Neither NativeTrig choice changes these functions. All finite f32
//! inputs are supported; CRT exception/status side effects are not pose state.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AngleError {
    NonFiniteInput,
}

const PI: f32 = f32::from_bits(0x4049_0fdb);
const TAU: f32 = f32::from_bits(0x40c9_0fdb);
const THREE_PI: f32 = f32::from_bits(0x4116_cbe4);
const HALF_PI: f64 = f64::from_bits(0x3ff9_21fb_5444_2d18);
const DOUBLE_PI: f64 = f64::from_bits(0x4009_21fb_5444_2d18);

// Native qwords B9F7F10..B9F8690 inclusive: atan(i/256), i=16..256.
// These are source data, not host-generated transcendental approximations.
const ATAN_GRID: [u64; 241] = [
    0x3faff55bb72cfde9,
    0x3fb0f99ea71d52a6,
    0x3fb1f86dbf082d58,
    0x3fb2f719318a4a9a,
    0x3fb3f59f0e7c559d,
    0x3fb4f3fd677292fb,
    0x3fb5f2324fd2d7b2,
    0x3fb6f03bdcea4b0c,
    0x3fb7ee182602f10e,
    0x3fb8ebc54478fb28,
    0x3fb9e94153cfdcf1,
    0x3fbae68a71c722b8,
    0x3fbbe39ebe6f07c3,
    0x3fbce07c5c3cca32,
    0x3fbddd21701eba6e,
    0x3fbed98c2190043a,
    0x3fbfd5ba9aac2f6d,
    0x3fc068d584212b3d,
    0x3fc0e6adccf40881,
    0x3fc1646541060850,
    0x3fc1e1fafb043726,
    0x3fc25f6e171a535c,
    0x3fc2dcbdb2fba1ff,
    0x3fc359e8edeb99a3,
    0x3fc3d6eee8c6626c,
    0x3fc453cec6092a9e,
    0x3fc4d087a9da4f17,
    0x3fc54d18ba11570a,
    0x3fc5c9811e3ec269,
    0x3fc645bfffb3aa73,
    0x3fc6c1d4898933d8,
    0x3fc73dbde8a7d201,
    0x3fc7b97b4bce5b02,
    0x3fc8350be398ebc7,
    0x3fc8b06ee2879c28,
    0x3fc92ba37d050271,
    0x3fc9a6a8e96c8626,
    0x3fca217e601081a5,
    0x3fca9c231b403279,
    0x3fcb1696574d780b,
    0x3fcb90d7529260a2,
    0x3fcc0ae54d768466,
    0x3fcc84bf8a742e6d,
    0x3fccfe654e1d5395,
    0x3fcd77d5df205736,
    0x3fcdf110864c9d9d,
    0x3fce6a148e96ec4d,
    0x3fcee2e1451d980c,
    0x3fcf5b75f92c80dd,
    0x3fcfd3d1fc40dbe4,
    0x3fd025fa510665b5,
    0x3fd061eea03d6290,
    0x3fd09dc597d86362,
    0x3fd0d97ee509acb3,
    0x3fd1151a362431c9,
    0x3fd150973a9ce546,
    0x3fd18bf5a30bf178,
    0x3fd1c735212dd883,
    0x3fd2025567e47c95,
    0x3fd23d562b381041,
    0x3fd278372057ef45,
    0x3fd2b2f7fd9b5fe2,
    0x3fd2ed987a823cfe,
    0x3fd328184fb58951,
    0x3fd362773707ebcb,
    0x3fd39cb4eb76157b,
    0x3fd3d6d129271134,
    0x3fd410cbad6c7d32,
    0x3fd44aa436c2af09,
    0x3fd4845a84d0c21b,
    0x3fd4bdee586890e6,
    0x3fd4f75f73869978,
    0x3fd530ad9951cd49,
    0x3fd569d88e1b4cd7,
    0x3fd5a2e0175e0f4e,
    0x3fd5dbc3fbbe768d,
    0x3fd614840309cfe1,
    0x3fd64d1ff635c1c5,
    0x3fd685979f5fa6fd,
    0x3fd6bdeac9cbd76c,
    0x3fd6f61941e4def0,
    0x3fd72e22d53aa2a9,
    0x3fd7660752817501,
    0x3fd79dc6899118d1,
    0x3fd7d5604b63b3f7,
    0x3fd80cd46a14b1d0,
    0x3fd84422b8df95d7,
    0x3fd87b4b0c1ebedb,
    0x3fd8b24d394a1b25,
    0x3fd8e92916f5cde8,
    0x3fd91fde7cd0c662,
    0x3fd9566d43a34907,
    0x3fd98cd5454d6b18,
    0x3fd9c3165cc58107,
    0x3fd9f93066168001,
    0x3fda2f233e5e530b,
    0x3fda64eec3cc23fc,
    0x3fda9a92d59e98cf,
    0x3fdad00f5422058b,
    0x3fdb056420ae9343,
    0x3fdb3a911da65c6c,
    0x3fdb6f962e737efb,
    0x3fdba473378624a5,
    0x3fdbd9281e528191,
    0x3fdc0db4c94ec9ef,
    0x3fdc42191ff11eb6,
    0x3fdc76550aad71f8,
    0x3fdcaa6872f3631b,
    0x3fdcde53432c1350,
    0x3fdd121566b7f2ad,
    0x3fdd45aec9ec862b,
    0x3fdd791f5a1226f4,
    0x3fddac670561bb4f,
    0x3fdddf85bb026974,
    0x3fde127b6b0744af,
    0x3fde4548066cf51a,
    0x3fde77eb7f175a34,
    0x3fdeaa65c7cf28c4,
    0x3fdedcb6d43f8434,
    0x3fdf0ede98f393cf,
    0x3fdf40dd0b541417,
    0x3fdf72b221a4e495,
    0x3fdfa45dd3029258,
    0x3fdfd5e0175fdf83,
    0x3fe0039c73c1a40b,
    0x3fe01c341e82422d,
    0x3fe034b709250488,
    0x3fe04d25314342e5,
    0x3fe0657e94db30cf,
    0x3fe07dc3324e9b38,
    0x3fe095f30861a58f,
    0x3fe0ae0e1639866c,
    0x3fe0c6145b5b43da,
    0x3fe0de05d7aa6f7c,
    0x3fe0f5e28b67e295,
    0x3fe10daa77307a0d,
    0x3fe1255d9bfbd2a8,
    0x3fe13cfbfb1b056e,
    0x3fe1548596376469,
    0x3fe16bfa6f5137e1,
    0x3fe1835a88be7c13,
    0x3fe19aa5e5299f99,
    0x3fe1b1dc87904284,
    0x3fe1c8fe7341f64f,
    0x3fe1e00babdefeb3,
    0x3fe1f7043557138a,
    0x3fe20de813e823b1,
    0x3fe224b74c1d192a,
    0x3fe23b71e2cc9e6a,
    0x3fe25217dd17e501,
    0x3fe268a940696da6,
    0x3fe27f261273d1b3,
    0x3fe2958e59308e30,
    0x3fe2abe21aded073,
    0x3fe2c2215e024465,
    0x3fe2d84c2961e48b,
    0x3fe2ee628406cbca,
    0x3fe30464753b090a,
    0x3fe31a52048874be,
    0x3fe3302b39b78856,
    0x3fe345f01cce37bb,
    0x3fe35ba0b60eccce,
    0x3fe3713d0df6c503,
    0x3fe386c52d3db11e,
    0x3fe39c391cd41719,
    0x3fe3b198e5e2564a,
    0x3fe3c6e491c78dc4,
    0x3fe3dc1c2a188504,
    0x3fe3f13fb89e96f4,
    0x3fe4064f47569f48,
    0x3fe41b4ae06fea41,
    0x3fe430328e4b26d5,
    0x3fe445065b795b55,
    0x3fe459c652badc7f,
    0x3fe46e727efe4715,
    0x3fe4830aeb5f7bfd,
    0x3fe4978fa3269ee1,
    0x3fe4ac00b1c71762,
    0x3fe4c05e22de94e4,
    0x3fe4d4a8023414e8,
    0x3fe4e8de5bb6ec04,
    0x3fe4fd013b7dd17e,
    0x3fe51110adc5ed81,
    0x3fe5250cbef1e9fa,
    0x3fe538f57b89061e,
    0x3fe54ccaf0362c8f,
    0x3fe5608d29c70c34,
    0x3fe5743c352b33b9,
    0x3fe587d81f732fba,
    0x3fe59b60f5cfab9d,
    0x3fe5aed6c5909517,
    0x3fe5c2399c244260,
    0x3fe5d58987169b18,
    0x3fe5e8c6941043cf,
    0x3fe5fbf0d0d5cc49,
    0x3fe60f084b46e05e,
    0x3fe6220d115d7b8d,
    0x3fe634ff312d1f3b,
    0x3fe647deb8e20b8f,
    0x3fe65aabb6c07b02,
    0x3fe66d663923e086,
    0x3fe6800e4e7e2857,
    0x3fe692a40556fb6a,
    0x3fe6a5276c4b0575,
    0x3fe6b798920b3d98,
    0x3fe6c9f7855c3198,
    0x3fe6dc44551553ae,
    0x3fe6ee7f10204aef,
    0x3fe700a7c5784633,
    0x3fe712be84295198,
    0x3fe724c35b4fae7b,
    0x3fe736b65a172dff,
    0x3fe748978fba8e0f,
    0x3fe75a670b82d8d8,
    0x3fe76c24dcc6c6c0,
    0x3fe77dd112ea22c7,
    0x3fe78f6bbd5d315e,
    0x3fe7a0f4eb9c19a2,
    0x3fe7b26cad2e50fd,
    0x3fe7c3d311a6092b,
    0x3fe7d528289fa093,
    0x3fe7e66c01c114fd,
    0x3fe7f79eacb97898,
    0x3fe808c03940694a,
    0x3fe819d0b7158a4c,
    0x3fe82ad036000005,
    0x3fe83bbec5cdee22,
    0x3fe84c9c7653f7ea,
    0x3fe85d69576cc2c5,
    0x3fe86e2578f87ae5,
    0x3fe87ed0eadc5a2a,
    0x3fe88f6bbd023118,
    0x3fe89ff5ff57f1f7,
    0x3fe8b06fc1cf3dfe,
    0x3fe8c0d9145cf49d,
    0x3fe8d13206f8c4ca,
    0x3fe8e17aa99cc05d,
    0x3fe8f1b30c44f167,
    0x3fe901db3eeef187,
    0x3fe911f35199833b,
    0x3fe921fb54442d18,
];

/// B410A04: XMM0=y, XMM1=x; output radians in XMM0.
/// Signs are read from the original operands, including all four zero pairs.
pub fn atan2(y: f32, x: f32) -> Result<f32, AngleError> {
    if !y.is_finite() || !x.is_finite() {
        return Err(AngleError::NonFiniteInput);
    }
    let dy = f64::from(y);
    let dx = f64::from(x);
    let negative_y = y.is_sign_negative();
    let negative_x = x.is_sign_negative();
    if y == 0.0 {
        return Ok(if negative_x { PI.copysign(y) } else { y });
    }
    if x == 0.0 {
        return Ok((HALF_PI as f32).copysign(y));
    }
    let exponent_delta =
        ((dy.to_bits() >> 52) & 0x7ff) as i32 - ((dx.to_bits() >> 52) & 0x7ff) as i32;
    if exponent_delta > 26 {
        return Ok((HALF_PI as f32).copysign(y));
    }
    if exponent_delta < -13 && !negative_x {
        if exponent_delta < -150 {
            return Ok(0.0_f32.copysign(y));
        }
        if exponent_delta >= -126 {
            return Ok((dy / dx) as f32);
        }
        // B410BBB..C65: multiply by 2^100 before division, then restore the
        // double exponent in integer space. For finite f32 operands and this
        // delta range the restored f64 is always normal (exponent>=873), so
        // native's f64-subnormal rounding branch cannot be reached.
        let scaled = (f64::from_bits(0x4630_0000_0000_0000) * dy) / dx;
        let bits = scaled.to_bits();
        let exponent = ((bits >> 52) & 0x7ff) - 100;
        let restored = (bits & 0x800f_ffff_ffff_ffff) | (exponent << 52);
        return Ok(f64::from_bits(restored) as f32);
    }
    if exponent_delta < -26 && negative_x {
        return Ok(PI.copysign(y));
    }
    let mut small = dy.abs();
    let mut large = dx.abs();
    let swapped = small > large;
    if swapped {
        core::mem::swap(&mut small, &mut large);
    }
    let mut angle = small / large;
    if angle > 0.0625 {
        let index = (angle * 256.0 + 0.5) as usize;
        let grid = index as f64;
        let residual = (small * 256.0 - grid * large) / (grid * small + large * 256.0);
        angle = residual + f64::from_bits(ATAN_GRID[index - 16]);
        let correction = (residual * residual * residual) * f64::from_bits(0x3fd5_5555_5555_0877);
        angle -= correction;
    } else if angle >= f64::from_bits(0x3f1a_36e2_eb1c_432d) {
        let square = angle * angle;
        let inner =
            f64::from_bits(0x3fc9_9999_9996_43a3) - square * f64::from_bits(0x3fc2_4924_82bd_6be1);
        let coefficient = f64::from_bits(0x3fd5_5555_5555_5538) - inner * square;
        let cube = square * angle;
        angle -= coefficient * cube;
    }
    if swapped {
        angle = HALF_PI - angle;
    }
    if negative_x {
        angle = DOUBLE_PI - angle;
    }
    if negative_y {
        angle = -angle;
    }
    Ok(angle as f32)
}

/// B411A48: single-argument arctangent, radians; native rational approximation.
pub fn atan(x: f32) -> Result<f32, AngleError> {
    if !x.is_finite() {
        return Err(AngleError::NonFiniteInput);
    }
    let mut value = f64::from(x).abs();
    let magnitude_bits = value.to_bits();
    let base;
    if magnitude_bits < 0x3fdc_0000_0000_0000 {
        base = 0.0;
    } else if magnitude_bits < 0x3fe6_0000_0000_0000 {
        base = f64::from_bits(0x3fdd_ac67_0561_bb4f);
        value = (value * 2.0 - 1.0) / (value + 2.0);
    } else if magnitude_bits < 0x3ff3_0000_0000_0000 {
        base = f64::from_bits(0x3fe9_21fb_5444_2d18);
        value = (value - 1.0) / (value + 1.0);
    } else if magnitude_bits < 0x4003_8000_0000_0000 {
        base = f64::from_bits(0x3fef_730b_d281_f69b);
        value = (value - 1.5) / (value * 1.5 + 1.0);
    } else {
        if value > f64::from_bits(0x43d3_2000_0000_0000) {
            return Ok((HALF_PI as f32).copysign(x));
        }
        base = HALF_PI;
        value = -1.0 / value;
    }
    let square = value * value;
    let cube = square * value;
    let numerator = ((square * f64::from_bits(0x3f73_476a_758d_a22a)
        + f64::from_bits(0x3fc8_9e17_3a81_ee7f))
        * square
        + f64::from_bits(0x3fd2_fa53_1690_7834))
        * cube;
    let denominator = (square * f64::from_bits(0x3fd3_27e3_df2c_f2aa)
        + f64::from_bits(0x3ff1_c587_93da_6ea4))
        * square
        + f64::from_bits(0x3fec_777c_a210_53f0);
    let mut angle = base - (numerator / denominator - value);
    if x.is_sign_negative() {
        angle = -angle;
    }
    Ok(angle as f32)
}

// B415084 finite normalized-operand path, specialized only to the native
// normalize divisor. No host remainder/libc helper, f64 quotient rounding, or
// huge integer quotient: native reduces in 24-bit quotient chunks.
fn remainder_tau(angle: f32) -> f32 {
    let mut remainder = f64::from(angle).abs();
    let mut divisor = f64::from(TAU);
    let exponent = ((remainder.to_bits() >> 52) & 0x7ff) as i32;
    let divisor_exponent = ((divisor.to_bits() >> 52) & 0x7ff) as i32;
    let chunks = (exponent - divisor_exponent) / 24;
    let scale = f64::from_bits(((1023 + 24 * chunks) as u64) << 52);
    divisor *= scale;
    for _ in 0..chunks {
        let quotient = (remainder / divisor) as i32;
        let product = f64::from(quotient) * divisor;
        divisor *= f64::from_bits(0x3e70_0000_0000_0000);
        remainder -= product;
    }
    let quotient = (remainder / divisor) as i32;
    remainder -= f64::from(quotient) * divisor;
    if angle < 0.0 {
        remainder = -remainder;
    }
    remainder as f32
}

/// A75AFC0: fmod only OUTSIDE +/-3pi, followed by at most one +/-tau.
/// Both +/-pi endpoints and an input -0 survive unchanged. A negative exact
/// multiple reduced through fmod produces -0; the direct -tau branch yields +0.
pub fn normalize(mut angle: f32) -> Result<f32, AngleError> {
    if !angle.is_finite() {
        return Err(AngleError::NonFiniteInput);
    }
    if angle > THREE_PI || angle < -THREE_PI {
        angle = remainder_tau(angle);
    }
    if angle > PI {
        angle += -TAU;
    } else if angle < -PI {
        angle += TAU;
    }
    Ok(angle)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Native constant-return branches and B9F7F10 table entries, rounded by
    // CVTSD2SS. These fixtures do not use host atan/atan2 as an oracle.
    #[test]
    fn atan2_signs_zero_quadrants_and_grid() {
        for (y, x, expected) in [
            (0x0000_0000, 0x0000_0000, 0x0000_0000),
            (0x8000_0000, 0x0000_0000, 0x8000_0000),
            (0x0000_0000, 0x8000_0000, 0x4049_0fdb),
            (0x8000_0000, 0x8000_0000, 0xc049_0fdb),
            (0x3f80_0000, 0x0000_0000, 0x3fc9_0fdb),
            (0xbf80_0000, 0x8000_0000, 0xbfc9_0fdb),
            (0x3f80_0000, 0x3f80_0000, 0x3f49_0fdb),
            (0x3f80_0000, 0xbf80_0000, 0x4016_cbe4),
            (0xbf80_0000, 0xbf80_0000, 0xc016_cbe4),
            (0xbf80_0000, 0x3f80_0000, 0xbf49_0fdb),
            (0x3e00_0000, 0x3f80_0000, 0x3dfe_add5),
            (0x3e80_0000, 0x3f80_0000, 0x3e7a_dbb0),
            (0x3f00_0000, 0x3f80_0000, 0x3eed_6338),
            (0x3f40_0000, 0x3f80_0000, 0x3f24_bc7d),
            (0x3f80_0000, 0x4180_0000, 0x3d7f_aade), // polynomial, ratio1/16
            (0x3f80_0000, 0x4040_0000, 0x3ea4_bc7d), // nonzero grid residual
            (0x4040_0000, 0x3f80_0000, 0x3f9f_e0bb), // swapped residual
            (0x3f80_0000, 0x4680_0000, 0x3880_0000), // tiny-ratio return
            (0x3f80_0000, 0x461c_4000, 0x38d1_b717), // ratio0.0001 threshold
        ] {
            assert_eq!(
                atan2(f32::from_bits(y), f32::from_bits(x))
                    .unwrap()
                    .to_bits(),
                expected
            );
        }
    }

    #[test]
    fn atan2_exponent_and_underflow_branches() {
        for (y, x, expected) in [
            (0x4d00_0000, 0x3f80_0000, 0x3fc9_0fdb), // delta27
            (0x3f80_0000, 0xcd00_0000, 0x4049_0fdb), // delta-27, x<0
            (0x3f80_0000, 0x7e80_0000, 0x0080_0000), // delta-126
            (0x3f80_0000, 0x7f00_0000, 0x0040_0000), // delta-127, scaled
            (0x0000_0001, 0x3f80_0000, 0x0000_0001), // delta-149
            (0x0000_0001, 0x4000_0000, 0x0000_0000), // tie to even
            (0x0000_0003, 0x4000_0000, 0x0000_0002), // tie to even
            (0x8000_0001, 0x4080_0000, 0x8000_0000), // delta-151
        ] {
            assert_eq!(
                atan2(f32::from_bits(y), f32::from_bits(x))
                    .unwrap()
                    .to_bits(),
                expected
            );
        }
    }

    // B411A48 branch boundaries / exact reduced origins. Non-origin values
    // are instruction-derived fixtures (report section4), not runtime captures.
    #[test]
    fn atan_reductions_and_signed_results() {
        for (input, expected) in [
            (0x0000_0000, 0x0000_0000),
            (0x0000_0001, 0x0000_0001),
            (0x3ee0_0000, 0x3ed3_2776),
            (0x3f00_0000, 0x3eed_6338),
            (0x3f30_0000, 0x3f1a_2f81),
            (0x3f80_0000, 0x3f49_0fdb),
            (0x3f98_0000, 0x3f5e_f387),
            (0x3fc0_0000, 0x3f7b_985f),
            (0x401c_0000, 0x3f97_3ab9),
            (0x5e99_0000, 0x3fc9_0fdb),
            (0x7f7f_ffff, 0x3fc9_0fdb),
        ] {
            for sign in [0, 0x8000_0000] {
                assert_eq!(
                    atan(f32::from_bits(input ^ sign)).unwrap().to_bits(),
                    expected ^ sign
                );
            }
        }
    }

    #[test]
    fn normalization_endpoints_and_large_finite_chunks() {
        for (input, expected) in [
            (0x0000_0000, 0x0000_0000),
            (0x8000_0000, 0x8000_0000),
            (0x4049_0fdb, 0x4049_0fdb),
            (0xc049_0fdb, 0xc049_0fdb),
            (0x4116_cbe4, 0x4049_0fda),
            (0xc116_cbe4, 0xc049_0fda),
            (0x40c9_0fdb, 0x0000_0000),
            (0xc0c9_0fdb, 0x0000_0000),
            (0x4149_0fdb, 0x0000_0000),
            (0xc149_0fdb, 0x8000_0000),
            (0x7f7f_ffff, 0x3fdd_b0f8),
            (0xff7f_ffff, 0xbfdd_b0f8),
        ] {
            assert_eq!(
                normalize(f32::from_bits(input)).unwrap().to_bits(),
                expected
            );
        }
    }

    #[test]
    fn nonfinite_values_are_outside_the_pose_domain() {
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(atan(value), Err(AngleError::NonFiniteInput));
            assert_eq!(atan2(value, 1.0), Err(AngleError::NonFiniteInput));
            assert_eq!(atan2(1.0, value), Err(AngleError::NonFiniteInput));
            assert_eq!(normalize(value), Err(AngleError::NonFiniteInput));
        }
    }
}
