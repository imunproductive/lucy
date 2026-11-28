//! Native Anim named outputs: nearest pose frame and packed channel bitmap.
//!
//! See `refs/reports/ComplexEmotesAmmo.md`: E5CCA0/E617F0 choose the pose
//! frames, AC8970 picks the greatest weight (ties later), and BD0850 reads
//! that frame's named-channel bits. No event scheduler is needed: the
//! authored Watch states see these output changes.

use serde::Deserialize;

use crate::wire::Value;

#[derive(Debug, Deserialize)]
pub(super) struct Named {
    keys: Vec<u64>,
    words: Vec<u32>,
    bit_count: u32,
    frames: u8,
    driver: u8,
    clock: bool,
    scale: f32,
    offset: f32,
    wrap: bool,
}

impl Named {
    /// The current named-channel value. Missing bits are false; retention
    /// (`m_271043A5`) is a property of the Anim binding, not this data row.
    /// A model parameter46 input is normalized playback time; other
    /// nonzero drivers must not silently substitute the animation clock.
    pub(super) fn sample(&self, time: f32, identifier: u64) -> Option<Value> {
        let frame = self.frame(time)?;
        let identifier = u32::from(identifier as u16);
        for (channel, &key) in self.keys.iter().enumerate() {
            if key as u32 != identifier {
                continue;
            }
            let bit = frame * self.keys.len() + channel;
            if bit >= self.bit_count as usize
                || self
                    .words
                    .get(bit / 32)
                    .is_none_or(|word| word & (1 << (bit & 31)) == 0)
            {
                continue;
            }
            let value = (key >> 32) as u32;
            return Some(if value == 0 || value as u16 == u16::MAX {
                Value::Bool(true)
            } else if value as u16 == 0 {
                Value::Bool(false)
            } else {
                Value::Asset(0x0D80_0000_0000_0000 | u64::from(value as u16))
            });
        }
        Some(Value::Bool(false))
    }

    fn frame(&self, time: f32) -> Option<usize> {
        if self.frames == 0 {
            return None;
        }
        if self.driver == 0 {
            return Some(usize::from(self.frames >> 1));
        }
        let time = if self.clock {
            time
        } else if self.driver == 255 {
            // E5F3A0 zeroes context+80 in the Anim model query B185B0.
            0.0
        } else {
            return None;
        };
        let time = self.scale * time + self.offset;
        if !time.is_finite() {
            return None;
        }
        let time = if self.wrap { wrap(time) } else { time };
        let last = f32::from(self.frames - 1);
        if last == 0.0 {
            return Some(0);
        }
        let position = (last * time).clamp(0.0, last - 0.000_119_209_29);
        let lower = position as usize;
        let fraction = position - lower as f32;
        Some(lower + usize::from(fraction >= 0.5))
    }
}

/// The leaf's f32 fractional-time operation, including its near-end reset
/// (`E5CCA0`); ordinary `% 1` does not reproduce its `+1` rounding.
fn wrap(time: f32) -> f32 {
    let result = crate::anim_lengths::wrap_time(time);
    if result >= 0.999_880_8 { 0.0 } else { result }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel() -> Named {
        Named {
            keys: vec![0x8814, 0x1234_0000_8815],
            words: vec![0b10_01_00],
            bit_count: 6,
            frames: 3,
            driver: 2,
            clock: true,
            scale: 1.0,
            offset: 0.0,
            wrap: false,
        }
    }

    #[test]
    fn named_outputs_choose_the_nearest_pose_with_later_ties() {
        let row = channel();
        let before = f32::from_bits(0.25_f32.to_bits() - 1);
        assert_eq!(row.sample(before, 0x8814), Some(Value::Bool(false)));
        assert_eq!(row.sample(0.25, 0x8814), Some(Value::Bool(true)));
        assert_eq!(row.sample(0.5, 0x8814), Some(Value::Bool(true)));
        assert_eq!(row.sample(0.75, 0x8814), Some(Value::Bool(false)));
        assert_eq!(
            row.sample(0.75, 0x8815),
            Some(Value::Asset(0x0D80_0000_0000_1234))
        );
        assert_eq!(
            row.sample(1.0, 0x8815),
            Some(Value::Asset(0x0D80_0000_0000_1234))
        );
        assert_eq!(row.sample(1.0, 0x9999), Some(Value::Bool(false)));
        let mut sentinel = channel();
        sentinel.keys[1] = 0xFFFF_0000_8815;
        assert_eq!(sentinel.sample(0.75, 0x8815), Some(Value::Bool(true)));
    }

    #[test]
    fn named_output_bits_are_bounded_and_no_driver_uses_the_middle_pose() {
        let mut row = channel();
        row.bit_count = 3;
        assert_eq!(row.sample(0.75, 0x8815), Some(Value::Bool(false)));
        row.driver = 0;
        assert_eq!(row.sample(1.0, 0x8814), Some(Value::Bool(true)));
        row.driver = 1;
        row.clock = false;
        assert_eq!(row.sample(0.5, 0x8814), None);
        row.driver = 255;
        assert_eq!(row.sample(0.5, 0x8814), Some(Value::Bool(false)));
    }

    #[test]
    fn named_output_time_uses_the_leaf_scale_offset_and_wrap() {
        let mut row = channel();
        row.scale = 2.0;
        row.offset = 0.5;
        row.wrap = true;
        assert_eq!(row.sample(0.0, 0x8814), Some(Value::Bool(true)));
        assert_eq!(row.sample(0.25, 0x8814), Some(Value::Bool(false)));
        assert_eq!(wrap(1.0), 0.0);
        assert_eq!(wrap(-1.0), 0.0);
        assert_eq!(wrap(0.999_9), 0.0);
        assert_eq!(wrap(0.25), 0.25);
        assert_eq!(wrap(-0.25), 0.75);
    }
}
