//! A walk along a path through the air the body's graphs start
//! (`STU_1F5ED928`, Widowmaker's ledge pull `005A` st30): the client's mover
//! behaviour of kind 10 (vtable `0x7FF78B56A568`).
//!
//! The state's begin (`0x7FF789C407D0`) queues the behaviour from the next
//! frame with its block (slot 56 `0x7FF789C39370`): `+32` the body's
//! position, `+48` the point `m_03AD31B9`, `+64` the seconds `m_710CF237`.
//! Its begin (slot 4 `0x7FF789B53DE0`) sets the movement state's flag
//! [`NAV_PATH`], takes a body on the ground off it (`0x7FF789AD0370`, unless
//! flags & 0x80000C) and sets the air ticks to 0; its end (slot 5
//! `0x7FF789B53A40`) clears the flag and the record. The state finishes on
//! the update that sees the walk done (slot 14 `0x7FF789C390C0`: the
//! record's state is 2).
//!
//! Unlike kind 1 it skips neither the ground probe, the transitions, the
//! spring nor the velocity mods (slots 8, 9, 10, 13 answer false): only the
//! velocity step (slot 11 `0x7FF789B53130`), each tick:
//!
//! 1. The first tick builds the path (slot 19 `0x7FF789B5EC50`):
//!    [`ledge_path`] from the block's position to its point; with no path
//!    the record's state is 2 and the tick moves as usual. The path set-up
//!    (`0x7FF789B578B0`): state 1, the seconds, 0 walked, the cap = the
//!    path's length over the seconds (100 for 0.004 s or less). The build's
//!    ledge probes (eight rays down from the path's end, whose hit becomes
//!    a last point) run only for a body with component 86
//!    (`STU_15971773`, the AI's); a player's Widowmaker has none (her
//!    client never cast them, `Grapple.md` "DayLedgePull2").
//! 2. A walking tick (`0x7FF789B53FD0`) adds the tick's seconds to the
//!    walked ones and takes the point that far along the path in proportion
//!    (the last point at the end; a path of one point is done at once); the
//!    state is 2 once the walk is done. The velocity is the way from the
//!    feet to that point over the tick, held to the cap; on the last tick
//!    to a quarter of it unless she pushes forward (the step's `+132`: the
//!    tick's forward throttle after mods 17 and 18, which the velocity step
//!    `0x7FF789B49FA0` and `0x7FF789B43960` put there; the session's done
//!    tick without input moved at 3.1855 m/s, a quarter of 12.742).
//! 3. A tick of a done walk keeps the velocity as it is.
//!
//! Every value is float32 in the client's order of operations, including
//! the hardware rsqrt estimate followed by the native Newton step.
//!
//! The block's position is the feet (her client's `+32` at the build was
//! her server's feet, `Grapple.md` "DayLedgePull2"). Assumptions: an AI
//! player's Widowmaker body has no component 86 either (the AI's
//! components are on the AI entity that possesses it); no platform under
//! the body (the velocity is set in world space).

use lucy_wire::entity::{NAV_PATH, NAV_PATH_POINTS, NavPathRecord};

use crate::{
    ai_cells::{AiCells, ledge_path},
    mover::MoveEnd,
};

type Vec3 = [f32; 3];

/// What a `STU_1F5ED928` state hands the mover (the behaviour's block).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathWalk {
    /// `m_03AD31B9`: where the walk goes, world coordinates.
    pub point: [f64; 3],
    /// `m_710CF237`: the seconds the walk takes.
    pub seconds: f64,
}

/// The single NAV_PATH buffer at mover +0xE50, shared by kinds 2 and 10.
/// Keep the native vector here: the wire record is a bounded projection,
/// not storage for the running path.
#[derive(Clone, Debug, Default)]
pub(super) struct Prediction {
    pub(super) state: u8,
    pub(super) ledge: Vec3,
    pub(super) yaw: i16,
    pub(super) heading: f32,
    pub(super) seconds: f32,
    pub(super) elapsed: f32,
    pub(super) cap: f32,
    pub(super) points: Vec<Vec3>,
}

impl Prediction {
    /// B76150 resets the record while retaining its vector allocation.
    pub(super) fn clear(&mut self) {
        self.state = 0;
        self.ledge = [0.0; 3];
        self.yaw = 0;
        self.heading = 0.0;
        self.seconds = 0.0;
        self.elapsed = 0.0;
        self.cap = 0.0;
        self.points.clear();
    }

    pub(super) fn record(&self) -> NavPathRecord {
        let mut record = NavPathRecord {
            state: self.state,
            ledge: self.ledge,
            yaw: self.yaw,
            heading: self.heading,
            seconds: self.seconds,
            elapsed: self.elapsed,
            cap: self.cap,
            ..NavPathRecord::default()
        };
        let count = self.points.len().min(NAV_PATH_POINTS);
        record.points[..count].copy_from_slice(&self.points[..count]);
        record.count = count as u8;
        record
    }

    /// Kind 2 supplies a searched path and a speed instead of a duration.
    pub(super) fn set_points(&mut self, points: Vec<Vec3>, speed: f32) {
        let seconds = length(&points) / speed;
        self.set_path(points, seconds);
    }

    /// B578B0: install the whole path and reset all common path fields.
    fn set_path(&mut self, points: Vec<Vec3>, seconds: f32) {
        self.clear();
        self.cap = if seconds <= 0.004 {
            100.0
        } else {
            length(&points) / seconds
        };
        self.seconds = seconds;
        self.points = points;
        self.state = 1;
    }
}

/// One row's configuration and completion latch, never a second path buffer.
#[derive(Clone, Debug)]
pub(super) struct Walk {
    from: Vec3,
    to: Vec3,
    seconds: f32,
    reported: bool,
}

/// What a tick of the walk does to the velocity.
pub(super) enum Velocity {
    /// The tick moves as usual (no path).
    Default,
    /// The tick moves with this velocity (the usual velocity step skipped).
    Set([f64; 3]),
    /// The tick keeps the velocity it has (the walk is done).
    Keep,
}

impl Walk {
    /// The behaviour's block at its begin, `feet` the body's position then.
    pub(super) fn start(params: PathWalk, feet: [f64; 3]) -> Self {
        Self {
            from: feet.map(|axis| axis as f32),
            to: params.point.map(|axis| axis as f32),
            seconds: params.seconds as f32,
            reported: false,
        }
    }

    /// Kind 2 shares B53130/B578B0 with kind10 after its own path search.
    pub(super) fn from_points(
        points: Vec<Vec3>,
        speed: f32,
        prediction: &mut Prediction,
    ) -> Self {
        let seconds = length(&points) / speed;
        let walk = Self {
            from: points[0],
            to: *points.last().expect("nonempty native path"),
            seconds,
            reported: false,
        };
        prediction.set_path(points, seconds);
        walk
    }

    /// The movement state's record of the walk (flag [`NAV_PATH`]).
    pub(super) fn record(&self, prediction: &Prediction) -> NavPathRecord {
        prediction.record()
    }

    pub(super) fn flag(&self) -> u32 {
        NAV_PATH
    }

    /// The end once the record's state is 2, reported once.
    pub(super) fn take_end(&mut self, prediction: &Prediction) -> Option<MoveEnd> {
        (prediction.state == 2 && !self.reported).then(|| {
            self.reported = true;
            MoveEnd::Arrived
        })
    }

    /// Slot 11 `0x7FF789B53130` for one tick; `cells` the map's AI cells
    /// the path build searches, `forward` the tick's forward throttle.
    pub(super) fn step(
        &mut self,
        prediction: &mut Prediction,
        cells: Option<&AiCells>,
        feet: [f64; 3],
        forward: f64,
        dt: f64,
    ) -> Velocity {
        if prediction.state != 1 {
            if prediction.state == 2 {
                return Velocity::Keep;
            }
            if !self.build(prediction, cells) {
                prediction.state = 2;
                return Velocity::Default;
            }
        }
        step_path(prediction, feet, forward, dt)
    }

    /// `0x7FF789B5EC50`: the path and the set-up (`0x7FF789B578B0`). False
    /// when there is no path.
    fn build(&self, prediction: &mut Prediction, cells: Option<&AiCells>) -> bool {
        let Some(cells) = cells else {
            return false;
        };
        let Ok(points) = ledge_path(cells, self.from, self.to).path else {
            return false;
        };
        prediction.set_path(points, self.seconds);
        true
    }

    /// `0x7FF789B53FD0`: the point the walk has reached after this tick and
    /// whether it is done.
    fn walk(prediction: &mut Prediction, dt: f32) -> (Vec3, bool) {
        if prediction.points.len() == 1 {
            return (prediction.points[0], true);
        }
        prediction.elapsed += dt;
        let share = (prediction.elapsed / prediction.seconds).clamp(0.0, 1.0);
        let mut along = length(&prediction.points) * share;
        let done = share >= 1.0;
        let last = prediction.points.len() - 1;
        let mut end = 1;
        for pair in prediction.points.windows(2) {
            let piece = segment(pair[0], pair[1]);
            if piece >= along {
                break;
            }
            end += 1;
            along -= piece;
        }
        let end = end.min(last);
        let from = prediction.points[end - 1];
        if done {
            return (prediction.points[end], true);
        }
        let way: Vec3 = std::array::from_fn(|axis| prediction.points[end][axis] - from[axis]);
        let squared = (way[1] * way[1] + way[0] * way[0]) + way[2] * way[2];
        let r = estimate(squared);
        let factor = (3.0 - (r * r) * squared) * (r * 0.5);
        (
            std::array::from_fn(|axis| (factor * way[axis]) * along + from[axis]),
            false,
        )
    }
}

/// B53130's common velocity hook after the row's path acquisition.
/// Kind 2 can consume a path installed by another row without a Walk object.
pub(super) fn step_path(
    prediction: &mut Prediction,
    feet: [f64; 3],
    forward: f64,
    dt: f64,
) -> Velocity {
    if prediction.state == 2 {
        return Velocity::Keep;
    }
    if prediction.state != 1 {
        return Velocity::Default;
    }
    let dt = dt as f32;
    let (target, done) = Walk::walk(prediction, dt);
    prediction.state = if done { 2 } else { 1 };
    let feet = feet.map(|axis| axis as f32);
    let way: Vec3 = std::array::from_fn(|axis| (target[axis] - feet[axis]) / dt);
    let mut cap = prediction.cap;
    if done && forward as f32 <= 0.0 {
        cap *= 0.25;
    }
    let squared = (way[1] * way[1] + way[0] * way[0]) + way[2] * way[2];
    let velocity = if squared > cap * cap {
        let r = estimate(squared);
        let factor = (3.0 - (r * r) * squared) * (r * 0.5);
        way.map(|axis| (factor * axis) * cap)
    } else {
        way
    };
    Velocity::Set(velocity.map(f64::from))
}

const TINY_SQUARED: f32 = 1.175_494_4e-36;

/// The hardware rsqrtss estimate, shared with the native wall/ledge moves.
fn estimate(value: f32) -> f32 {
    lucy_simd::reciprocal_sqrt_estimate(value)
}

/// A piece's length as `0x7FF789B53FD0` and `0x7FF789B541E0` take it.
fn segment(from: Vec3, to: Vec3) -> f32 {
    let way: Vec3 = std::array::from_fn(|axis| to[axis] - from[axis]);
    let squared = (way[1] * way[1] + way[0] * way[0]) + way[2] * way[2];
    if squared > TINY_SQUARED {
        let r = estimate(squared);
        squared * ((3.0 - squared * (r * r)) * (r * 0.5))
    } else {
        0.0
    }
}

/// `0x7FF789B541E0`: the path's length.
fn length(points: &[Vec3]) -> f32 {
    points
        .windows(2)
        .fold(0.0, |total, pair| total + segment(pair[0], pair[1]))
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn duplicate_rows_walk_one_buffer_with_row_local_parameters_and_callbacks() {
        let mut prediction = Prediction::default();
        let mut first = Walk::from_points(
            vec![[0.0; 3], [8.0, 0.0, 0.0]], 8.0, &mut prediction,
        );
        let seconds = prediction.seconds;
        let mut second = Walk::start(
            PathWalk { point: [-100.0; 3], seconds: 100.0 }, [30.0; 3],
        );
        prediction.ledge = [1.0, 2.0, 3.0];
        prediction.yaw = -123;
        prediction.heading = 0.5;
        let allocation = prediction.points.as_ptr();
        // B53130 uses the common state==1 path without either row rebuilding.
        assert!(matches!(
            first.step(&mut prediction, None, [0.0; 3], 1.0, 0.125),
            Velocity::Set(_),
        ));
        // A kind2 row needs no row-local Walk to consume the same buffer.
        assert!(matches!(
            step_path(&mut prediction, [0.0; 3], 1.0, 0.125),
            Velocity::Set(_),
        ));
        assert_eq!(prediction.elapsed, 0.25);
        assert_eq!(prediction.seconds, seconds);
        assert_eq!(prediction.cap, 8.0);
        assert_eq!(prediction.points.as_ptr(), allocation);
        assert_eq!(prediction.ledge, [1.0, 2.0, 3.0]);
        assert_eq!(prediction.yaw, -123);
        assert_eq!(prediction.heading, 0.5);
        assert_eq!(second.from, [30.0; 3]);
        assert_eq!(second.to, [-100.0; 3]);
        assert_eq!(second.seconds, 100.0);
        assert!(first.take_end(&prediction).is_none());
        second.step(&mut prediction, None, [0.0; 3], 1.0, 0.75);
        assert_eq!(prediction.elapsed, 1.0);
        assert_eq!(prediction.state, 2);
        assert!(matches!(
            first.step(&mut prediction, None, [0.0; 3], 0.0, 0.125),
            Velocity::Keep,
        ));
        for walk in [&mut first, &mut second] {
            assert_eq!(walk.take_end(&prediction), Some(MoveEnd::Arrived));
            assert_eq!(walk.take_end(&prediction), None);
        }
        // B53A40 -> B76150 clears the shared record, retaining its capacity.
        let capacity = prediction.points.capacity();
        prediction.clear();
        assert_eq!(prediction.record(), NavPathRecord::default());
        assert_eq!(prediction.points.as_ptr(), allocation);
        assert_eq!(prediction.points.capacity(), capacity);
    }

    #[test]
    fn duplicate_rows_share_failed_build_and_keep_the_entire_native_path() {
        let mut prediction = Prediction::default();
        let params = PathWalk { point: [1.0; 3], seconds: 1.0 };
        let mut first = Walk::start(params, [0.0; 3]);
        let mut second = Walk::start(params, [0.0; 3]);
        assert!(matches!(
            first.step(&mut prediction, None, [0.0; 3], 0.0, 0.125),
            Velocity::Default,
        ));
        assert_eq!(prediction.state, 2);
        assert!(matches!(
            second.step(&mut prediction, None, [0.0; 3], 0.0, 0.125),
            Velocity::Keep,
        ));
        assert_eq!(first.take_end(&prediction), Some(MoveEnd::Arrived));
        assert_eq!(second.take_end(&prediction), Some(MoveEnd::Arrived));

        // NAV_PATH_POINTS limits publication only, not the shared native vector.
        let points: Vec<_> = (0..=NAV_PATH_POINTS + 1)
            .map(|point| [point as f32, 0.0, 0.0])
            .collect();
        let mut walk = Walk::from_points(points, 1.0, &mut prediction);
        assert_eq!(prediction.points.len(), NAV_PATH_POINTS + 2);
        assert_eq!(prediction.record().count as usize, NAV_PATH_POINTS);
        let seconds = prediction.seconds;
        assert!(matches!(
            walk.step(&mut prediction, None, [0.0; 3], 1.0, f64::from(seconds)),
            Velocity::Set(_),
        ));
        assert_eq!(prediction.state, 2);
        assert_eq!(prediction.elapsed, seconds);
        assert_eq!(prediction.points.last(), Some(&[(NAV_PATH_POINTS + 1) as f32, 0.0, 0.0]));
    }
}
