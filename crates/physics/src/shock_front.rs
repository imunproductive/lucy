//! The front of a timed statescript shockwave (`STUStatescriptStateShockwave`
//! with `m_04F3240D`; Reinhardt's Earthshatter `00BE` st0): how the wave
//! spreads over the ground, and which bodies stand in it.
//!
//! Client (image base 0x7FF788F10000), in float32 and in its operation
//! order. The state keeps a list of segments of the wave (state `+712`,
//! 232-byte records), in the order of their angles. Its begin
//! `0x7FF789BA2510` seeds two ([`Front::new`]); the frame step
//! `0x7FF789BC02B0` ([`Front::step`]) walks them:
//!
//! 1. A segment wider than 2 m at the wave's reach is split in the middle
//!    (`0x7FF789BBAEB0`).
//! 2. The front is no arc: at the reach it is the two chords between the
//!    wave's left edge, its middle and its right edge. The segment is the
//!    line between the points where its edge rays cross them.
//! 3. The wall: that line is swept (radius 0.01) from where its middle was a
//!    step ago to where it is. Blocked, it tries again raised by `climb`
//!    less the front's height, straight up first, then up and a step back;
//!    a barrier (target tag `003A`) allows no raise, a payload (`02A0`) one
//!    over its top, then one of 6 m. Still blocked, the width the surface
//!    takes is cut out of the segment, and what is left on both sides is
//!    tried again in the same step.
//! 4. The ground: the triangle between the line and its middle a step ago is
//!    swept down, and each end of a segment that can still be split. No
//!    ground at all ends the segment. An end more than 0.5 m over or under
//!    the middle, or over nothing, splits it there. The front runs 0.5 m
//!    over its ground.
//! 5. The low and the high mark go a fifth of the way toward the lowest and
//!    the highest of those grounds.
//!
//! Then segments whose marks left the reference height by more than `climb`
//! up or `drop` down end, neighbours within 0.4 m of height are joined, and
//! the reference height follows the marks by at most a step.
//!
//! [`Front::covers`] is the victim test `0x7FF789BB5090`.
//!
//! Left out, because nothing in this build changes them: record `+48`, a
//! hold on the reference height that is set only when a height differs from
//! its own copy made just before (`0x7FF789BC2EFA`); `+57`, never set; and
//! `+52` and `+58`, never read.

use crate::contact::math::{TINY, Vec3, add, dot, native_rsqrt_three, scale, sub};

/// The front's height over its ground (`0x7FF78BC28168`).
pub const LIFT: f32 = 0.5;
/// The radius of every sweep of the front.
pub const RADIUS: f32 = 0.01;
/// The widest half-angle of a wave: 32.5 degrees (`0x7FF78B56F93C`).
const WIDEST: f32 = 0.567_232;
/// A segment wider than this (m) is split.
const WIDTH: f32 = 2.0;
/// Shorter arcs than this (m) are none (`0x7FF78B50B054`).
const NO_ARC: f32 = 1.192_092_9e-5;
/// The least piece of a cut segment: half a degree (`0x7FF78B51FE50`).
const LEAST_PIECE: f32 = 0.008_726_646;
/// The least width of a segment: 0.05 m, or 1.5 degrees of the reach.
const LEAST_WIDTH: f32 = 0.05;
const LEAST_ANGLE: f32 = 0.026_179_94;
/// Ground steeper than this (70 degrees) carries no smallest segment.
const STEEP: f32 = 0.342;
/// Heights further apart than this (m) are of different grounds.
const STEP: f32 = 0.5;
/// Heights nearer than this (m) join neighbours.
const LEVEL: f32 = 0.4;
/// How far apart neighbours' angles may be, in their half widths.
const TOUCHING: f32 = 1.01;
/// How far past the reach an edge ray looks for the chord it crosses.
const PAST: f32 = 1.1;

/// A wave as its node evaluates now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wave {
    /// `m_05BE62DD`.
    pub centre: Vec3,
    /// `m_A30B383E`, the full angle in degrees.
    pub angle: f32,
    /// How far the front runs in a step (m): a frame of `m_speed`.
    pub stride: f32,
    /// The highest climb (`m_E81B2985`).
    pub climb: f32,
    /// The deepest drop (`m_FF3B7DF2`).
    pub drop: f32,
}

/// A sweep of the front: the hull of `points`, each from the moving point
/// (that point alone when there are none), with [`RADIUS`].
#[derive(Clone, Copy, Debug)]
pub struct FrontCast<'a> {
    pub start: Vec3,
    pub end: Vec3,
    pub points: &'a [Vec3],
    /// Entities it passes.
    pub ignore: &'a [u32],
}

/// What an entity is to the front, by its target tags.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Obstacle {
    /// Target tag `02A0`: the payloads.
    pub payload: bool,
    /// Target tag `003A`: the barriers.
    pub barrier: bool,
    /// The top of its physics shapes; none when it has none.
    pub top: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrontHit {
    pub point: Vec3,
    pub normal: Vec3,
    pub fraction: f32,
    /// The entity it met; 0 for the map.
    pub entity: u32,
    pub obstacle: Obstacle,
}

/// The world the front runs through.
pub trait FrontScene {
    type Error;
    fn cast(&mut self, cast: &FrontCast<'_>) -> Result<Option<FrontHit>, Self::Error>;
}

/// The ground under one end of a segment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ground {
    height: f32,
    payload: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct End {
    ground: Option<Ground>,
    /// Whether it was looked for in this step.
    known: bool,
}

/// A segment of the front.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    /// The middle's angle about the centre, in radians: `[sin, 0, cos]`.
    pub angle: f32,
    /// Half its width, in radians.
    pub half: f32,
    /// Its height.
    pub height: f32,
    /// The height the next step starts from: this one, or what it was
    /// before it climbed.
    from: f32,
    low: f32,
    high: f32,
    /// The height the marks were last taken at.
    marked: f32,
    reference: f32,
    /// Whether it runs over a payload.
    pub payload: bool,
    /// Whether its way is clear in this step.
    free: bool,
    /// Whether it was raised in this step, and then whether a step back.
    raised: Option<bool>,
    lower: End,
    upper: End,
}

/// Where the raise of a blocked segment ends, or what stops it.
enum Raise {
    To { place: Vec3, back: bool },
    Blocked(FrontHit),
}

/// The front of one wave.
#[derive(Clone, Debug, PartialEq)]
pub struct Front {
    segments: Vec<Segment>,
    /// The wave's heading in radians.
    yaw: f32,
    /// The steps so far, from 1 (state `+668`).
    steps: u32,
}

impl Front {
    /// The begin: the wave's two halves at its centre. `payload`: its caster
    /// stands on one.
    pub fn new(wave: &Wave, degrees: f32, payload: bool) -> Self {
        let turn = degrees * 0.017_453_292;
        let yaw = turn.sin().atan2(turn.cos());
        let widest = ((wave.angle * 0.5) * 0.017_453_292).min(WIDEST);
        let width = (widest + widest) * 0.5;
        let half = width * 0.5;
        let first = (yaw - widest) + half;
        let height = wave.centre[1] + LIFT;
        let segment = |angle| Segment {
            angle,
            half,
            height,
            from: height,
            low: height,
            high: height,
            marked: height,
            reference: height,
            payload,
            free: false,
            raised: None,
            lower: End::default(),
            upper: End::default(),
        };
        Self {
            segments: vec![segment(first), segment(first + width)],
            yaw,
            steps: 1,
        }
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// The step the wave is at, from 1.
    pub fn steps(&self) -> u32 {
        self.steps
    }

    /// The wave runs on to `reach`.
    pub fn step<S: FrontScene>(
        &mut self,
        wave: &Wave,
        reach: f32,
        scene: &mut S,
    ) -> Result<(), S::Error> {
        let widest = (wave.angle * LEAST_PIECE).min(WIDEST);
        let mut step = Step {
            wave,
            reach,
            behind: (reach - wave.stride).max(0.0),
            yaw: self.yaw,
            edges: [self.yaw - widest, self.yaw + widest],
            corners: [self.yaw - widest, self.yaw, self.yaw + widest]
                .map(|angle| add(scale(heading(angle), reach), wave.centre)),
            ignore: Vec::new(),
            scene,
        };
        let mut at = 0;
        while at < self.segments.len() {
            at = step.advance(&mut self.segments, at)?;
        }
        self.steps += 1;
        let edges = step.edges;
        self.settle(wave, edges);
        Ok(())
    }

    /// Whether a body stands in the front (`0x7FF789BB5090`): its feet at
    /// `feet`, `radius` round, at most `probe` (`m_525E5A40`) over the
    /// ground. `ahead` is the wave's heading; `sight` casts the ray from a
    /// metre over the feet to the front before it.
    pub fn covers<E>(
        &self,
        wave: &Wave,
        ahead: Vec3,
        feet: Vec3,
        radius: f32,
        probe: f32,
        sight: impl FnOnce(Vec3, Vec3) -> Result<Option<FrontHit>, E>,
    ) -> Result<bool, E> {
        let (direction, distance) = flat(sub(feet, wave.centre), ahead);
        let around = radius / distance;
        let angle = angle_of(direction);
        let mut nearest = 1000.0;
        let mut found = None;
        for segment in &self.segments {
            let off = turn(angle, segment.angle).abs();
            let deeper = if segment.payload { 2.0 } else { 0.0 };
            if off < around + segment.half
                && feet[1] >= segment.height - (((deeper + wave.drop) + LIFT) + 1.0)
                && feet[1] <= ((segment.height - LIFT) + probe) + 4.0
                && off < nearest
            {
                nearest = off;
                found = Some(segment.height);
            }
        }
        let Some(height) = found else {
            return Ok(false);
        };
        let mut end = sub(feet, scale(direction, radius));
        end[1] = height;
        let hit = sight(add([0.0, 1.0, 0.0], feet), end)?;
        let over = |ground: f32| feet[1] - ground <= probe;
        Ok(match hit {
            None => over(height - LIFT),
            Some(hit) => hit.obstacle.payload && over(hit.point[1]),
        })
    }

    /// The end of a step (`0x7FF789BC2FF0` on).
    fn settle(&mut self, wave: &Wave, edges: [f32; 2]) {
        let mut band: Option<[f32; 2]> = None;
        let mut at = 0;
        while let Some(&segment) = self.segments.get(at) {
            let above = (segment.low - segment.reference).max(0.0);
            let below = (segment.high - segment.reference).min(0.0);
            if below < -wave.drop - NO_ARC || above > wave.climb + NO_ARC {
                self.segments.remove(at);
                band = None;
                continue;
            }
            let Some(before) = at.checked_sub(1) else {
                at += 1;
                continue;
            };
            let previous = self.segments[before];
            let [lowest, highest] = heights(&segment, &previous);
            let spread = highest - lowest;
            if !touching(&segment, &previous)
                || spread.abs() >= LEVEL
                || band.is_some_and(|[low, high]| !(low..high).contains(&segment.height))
            {
                band = None;
                at += 1;
                continue;
            }
            let mut level = farther(&segment, &previous);
            level.low = previous.low.min(segment.low);
            level.high = previous.high.max(segment.high);
            level.payload = segment.payload || previous.payload;
            band.get_or_insert_with(|| {
                let room = (LEVEL - spread).max(0.0) * 0.5;
                [lowest - room, highest + room]
            });
            let place = |to: &mut Segment| {
                *to = Segment {
                    angle: to.angle,
                    half: to.half,
                    ..level
                };
            };
            if self.same_side(&segment, &previous) {
                let joined = &mut self.segments[before];
                place(joined);
                joined.angle = previous.angle + segment.half;
                joined.half = previous.half + segment.half;
                clip(joined, edges);
                self.segments.remove(at);
            } else {
                place(&mut self.segments[before]);
                place(&mut self.segments[at]);
                at += 1;
            }
        }
        for segment in &mut self.segments {
            segment.free = false;
            segment.raised = None;
            segment.lower = End::default();
            segment.upper = End::default();
            let reference = segment.reference;
            if reference > segment.high {
                segment.reference = (reference - wave.stride).max(segment.high);
            } else if reference < segment.low {
                segment.reference = (reference + wave.stride).min(segment.low);
            }
        }
    }

    fn same_side(&self, a: &Segment, b: &Segment) -> bool {
        turn(self.yaw, a.angle) * turn(self.yaw, b.angle) > 0.0
    }
}

/// A frame's step over the segments.
struct Step<'a, S> {
    wave: &'a Wave,
    reach: f32,
    /// The reach a step ago.
    behind: f32,
    yaw: f32,
    /// The wave's edges, and its three corners at the reach.
    edges: [f32; 2],
    corners: [Vec3; 3],
    /// The payloads the wave met in this step.
    ignore: Vec<u32>,
    scene: &'a mut S,
}

impl<S: FrontScene> Step<'_, S> {
    /// Move the segment at `at` on (or split it); where to go on.
    fn advance(&mut self, segments: &mut Vec<Segment>, at: usize) -> Result<usize, S::Error> {
        let segment = segments[at];
        let Segment { angle, half, .. } = segment;
        let arc = half * self.reach;
        if arc + arc > WIDTH {
            split(segments, at, angle, 0.0);
            return Ok(at);
        }
        let centre = self.wave.centre;
        let edges = [angle - half, angle + half];
        let toward = heading(angle);
        let [lower, upper] = self.crossings(angle, edges);
        let mut middle = scale(add(upper, lower), 0.5);
        let mut way = sub(middle, centre);
        way[1] = 0.0;
        let squared = way[2] * way[2] + way[0] * way[0];
        let mut length = -1.0;
        if squared >= TINY {
            let factor = native_rsqrt_three(squared);
            way = scale(way, factor);
            length = factor * squared;
        }
        let mut before = if self.reach > 0.0 {
            add(scale(way, (self.behind / self.reach) * length), centre)
        } else {
            centre
        };
        let mut height = segment.height;
        middle[1] = height;
        before[1] = height;
        let from = [before[0], segment.from, before[2]];
        // The line from its middle now, and as it was a step ago.
        let flat = |end: Vec3| [end[0] - middle[0], 0.0, end[2] - middle[2]];
        let line = [flat(upper), flat(lower)];
        let short = if self.reach > f32::EPSILON && self.behind > f32::EPSILON {
            let share = self.behind / self.reach;
            line.map(|end| {
                let squared = dot(end, end);
                let factor = native_rsqrt_three(squared);
                scale(scale(end, factor), (factor * squared) * share)
            })
        } else {
            [[0.0, 0.005, 0.0], [0.0, 0.01, 0.0]]
        };

        let mut over_payload = false;
        if !segment.free {
            if let Some(first) = self.cast(from, middle, &line, true)? {
                let mut wall = first;
                let mut free = None;
                over_payload = first.obstacle.payload;
                if !first.obstacle.barrier {
                    let raise = match (over_payload, first.obstacle.top) {
                        (true, Some(top)) => (top - height) + 1.0,
                        (true, None) if segment.payload => 3.0,
                        (true, None) => 4.0,
                        (false, _) => self.wave.climb - LIFT,
                    };
                    let mut payload = over_payload.then_some(first.entity);
                    let to = |raise: f32, back: bool| {
                        let up = if back {
                            [-toward[0], 1.0, -toward[2]]
                        } else {
                            [0.0, 1.0, 0.0]
                        };
                        add(scale(up, raise), before)
                    };
                    let mut again = false;
                    let raised = match segment.raised {
                        Some(back) => Raise::To {
                            place: to(raise, back),
                            back,
                        },
                        None => self.raise(from, &short, |back| to(raise, back), &mut payload)?,
                    };
                    over_payload |= payload.is_some();
                    if let Raise::To { place, back } = raised {
                        segments[at].raised = Some(back);
                        height = place[1];
                        middle[1] = height;
                        match self.cast(place, middle, &line, true)? {
                            None => free = Some(height),
                            Some(hit) => {
                                wall = hit;
                                if hit.obstacle.payload {
                                    over_payload = true;
                                    again = true;
                                }
                            }
                        }
                    }
                    if again {
                        // Higher, past what the segment met first.
                        segments[at].raised = None;
                        let raise = if segment.payload { 4.0 } else { 6.0 };
                        let mut payload = (first.entity != 0).then_some(first.entity);
                        match self.raise(from, &short, |back| to(raise, back), &mut payload)? {
                            Raise::To { place, back } => {
                                segments[at].raised = Some(back);
                                height = place[1];
                                middle[1] = height;
                                match self.cast(place, middle, &line, true)? {
                                    None => free = Some(height),
                                    Some(hit) => wall = hit,
                                }
                            }
                            Raise::Blocked(hit) => wall = hit,
                        }
                    }
                }
                let Some(height) = free else {
                    return Ok(self.cut(segments, at, &wall, toward));
                };
                segments[at].height = height;
            }
            segments[at].free = true;
        }
        self.ground(
            segments,
            at,
            edges,
            [lower, upper],
            middle,
            from,
            line,
            over_payload,
        )
    }

    /// The raise of a blocked segment: straight up, else up and back. A
    /// payload it meets (or met) is passed from then on.
    fn raise(
        &mut self,
        from: Vec3,
        line: &[Vec3; 2],
        to: impl Fn(bool) -> Vec3,
        payload: &mut Option<u32>,
    ) -> Result<Raise, S::Error> {
        self.ignore.extend(*payload);
        let place = to(false);
        let Some(hit) = self.cast(from, place, line, true)? else {
            return Ok(Raise::To { place, back: false });
        };
        if hit.obstacle.payload && payload.is_none() {
            *payload = Some(hit.entity);
            self.ignore.push(hit.entity);
        }
        let place = to(true);
        Ok(match self.cast(from, place, line, true)? {
            Some(hit) => Raise::Blocked(hit),
            None => Raise::To { place, back: true },
        })
    }

    /// Cut what `wall` takes out of the segment at `at`: what is left below
    /// and above it stays, and is tried again.
    fn cut(&self, segments: &mut Vec<Segment>, at: usize, wall: &FrontHit, toward: Vec3) -> usize {
        let segment = segments[at];
        let edges = [segment.angle - segment.half, segment.angle + segment.half];
        let (direction, _) = flat(sub(wall.point, self.wave.centre), heading(self.yaw));
        let angle = angle_of(direction);
        let facing = if wall.fraction == 0.0 {
            0.25
        } else {
            dot(wall.normal, toward).abs().max(0.25)
        };
        let least = LEAST_WIDTH.max(self.reach * LEAST_ANGLE);
        let gap = LEAST_WIDTH.max(facing * least) / self.reach;
        let below = (turn(edges[0], angle) - gap * 0.5).max(0.0);
        let above = (turn(angle, edges[1]) - gap * 0.5).max(0.0);
        let whole = segment.half + segment.half;
        let [below, above] = pieces(below, above, whole, gap);

        segments.remove(at);
        // Where the piece above went; the next segment when there is none.
        let current = at;
        if above * self.reach > NO_ARC {
            let mut piece = segment;
            piece.angle = edges[1] - above * 0.5;
            piece.half = above * 0.5;
            piece.free = false;
            match segments.get_mut(at) {
                Some(next) if self.joins(&piece, next) => {
                    let level = farther(next, &piece);
                    *next = Segment {
                        angle: next.angle - piece.half,
                        half: next.half + piece.half,
                        height: level.height,
                        from: level.from,
                        marked: level.marked,
                        reference: level.reference,
                        low: piece.low.min(next.low),
                        high: piece.high.max(next.high),
                        ..*next
                    };
                }
                _ => segments.insert(at, piece),
            }
        }
        if below * self.reach > NO_ARC {
            let mut piece = Segment {
                angle: below * 0.5 + edges[0],
                half: below * 0.5,
                free: false,
                lower: End::default(),
                upper: End::default(),
                ..segment
            };
            clip(&mut piece, self.edges);
            if (piece.half + piece.half) * self.reach > NO_ARC {
                segments.insert(current, piece);
            }
        }
        current
    }

    /// Whether the rest of a cut segment joins the `next` one.
    fn joins(&self, piece: &Segment, next: &Segment) -> bool {
        let half = piece.half + next.half;
        let [lowest, highest] = heights(piece, next);
        turn(self.yaw, next.angle) * turn(self.yaw, piece.angle) > 0.0
            && touching(piece, next)
            && (highest - lowest).abs() < LEVEL
            && (half + half) * self.reach < WIDTH
    }

    /// The ground phase of the segment at `at`, its line's middle at
    /// `middle` and its ends at `ends`.
    #[allow(clippy::too_many_arguments)]
    fn ground(
        &mut self,
        segments: &mut Vec<Segment>,
        mut at: usize,
        edges: [f32; 2],
        ends: [Vec3; 2],
        middle: Vec3,
        from: Vec3,
        line: [Vec3; 2],
        over_payload: bool,
    ) -> Result<usize, S::Error> {
        let angle = segments[at].angle;
        let least = LEAST_WIDTH.max(self.reach * LEAST_ANGLE) / self.reach;
        let mut divisible = least < segments[at].half;
        let mut depth = self.wave.drop + self.wave.climb;
        if segments[at].payload || over_payload {
            depth += 2.0;
        }
        depth += LIFT * 2.0;
        let under = |point: Vec3| [point[0], point[1] - depth, point[2]];
        let behind = [from[0] - middle[0], line[1][1], from[2] - middle[2]];
        let hit = if self.reach > 0.0 {
            self.cast(middle, under(middle), &[line[0], line[1], behind], false)?
        } else {
            self.cast(middle, under(middle), &[], false)?
        };
        let ground = |hit: FrontHit| Ground {
            height: hit.point[1] + 0.01,
            payload: hit.obstacle.payload,
        };
        // A smallest segment needs ground it can run on.
        let found = hit
            .filter(|hit| {
                divisible
                    || !hit.obstacle.barrier && (hit.normal[1] >= STEEP || hit.obstacle.payload)
            })
            .map(ground);
        let segment = &mut segments[at];
        if found.is_some() && divisible {
            let height = middle[1];
            for (end, place) in [&mut segment.lower, &mut segment.upper]
                .into_iter()
                .zip(ends)
            {
                if !end.known {
                    let place = [place[0], height, place[2]];
                    let hit = self.cast(place, under(place), &[], false)?;
                    *end = End {
                        ground: hit.map(ground),
                        known: true,
                    };
                }
            }
        } else {
            let none = End {
                ground: None,
                known: true,
            };
            (segment.lower, segment.upper) = (none, none);
        }
        let Some(found) = found else {
            segments.remove(at);
            return Ok(at);
        };

        let payload = found.payload
            || [segment.lower, segment.upper]
                .iter()
                .any(|end| end.ground.is_some_and(|ground| ground.payload));
        let changed = payload != segment.payload;
        segment.payload = payload;
        let settle = |segment: &mut Segment| {
            segment.height = found.height + LIFT;
            segment.from = segment.height.min(middle[1]);
        };
        let apart = |end: &End| {
            end.ground
                .is_none_or(|ground| (found.height - ground.height).abs() > STEP)
        };
        let mut again = false;
        if apart(&segments[at].upper) {
            if divisible {
                split(segments, at, (angle + edges[1]) * 0.5, least);
                again = true;
                divisible = least < segments[at].half;
            } else {
                segments[at].upper.ground = None;
                settle(&mut segments[at]);
            }
        }
        if apart(&segments[at].lower) {
            if divisible {
                split(segments, at, (angle + edges[0]) * 0.5, least);
                return Ok(at);
            }
            segments[at].lower.ground = None;
            settle(&mut segments[at]);
        }
        if again {
            return Ok(at);
        }
        let segment = &mut segments[at];
        settle(segment);
        let mut low = (found.height + LIFT) - 0.1;
        let mut high = (found.height + LIFT) + 0.1;
        for end in [segment.lower, segment.upper] {
            if let Some(ground) = end.ground {
                low = low.min((LIFT + ground.height) - 0.1);
                high = high.max((LIFT + ground.height) + 0.1);
            }
        }
        let height = segment.height;
        let mark = |mark: f32, target: f32| {
            let was = mark - segment.marked;
            (((target - height) - was) * 0.2 + was) + height
        };
        (segment.low, segment.high) = (mark(segment.low, low), mark(segment.high, high));
        segment.marked = height;
        if changed || segment.payload {
            segment.reference = height;
        }
        at += 1;
        Ok(at)
    }

    /// Where the rays along a segment's edges cross the front, on the chord
    /// of the segment's side of the wave: that chord's end where they
    /// don't.
    fn crossings(&self, angle: f32, edges: [f32; 2]) -> [Vec3; 2] {
        let centre = self.wave.centre;
        let [first, middle, last] = self.corners;
        let (side, chord) = if turn(angle, self.yaw) > 0.0 {
            (first, [first, middle])
        } else {
            (last, [middle, last])
        };
        let cross = |a: Vec3, b: Vec3, to: Vec3| {
            (a[2] - to[2]) * (b[0] - to[0]) - (b[2] - to[2]) * (a[0] - to[0])
        };
        std::array::from_fn(|end| {
            let past = add(scale(scale(heading(edges[end]), self.reach), PAST), centre);
            let a = cross(past, centre, side);
            let b = cross(past, centre, middle);
            if b * a >= 0.0 {
                return chord[end];
            }
            let c = cross(side, middle, centre);
            let d = (c + b) - a;
            if c * d >= 0.0 {
                return chord[end];
            }
            add(scale(sub(past, centre), c / (c - d)), centre)
        })
    }

    fn cast(
        &mut self,
        start: Vec3,
        end: Vec3,
        points: &[Vec3],
        ignoring: bool,
    ) -> Result<Option<FrontHit>, S::Error> {
        self.scene.cast(&FrontCast {
            start,
            end,
            points,
            ignore: if ignoring { &self.ignore } else { &[] },
        })
    }
}

/// `[sin, 0, cos]`.
pub fn heading(angle: f32) -> Vec3 {
    [angle.sin(), 0.0, angle.cos()]
}

fn angle_of(direction: Vec3) -> f32 {
    if direction[0].abs() > 0.0 || direction[2].abs() > 0.0 {
        direction[0].atan2(direction[2])
    } else {
        0.0
    }
}

/// The flat unit vector along `offset` with its length; `ahead` and -1 for
/// no offset.
fn flat(offset: Vec3, ahead: Vec3) -> (Vec3, f32) {
    let offset = [offset[0], 0.0, offset[2]];
    let squared = offset[2] * offset[2] + offset[0] * offset[0];
    if squared < TINY {
        return (ahead, -1.0);
    }
    let factor = native_rsqrt_three(squared);
    (scale(offset, factor), factor * squared)
}

/// How far `to` is turned from `from`, within half a turn
/// (`0x7FF78A75AEC0`).
fn turn(from: f32, to: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let off = to - from;
    if off.abs() <= PI {
        return off;
    }
    let other = TAU - off.abs();
    wrapped(if off > 0.0 { -other } else { other })
}

/// `angle` within half a turn (`0x7FF78A75AFC0`).
pub fn wrapped(mut angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if !(-3.0 * PI..=3.0 * PI).contains(&angle) {
        angle %= TAU;
    }
    if angle > PI {
        angle - TAU
    } else if angle < -PI {
        angle + TAU
    } else {
        angle
    }
}

/// Split the segment at `at` at the angle `place`, each part at least
/// `least` wide (`0x7FF789BBAEB0`). The lower part comes before the other
/// and keeps its lower end's ground, the upper part its upper end's.
fn split(segments: &mut Vec<Segment>, at: usize, place: f32, least: f32) {
    let segment = &mut segments[at];
    let edges = [segment.angle - segment.half, segment.half + segment.angle];
    let mut below = turn(edges[0], place);
    let mut above = turn(place, edges[1]);
    let rest = ((segment.half + segment.half) - least).max(0.0);
    if below > above {
        if above < least {
            (below, above) = (rest, least);
        }
    } else if below < least {
        (below, above) = (least, rest);
    }
    let (below, above) = (below * 0.5, above * 0.5);
    let lower = Segment {
        angle: below + edges[0],
        half: below,
        raised: None,
        upper: End::default(),
        ..*segment
    };
    segment.angle = edges[1] - above;
    segment.half = above;
    segment.lower = End::default();
    segments.insert(at, lower);
}

/// The widths left `below` and `above` a gap of `gap` in a segment `whole`
/// wide, whose middle may lie outside it.
fn pieces(below: f32, above: f32, whole: f32, gap: f32) -> [f32; 2] {
    let left = (whole - gap).max(0.0);
    let rest = |piece: f32| {
        let outside = (piece - whole).max(0.0);
        let piece = (left - outside).max(0.0);
        if piece < LEAST_PIECE { 0.0 } else { piece }
    };
    if left < LEAST_PIECE {
        [0.0; 2]
    } else if below > above && above < LEAST_PIECE {
        [rest(below), 0.0]
    } else if below <= above && below < LEAST_PIECE {
        [0.0, rest(above)]
    } else {
        [below, above]
    }
}

/// Keep a segment between the wave's edges.
fn clip(segment: &mut Segment, [first, last]: [f32; 2]) {
    let Segment { angle, half, .. } = *segment;
    if angle + half > last {
        segment.angle = ((angle - half) + last) * 0.5;
        segment.half = last - segment.angle;
    }
    let Segment { angle, half, .. } = *segment;
    if angle - half < first {
        segment.angle = ((angle + half) + first) * 0.5;
        segment.half = segment.angle - first;
    }
}

/// The lowest and highest of two segments' heights, now and before.
fn heights(a: &Segment, b: &Segment) -> [f32; 2] {
    let all = [b.height, a.from, b.from];
    [
        all.iter()
            .fold(a.height, |least, &height| least.min(height)),
        all.iter().fold(a.height, |most, &height| most.max(height)),
    ]
}

fn touching(a: &Segment, b: &Segment) -> bool {
    (a.angle - b.angle).abs() < (a.half + b.half) * TOUCHING
}

/// The one whose nearer mark is farther from its reference height, `b` when
/// neither is: joined segments go on from its heights.
fn farther(a: &Segment, b: &Segment) -> Segment {
    let off = |segment: &Segment| {
        (segment.low - segment.reference)
            .abs()
            .min((segment.high - segment.reference).abs())
    };
    if off(a) > off(b) { *a } else { *b }
}

#[cfg(test)]
mod tests;
