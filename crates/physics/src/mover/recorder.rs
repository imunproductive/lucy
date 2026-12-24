//! `STU_CF950CB5`'s movement recorder (BA2160 / BA4A00 / BA0880 /
//! BA09E0). Its clock is the movement record's time, not the script clock.
use std::collections::VecDeque;

use lucy_wire::entity::Movement;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recording {
    pub seconds: f32,
    pub rate: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub time: f64,
    pub movement: Movement,
}

pub struct Recorder {
    samples: VecDeque<Sample>,
    capacity: usize,
    rate: f32,
    next: f64,
    newest_frame: Option<u32>,
}

impl Recorder {
    /// BA2160 uses trunc(seconds * rate) + 1; it does not round the
    /// duration to command frames or keep an invented 256-frame window.
    pub fn new(config: Recording) -> Self {
        let capacity = Self::capacity(config);
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
            rate: config.rate,
            next: 0.0,
            newest_frame: None,
        }
    }

    fn capacity(config: Recording) -> usize {
        ((config.seconds * config.rate) as i32)
            .saturating_add(1)
            .max(1) as usize
    }

    /// The state begins again: BA2160 empties the ring only when its size
    /// changes, and samples again from the movement's present time on.
    pub fn restart(&mut self, config: Recording) {
        if self.capacity != Self::capacity(config) {
            *self = Self::new(config);
            return;
        }
        self.rate = config.rate;
        self.next = 0.0;
        self.newest_frame = None;
    }

    /// BA4A00 appends at most once per update. A delayed update does not
    /// invent the samples missed between the last movement time and now.
    /// `frame_seconds` is the world's command quantum (BC26B30 / 1e6).
    pub fn record(&mut self, movement: Movement, frame_seconds: f64) {
        let Some(frame) = movement.frame else { return };
        if self.newest_frame.is_some_and(|last| frame <= last) {
            return;
        }
        self.newest_frame = Some(frame);
        let time = f64::from(frame) * frame_seconds;
        if self.next == 0.0 {
            self.next = time;
        }
        // BA4A00 resets on movement flag 0x2000 before sampling.
        if movement.flags & 0x2000 != 0 {
            self.samples.clear();
            self.next = time;
            return;
        }
        if time < self.next {
            return;
        }
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample { time, movement });
        self.next += (1.0 / f64::from(self.rate)).max(0.01);
    }

    pub fn samples(&self) -> &VecDeque<Sample> {
        &self.samples
    }

    /// BA0880 chooses a *sample index*, rounded half up after converting
    /// the lookback to samples. It does not choose now - lookback seconds.
    pub fn cursor(&self, seconds: f32) -> Option<usize> {
        let newest = self.samples.len().checked_sub(1)?;
        let offset = (newest as f32 - (self.rate * seconds).max(0.0) + 0.5).floor();
        Some((offset.max(0.0) as usize).min(newest))
    }

    /// BA09E0 requires two actual samples. Its interpolation factor is
    /// narrowed to f32 only after the double-precision time division.
    pub fn bracket(&self, time: f64) -> Option<(Sample, Sample, f32)> {
        bracket(self.samples.as_slices(), time)
    }

    /// BA0E60 walks distance backwards, ignoring edges across a movement
    /// discontinuity. Eased Recall progress is a fraction of this distance,
    /// not a fraction of the number of recorded command frames.
    fn distance(&self, from: f64, through: f64) -> f32 {
        let mut distance = 0.0;
        for i in 1..self.samples.len() {
            let (a, b) = (self.samples[i - 1], self.samples[i]);
            if b.time <= through
                || a.time >= from
                || a.movement.discontinuity != b.movement.discontinuity
            {
                continue;
            }
            let lo = through.max(a.time);
            let hi = from.min(b.time);
            let part = ((hi - lo) / (b.time - a.time)) as f32;
            distance += length(a.movement.position, b.movement.position) * part;
        }
        distance
    }

    fn time_back(&self, from: f64, mut distance: f32, through: f64) -> f64 {
        if distance <= f32::EPSILON {
            return from;
        }
        for i in (1..self.samples.len()).rev() {
            let (a, b) = (self.samples[i - 1], self.samples[i]);
            if a.time >= from
                || b.time <= through
                || a.movement.discontinuity != b.movement.discontinuity
            {
                continue;
            }
            let lo = through.max(a.time);
            let hi = from.min(b.time);
            let span = length(a.movement.position, b.movement.position);
            let covered = span * ((hi - lo) / (b.time - a.time)) as f32;
            if covered >= distance {
                return hi - (hi - lo) * f64::from(distance / covered);
            }
            distance -= covered;
        }
        through
    }

    fn position(&self, time: f64) -> Option<[f32; 3]> {
        let (a, b, part) = self.bracket(time)?;
        Some(std::array::from_fn(|axis| {
            let a = a.movement.position[axis] as f32;
            a + (b.movement.position[axis] as f32 - a) * part
        }))
    }

    /// B9D810 re-evaluates the authored lookback at end, for both natural
    /// completion and abort. Selecting the oldest sample clears the ring.
    pub fn rewind_end(&mut self, seconds: f32) {
        let Some(index) = self.cursor(seconds) else {
            return;
        };
        if index == 0 || seconds < f32::EPSILON {
            self.samples.clear();
        } else {
            self.samples.truncate(index + 1);
        }
    }
}

fn length(a: [f64; 3], b: [f64; 3]) -> f32 {
    crate::contact::math::native_length_sqrt(std::array::from_fn(|axis| {
        b[axis] as f32 - a[axis] as f32
    }))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RewindConfig {
    pub seconds: f32,
    pub duration: f32,
    pub blend_in: f32,
    pub blend_out: f32,
    pub smoothing: f32,
    pub curve: u8,
}

#[cfg_attr(test, derive(Clone))]
pub(super) struct Playback {
    target_time: f64,
    target_position: [f32; 3],
    initial_position: [f32; 3],
    initial_facing: [f32; 2],
    target_facing: [f32; 2],
    start_time: f64,
    cursor_time: f64,
    distance: f32,
    previous: f32,
    config: RewindConfig,
}

impl Playback {
    pub fn begin(
        recorder: &Recorder,
        initial: &Movement,
        config: RewindConfig,
        quantum: f64,
    ) -> Option<Self> {
        let index = recorder.cursor(config.seconds)?;
        let target = &recorder.samples[index];
        let start_time = f64::from(initial.frame?) * quantum;
        recorder.bracket(start_time)?;
        let radians = std::f32::consts::TAU / 65536.0;
        let initial_facing = [initial.yaw as f32 * radians, initial.pitch as f32 * radians];
        // 809AF0 unwraps every retained yaw on the backward path, not just
        // its endpoints. A 270-degree turn must rewind 270, not take a
        // guessed 90-degree shortcut.
        let unwrap = |angle: f32, previous: f32| {
            if angle + std::f32::consts::PI < previous {
                angle + std::f32::consts::TAU
            } else if angle - std::f32::consts::PI > previous {
                angle - std::f32::consts::TAU
            } else {
                angle
            }
        };
        let mut yaw = initial_facing[0];
        for sample in recorder.samples.iter().skip(index + 1).rev() {
            yaw = unwrap(sample.movement.yaw as f32 * radians, yaw);
        }
        let target_facing = [
            unwrap(target.movement.yaw as f32 * radians, yaw),
            target.movement.pitch as f32 * radians,
        ];
        Some(Self {
            target_time: target.time,
            target_position: target.movement.position.map(|axis| axis as f32),
            initial_position: initial.position.map(|axis| axis as f32),
            initial_facing,
            target_facing,
            start_time,
            cursor_time: start_time,
            distance: recorder.distance(start_time, target.time),
            previous: 0.0,
            config,
        })
    }

    /// 7FE5D6–7FE943: ease, convert distance progress to a recorder time,
    /// interpolate the two real samples, then apply authored endpoint blends.
    pub fn pose(&mut self, recorder: &Recorder, elapsed_ms: u64) -> Option<([f64; 3], i32, i32)> {
        let duration_ms = (self.config.duration * 1000.0).round();
        if duration_ms <= 0.0 {
            return None;
        }
        let progress = ease(
            (elapsed_ms as f64 * (1.0 / f64::from(duration_ms))) as f32,
            self.config.curve,
        );
        let mut previous = self.previous;
        let mut current = progress;
        let span = self.start_time - self.target_time;
        if span >= f64::from(f32::EPSILON) {
            previous = ((self.start_time
                - recorder.time_back(self.start_time, previous * self.distance, self.target_time))
                / span) as f32;
            current = ((self.start_time
                - recorder.time_back(self.start_time, current * self.distance, self.target_time))
                / span) as f32;
        }
        self.previous = progress;
        let remaining = 1.0 - previous;
        if remaining < f32::EPSILON {
            return None;
        }
        let part = (current - previous) / remaining;
        self.cursor_time -= (self.cursor_time - self.target_time) * f64::from(part);
        let mut position = recorder.position(self.cursor_time)?;
        if self.config.smoothing > f32::EPSILON {
            let left = recorder.position(self.cursor_time - f64::from(self.config.smoothing))?;
            let right = recorder.position(self.cursor_time + f64::from(self.config.smoothing))?;
            position = std::array::from_fn(|axis| {
                (left[axis] * 0.25 + right[axis] * 0.25) + position[axis] * 0.5
            });
        }
        let inverse_duration = 1.0 / self.config.duration;
        let start = self.config.blend_in * inverse_duration;
        if current + f32::EPSILON < start {
            let weight = current / start;
            position = std::array::from_fn(|axis| {
                position[axis] * weight + self.initial_position[axis] * (1.0 - weight)
            });
        }
        let end = (self.config.duration - self.config.blend_out) * inverse_duration;
        if current - f32::EPSILON > end {
            let weight = (current - end) / (self.config.blend_out * inverse_duration);
            position = std::array::from_fn(|axis| {
                position[axis] * (1.0 - weight) + self.target_position[axis] * weight
            });
        }
        let angles: [i32; 2] = std::array::from_fn(|axis| {
            let angle = self.initial_facing[axis]
                + (self.target_facing[axis] - self.initial_facing[axis]) * progress;
            super::kinematics::units(angle)
        });
        // Quaternion publication canonicalizes yaw; its wire turn is signed16.
        Some((
            position.map(f64::from),
            i32::from(angles[0] as i16),
            angles[1],
        ))
    }
}

/// 80B1D0. The authored Recall curve is 3 (sine easing), not a linear
/// rewind and not an overshooting cubic.
pub fn ease(progress: f32, curve: u8) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    match curve {
        1 => p * p,
        2 => 1.0 - (1.0 - p) * (1.0 - p),
        3 => ((f64::from((p - 0.5) * std::f32::consts::PI).sin() + 1.0) * 0.5) as f32,
        _ => p,
    }
}

fn bracket((left, right): (&[Sample], &[Sample]), time: f64) -> Option<(Sample, Sample, f32)> {
    let len = left.len() + right.len();
    if len < 2 {
        return None;
    }
    let at = |i: usize| {
        if i < left.len() {
            left[i]
        } else {
            right[i - left.len()]
        }
    };
    let mut lo = 0;
    let mut hi = len - 1;
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if time > at(mid).time {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (from, to) = (at(lo), at(lo + 1));
    let fraction = if time < from.time || from.time + f64::from(f32::EPSILON) > to.time {
        0.0
    } else if time > to.time {
        1.0
    } else {
        ((time - from.time) / (to.time - from.time)) as f32
    };
    Some((from, to, fraction))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(frame: u32) -> Movement {
        Movement {
            frame: Some(frame),
            position: [f64::from(frame), 0.0, 0.0],
            ..Movement::default()
        }
    }

    #[test]
    fn recorder_uses_movement_time_rate_and_authored_capacity() {
        let mut recorder = Recorder::new(Recording {
            seconds: 10.0,
            rate: 10.0,
        });
        for frame in 1..=1000 {
            recorder.record(pose(frame), 0.016);
        }
        assert_eq!(recorder.samples.len(), 101);
        assert_eq!(recorder.capacity, 101);
        let last = recorder.samples.back().unwrap().movement.frame.unwrap();
        recorder.record(pose(last), 0.016);
        recorder.record(pose(last - 1), 0.016);
        assert_eq!(recorder.samples.back().unwrap().movement.frame, Some(last));
        assert_eq!(recorder.cursor(3.0), Some(70));
    }

    /// Recall ends the recorder's state as it begins and starts it again
    /// 0.9 s later.
    #[test]
    fn a_recorder_begun_again_keeps_its_samples_unless_its_size_changes() {
        let config = Recording {
            seconds: 10.0,
            rate: 10.0,
        };
        let mut recorder = Recorder::new(config);
        // Samples at 0.016, 0.128 (0.116 passed) and 0.224 s (0.216).
        for frame in 1..=15 {
            recorder.record(pose(frame), 0.016);
        }
        let frames = |recorder: &Recorder| -> Vec<u32> {
            let samples = recorder.samples.iter();
            samples
                .map(|sample| sample.movement.frame.unwrap())
                .collect()
        };
        assert_eq!(frames(&recorder), [1, 8, 14]);
        recorder.restart(config);
        recorder.record(pose(71), 0.016);
        assert_eq!(frames(&recorder), [1, 8, 14, 71]);
        recorder.restart(Recording {
            seconds: 5.0,
            ..config
        });
        assert_eq!(recorder.capacity, 51);
        assert!(recorder.samples.is_empty());
    }

    #[test]
    fn recorder_needs_two_samples_and_never_synthesizes_missing_frames() {
        let mut recorder = Recorder::new(Recording {
            seconds: 10.0,
            rate: 10.0,
        });
        recorder.record(pose(1), 0.016);
        assert!(recorder.bracket(0.016).is_none());
        recorder.record(pose(100), 0.016);
        assert_eq!(recorder.samples.len(), 2);
        let (from, to, part) = recorder.bracket(0.808).unwrap();
        assert_eq!(
            (from.movement.frame, to.movement.frame),
            (Some(1), Some(100))
        );
        assert_eq!(part, 0.5);
    }

    #[test]
    fn recorder_reset_is_the_native_record_flag_not_a_rewind_payload() {
        let mut recorder = Recorder::new(Recording {
            seconds: 10.0,
            rate: 10.0,
        });
        recorder.record(pose(1), 0.016);
        recorder.record(
            Movement {
                flags: 0x2000,
                ..pose(8)
            },
            0.016,
        );
        assert!(recorder.samples.is_empty());
        recorder.record(pose(9), 0.016);
        assert_eq!(recorder.samples.len(), 1);
    }
    #[test]
    fn native_first_recall_selects_the_populated_sixty_one_sample_ring() {
        // Native capture: 7FD090 event1 has +970=0, skips ABF230,
        // and BA0880 sees [oldest=0,next=61], returning 60 and 30.
        let mut recorder = Recorder::new(Recording {
            seconds: 10.0,
            rate: 10.0,
        });
        recorder.samples.extend((0..61).map(|frame| Sample {
            time: f64::from(frame) * 0.1,
            movement: pose(frame),
        }));
        assert_eq!(recorder.cursor(0.0), Some(60));
        assert_eq!(recorder.cursor(3.0), Some(30));
    }

    #[test]
    fn recall_eases_distance_not_time_or_the_number_of_frames() {
        let mut recorder = Recorder::new(Recording {
            seconds: 10.0,
            rate: 1.0,
        });
        for (frame, x) in [(0, 0.0), (1, 1.0), (2, 9.0)] {
            recorder.samples.push_back(Sample {
                time: f64::from(frame),
                movement: Movement {
                    position: [x, 0.0, 0.0],
                    ..pose(frame)
                },
            });
        }
        let config = RewindConfig {
            seconds: 2.0,
            duration: 1.0,
            blend_in: 0.0,
            blend_out: 0.0,
            smoothing: 0.0,
            curve: 0,
        };
        let initial = recorder.samples[2].movement;
        let mut playback = Playback::begin(&recorder, &initial, config, 1.0).unwrap();
        assert_eq!(
            playback.pose(&recorder, 500).map(|pose| pose.0),
            Some([4.5, 0.0, 0.0])
        );
        // 80B1D0 calls the double sine, then narrows only its final result.
        assert_eq!(
            ease(0.25, 3),
            ((f64::from(-0.25 * std::f32::consts::PI).sin() + 1.0) * 0.5) as f32
        );
    }

    #[test]
    fn recall_unwraps_the_recorded_turn_and_faces_by_wall_time_not_distance_adjusted_time() {
        let mut recorder = Recorder::new(Recording {
            seconds: 10.0,
            rate: 1.0,
        });
        for (frame, yaw, pitch, x) in [
            (0, 0, -1024, 0.0),
            (1, 16384, 0, 1.0),
            (2, -32768, 0, 2.0),
            (3, -16384, 3072, 9.0),
        ] {
            let mut movement = pose(frame);
            movement.position = [x, 0.0, 0.0];
            movement.yaw = yaw;
            movement.pitch = pitch;
            recorder.samples.push_back(Sample {
                time: f64::from(frame),
                movement,
            });
        }
        let config = RewindConfig {
            seconds: 3.0,
            duration: 1.0,
            blend_in: 0.0,
            blend_out: 0.0,
            smoothing: 0.0,
            curve: 0,
        };
        let initial = &recorder.samples[3].movement;
        let mut playback = Playback::begin(&recorder, initial, config, 1.0).unwrap();
        let (position, yaw, pitch) = playback.pose(&recorder, 500).unwrap();
        // native_length_sqrt rounds the seven-unit edge to 0x40df_ffff;
        // the total distance still rounds to 9.0. At half progress,
        // f32(4.5 / edge) is 0x3f24_924a, and dividing by the three-second
        // span narrows current to 0x3e5b_6db8. The f64 cursor is therefore
        // 3 - 3 * f64(current) = 2.3571428060531616. The bracket fraction
        // narrows to 0x3eb6_db6c; f32(2 + f32(7 * fraction)) is 0x408f_ffff,
        // not the algebraically simplified 4.5.
        assert_eq!(position, [f64::from(f32::from_bits(0x408f_ffff)), 0.0, 0.0]);
        // 809AF0 follows 270 degrees backwards; at half wall time that
        // is -225 degrees, canonicalized to +135, not a +45 shortcut.
        // Uneven segment speeds change the position cursor, not facing.
        assert_eq!(yaw, 24576);
        assert_eq!(pitch, 1024);
    }
}
