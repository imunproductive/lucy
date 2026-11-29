//! Native Anim model-row output sampling (AC8970/AC87F0).

use serde::Deserialize;

use crate::expr::Value;

#[path = "anim_events.rs"]
mod events;

#[derive(Debug, Default, Deserialize)]
pub(super) struct Track<T> {
    #[serde(default)]
    times: Vec<f32>,
    #[serde(default)]
    values: Vec<T>,
}

impl<T> Track<T> {
    fn interval(&self, time: f32) -> Option<(usize, usize, f32)> {
        if self.values.is_empty() || self.times.len() != self.values.len() {
            return None;
        }
        let upper = self.times.partition_point(|&key| key <= time);
        let lower = upper.saturating_sub(1);
        if upper == 0 || upper == self.values.len() {
            return Some((lower, lower, 0.0));
        }
        let elapsed = time - self.times[lower];
        let span = self.times[upper] - self.times[lower];
        let weight = if elapsed < 0.000_001_192_092_9 || span < 0.000_001_192_092_9 {
            0.0
        } else {
            elapsed / span
        };
        Some((lower, upper, weight))
    }
}

impl Track<f32> {
    fn sample(&self, time: f32, interpolate: bool) -> f32 {
        let Some((a, b, weight)) = self.interval(time) else {
            return 0.0;
        };
        if interpolate {
            (self.values[b] - self.values[a]) * weight + self.values[a]
        } else {
            self.values[a]
        }
    }
}

impl Track<[f32; 3]> {
    fn sample(&self, time: f32, interpolate: bool) -> [f32; 3] {
        let Some((a, b, weight)) = self.interval(time) else {
            return [0.0; 3];
        };
        if interpolate {
            std::array::from_fn(|i| {
                (self.values[b][i] - self.values[a][i]) * weight + self.values[a][i]
            })
        } else {
            self.values[a]
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct Sample {
    #[serde(default)]
    pub looping: bool,
    #[serde(default)]
    pub has_row: bool,
    #[serde(default)]
    position: Track<[f32; 3]>,
    #[serde(default)]
    velocity: Track<[f32; 3]>,
    #[serde(default)]
    scalar: Track<f32>,
    #[serde(default)]
    step: Track<f32>,
    #[serde(default)]
    named: Option<events::Named>,
}

impl Sample {
    pub(super) fn named(&self, time: f32, identifier: u64) -> Option<Value> {
        self.named
            .as_ref()
            .map_or(Some(Value::Bool(false)), |named| {
                named.sample(time, identifier)
            })
    }
    pub(super) fn output(&self, time: f32, slot: u8) -> Option<Value> {
        let time = if self.looping {
            super::wrap_time(time)
        } else {
            time.clamp(0.0, 1.0)
        };
        match slot {
            0 => Some(Value::Vector(
                self.position.sample(time, true).map(f64::from),
            )),
            1 => Some(Value::Vector(
                self.velocity.sample(time, false).map(f64::from),
            )),
            2 => Some(Value::Float(f64::from(self.scalar.sample(time, true)))),
            3 => Some(Value::Float(f64::from(self.step.sample(time, false)))),
            4 => Some(Value::Bool(self.has_row)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_and_scalars_keep_their_native_interpolation_modes() {
        let sample: Sample = serde_json::from_value(serde_json::json!({
            "has_row": true,
            "position": {"times": [0.0, 0.5, 1.0], "values": [[0,0,0],[2,4,6],[4,8,12]]},
            "velocity": {"times": [0.0, 0.5, 1.0], "values": [[0,0,0],[2,4,6],[4,8,12]]},
            "scalar": {"times": [0.0, 0.5], "values": [0.0, 2.0]},
            "step": {"times": [0.0, 0.5], "values": [0.0, 2.0]}
        }))
        .unwrap();
        assert_eq!(sample.output(0.25, 0), Some(Value::Vector([1.0, 2.0, 3.0])));
        assert_eq!(sample.output(0.25, 1), Some(Value::Vector([0.0; 3])));
        assert_eq!(sample.output(0.5, 1), Some(Value::Vector([2.0, 4.0, 6.0])));
        assert_eq!(sample.output(0.25, 2), Some(Value::Float(1.0)));
        assert_eq!(sample.output(0.25, 3), Some(Value::Float(0.0)));
        assert_eq!(sample.output(0.5, 3), Some(Value::Float(2.0)));
        assert_eq!(sample.output(2.0, 0), Some(Value::Vector([4.0, 8.0, 12.0])));
        let looping = Sample {
            looping: true,
            ..sample
        };
        assert_eq!(
            looping.output(1.25, 0),
            Some(Value::Vector([1.0, 2.0, 3.0]))
        );
        assert_eq!(looping.output(1.0, 1), Some(Value::Vector([0.0; 3])));
    }
}
