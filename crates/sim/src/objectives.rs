//! The objectives of the modes the match flow plays (docs/notes/game-rules.md
//! §3-7): the Control point and Elimination's tiebreaker point.
//!
//! The retail objectives are map entities whose statescript (graphs 0F4C,
//! 0E8E) works with native components the server doesn't run. Where the
//! flow plays the mode, the server plays their graphs' rules (refs reports
//! `CaptureAreas.md`) on the map's derived data (`objective_data.rs`): the
//! points' areas and times. Each value is read from the install; the
//! guesses are named where they are used. Assault's points and the
//! payload run on their own graphs (`0E8E`, `1225`).

use lucy_content::maps::MapObjective;
use serde::Deserialize;

use crate::{
    mode_graph_values::CaptureRates, mode_rules_data::ControlScoring, objective_data::PointData,
};

/// Who stands on an objective.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Presence {
    pub attackers: usize,
    pub defenders: usize,
}

/// A player as the objectives see him: his team and, while he is alive in
/// the world, where his body stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Participant {
    pub slot: usize,
    pub team: u8,
    pub position: Option<[f64; 3]>,
}

impl Participant {
    pub fn alive(&self) -> bool {
        self.position.is_some()
    }
}

/// One box of a capture area (an area placeable of map chunk kind 0x0A):
/// its world centre, half extents along its own axes, and its rotation
/// `{x, y, z, w}` from those axes to the world's.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct CaptureBox {
    pub centre: [f64; 3],
    pub half: [f64; 3],
    pub rotation: [f64; 4],
}

impl CaptureBox {
    pub fn contains(&self, position: [f64; 3]) -> bool {
        let offset: [f64; 3] = std::array::from_fn(|axis| position[axis] - self.centre[axis]);
        let [x, y, z, w] = self.rotation;
        // Into the box's axes: the inverse rotation, v + 2w(u×v) + 2u×(u×v)
        // with u the conjugate's vector part.
        let local = rotate([-x, -y, -z], w, offset);
        local
            .iter()
            .zip(self.half)
            .all(|(along, half)| along.abs() <= half)
    }

    /// The share of the way from `start` to `end` at which the segment
    /// first is in the box (0 when it starts inside), if it ever is.
    pub fn entry(&self, start: [f64; 3], end: [f64; 3]) -> Option<f64> {
        let [x, y, z, w] = self.rotation;
        let local = |point: [f64; 3]| {
            rotate(
                [-x, -y, -z],
                w,
                std::array::from_fn(|axis| point[axis] - self.centre[axis]),
            )
        };
        let (from, to) = (local(start), local(end));
        let (mut low, mut high) = (0.0_f64, 1.0_f64);
        for axis in 0..3 {
            let way = to[axis] - from[axis];
            let half = self.half[axis];
            if way.abs() < f64::EPSILON {
                if from[axis].abs() > half {
                    return None;
                }
                continue;
            }
            let (a, b) = ((-half - from[axis]) / way, (half - from[axis]) / way);
            low = low.max(a.min(b));
            high = high.min(a.max(b));
            if low > high {
                return None;
            }
        }
        Some(low)
    }

    /// A box with a size and a unit rotation.
    pub(crate) fn check(&self) -> Result<(), String> {
        let norm = self.rotation.iter().map(|part| part * part).sum::<f64>();
        if !self.half.iter().all(|half| half.is_finite() && *half > 0.0) {
            return Err(format!("a box's half extents are {:?}", self.half));
        }
        if (norm - 1.0).abs() > 1e-3 {
            return Err(format!(
                "a box's rotation {:?} is not a unit",
                self.rotation
            ));
        }
        Ok(())
    }
}

/// `v` rotated by the unit quaternion `(u, w)`.
fn rotate(u: [f64; 3], w: f64, v: [f64; 3]) -> [f64; 3] {
    let t = cross(u, v).map(|part| 2.0 * part);
    let u_t = cross(u, t);
    std::array::from_fn(|axis| v[axis] + w * t[axis] + u_t[axis])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Where a player counts as on an objective.
#[derive(Clone, Debug, PartialEq)]
pub enum Area {
    /// A capture point's area: the union of the boxes of the area placeable
    /// the point's `STUTargetTagInstanceData.m_2746D7E4` names. Strong guess
    /// (`CaptureAreas.md` §3): the boxes fit the points' floor rings, but no
    /// reader of the field was seen.
    Boxes(Vec<CaptureBox>),
}

impl Area {
    pub fn contains(&self, position: [f64; 3]) -> bool {
        match self {
            Self::Boxes(boxes) => boxes.iter().any(|area| area.contains(position)),
        }
    }

    /// The alive players of `attackers` and of the other teams inside.
    pub fn presence(&self, participants: &[Participant], attackers: u8) -> Presence {
        let mut presence = Presence::default();
        for participant in participants {
            if participant
                .position
                .is_some_and(|position| self.contains(position))
            {
                if participant.team == attackers {
                    presence.attackers += 1;
                } else {
                    presence.defenders += 1;
                }
            }
        }
        presence
    }

    /// A point's boxes where its objective entity stands: the data places
    /// them for the entity at `point.position`; a map that moves the entity
    /// (as a test may) moves its area with it.
    pub fn of_point(point: &PointData, at: [f64; 3]) -> Self {
        let shift: [f64; 3] = std::array::from_fn(|axis| at[axis] - point.position[axis]);
        Self::Boxes(
            point
                .boxes
                .iter()
                .map(|area| CaptureBox {
                    centre: std::array::from_fn(|axis| area.centre[axis] + shift[axis]),
                    ..*area
                })
                .collect(),
        )
    }
}

/// The Control point of a round (graph 0E8E, rules 55-58): it unlocks
/// after 30 s, a team captures it in the times 0EC2 gives
/// (`mode_graph_values.rs`), and the owner's percentage rises at its
/// scoring rate (1% every 1.2 s) to 100. Also Elimination's tiebreaker
/// point (rule 100), which only needs an owner.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlPoint {
    pub area: Area,
    pub position: [f64; 3],
    pub name: Option<String>,
    locked: f64,
    capture: f64,
    decay: f64,
    rates: CaptureRates,
    /// None for Elimination's tiebreaker point, which only needs an owner.
    scoring: Option<ControlScoring>,
    owner: Option<u8>,
    /// The team taking it and its progress, 0 to 1.
    taking: Option<(u8, f64)>,
    /// Seconds since the last of the team taking it left.
    empty: f64,
    percent: [f64; 2],
}

impl ControlPoint {
    pub fn new(
        objective: &MapObjective,
        point: &PointData,
        unlock: f64,
        rates: CaptureRates,
        scoring: ControlScoring,
    ) -> Self {
        let mut control = Self::tiebreak(point, rates, unlock);
        control.area = Area::of_point(point, objective.position);
        control.position = objective.position;
        control.name = objective.name.clone();
        control.scoring = Some(scoring);
        control
    }

    /// Elimination's tiebreaker point (rule 100): it unlocks after
    /// `unlock` and the first team to own it wins the round.
    pub fn tiebreak(point: &PointData, rates: CaptureRates, unlock: f64) -> Self {
        Self {
            area: Area::Boxes(point.boxes.clone()),
            position: point.position,
            name: None,
            locked: unlock,
            capture: point.capture,
            decay: point.decay,
            rates,
            scoring: None,
            owner: None,
            taking: None,
            empty: 0.0,
            percent: [0.0; 2],
        }
    }

    pub fn owner(&self) -> Option<u8> {
        self.owner
    }

    pub fn locked(&self) -> bool {
        self.locked > 0.0
    }

    pub fn percent(&self, team: u8) -> f64 {
        self.percent[usize::from(team.min(1))]
    }

    /// Seconds until it unlocks.
    pub fn unlocks_in(&self) -> f64 {
        self.locked.max(0.0)
    }

    /// Whether the team that doesn't own it stands on it, which holds the
    /// owner at the scoring's hold (99%, overtime).
    pub fn contested(&self, participants: &[Participant]) -> bool {
        let Some(owner) = self.owner else {
            return false;
        };
        self.area.presence(participants, owner).defenders > 0
    }

    /// One step; the round's winner once a team reaches 100%. 0E8E with
    /// v9847 set (the Control points' override): the team taking it is the
    /// one with more players on a neutral point (equal numbers: a random
    /// pick, uid 136; assumption: team 0, for reproducible rounds), or the
    /// other team on an owned one. It captures as an Assault point does,
    /// and decays to 0; on a neutral point the decay starts at once when
    /// the other team stands on it (uid 298).
    pub fn step(&mut self, seconds: f64, scale: f64, participants: &[Participant]) -> Option<u8> {
        if self.locked > 0.0 {
            self.locked -= seconds;
            return None;
        }
        let blue = self.area.presence(participants, 0);
        let on = [blue.attackers, blue.defenders];
        let taker = match (self.taking, self.owner) {
            (Some((team, _)), _) => Some(team),
            (None, Some(owner)) => Some(1 - owner).filter(|other| on[usize::from(*other)] > 0),
            (None, None) if on == [0, 0] => None,
            (None, None) => Some(u8::from(on[1] > on[0])),
        };
        if let Some(team) = taker {
            let progress = self.taking.map_or(0.0, |(_, progress)| progress);
            let attackers = on[usize::from(team)];
            let defenders = on[usize::from(1 - team)];
            if attackers > 0 {
                self.empty = 0.0;
                let progress = if defenders == 0 {
                    progress + self.rates.capture(attackers) / (self.capture * scale) * seconds
                } else {
                    progress
                };
                if progress >= 1.0 - 1e-9 {
                    self.owner = Some(team);
                    self.taking = None;
                } else {
                    self.taking = Some((team, progress));
                }
            } else {
                self.empty += seconds;
                let at_once = self.owner.is_none() && defenders > 0;
                let progress = if at_once || self.empty >= self.rates.decay_delay * scale {
                    progress - self.rates.decay(defenders) / (self.decay * scale) * seconds
                } else {
                    progress
                };
                self.taking = (progress > 0.0).then_some((team, progress));
            }
        }
        let owner = self.owner?;
        let scoring = self.scoring?;
        let score = &mut self.percent[usize::from(owner)];
        *score += seconds * scoring.percent_per_second / scale;
        let held = on[usize::from(1 - owner)] > 0;
        if held && *score >= scoring.hold_at {
            *score = scoring.hold_at;
        }
        (*score >= 100.0).then(|| {
            *score = 100.0;
            owner
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
