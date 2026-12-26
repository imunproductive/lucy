//! The spawn doors' animation (graph `0D32` on a definition with component
//! 39): the parts of a door's model that the client's physics world places
//! by the model's animation (category 0x1000), posed as the door's script
//! plays them (`game_map_areas_174.json` `door_animations`, derived by
//! `lucy-assets` `map_areas`).
//!
//! A door definition embeds its animation game data: alias `0C8.0011`
//! plays its open clip, `0C8.0015` its close clip (the Range's, Hanamura's
//! and Anubis's doors share clips `006.018F` and `006.01B9`, 2 s each: the
//! slab bone 0x0D sinks 12.6 m, the lintel 0x36 rises 3.3 m and the leaves
//! 0x6A/0x6B part from ±0.5 to ±3.5 m). The rest pose is the door shut.
//! `0D32` st0 (`StateAnim`, alias `0011`) opens it, st1 (alias `0015`)
//! closes it; each starts at `m_startTime` of its clip (`1.0`, the end, but
//! for a door that plays the move: `(!#15857 ? (!#699 ? 1.0 : 0.0) : 1.0)`
//! for st0, #15858 for st1) and holds the clip's last pose once played.

use serde::Deserialize;

use crate::bot_animation::{Clip, RawBone, RawClip, Transform};
use crate::idle_animation::{moves_from_rest, places};

/// A door model's skeleton and its clips; a door without a close clip is
/// shut by its rest pose.
#[derive(Debug)]
pub struct DoorRig {
    parents: Vec<Option<usize>>,
    rest: Vec<Transform>,
    rest_places: Vec<Transform>,
    open: (Clip, bool),
    close: Option<(Clip, bool)>,
}

#[derive(Deserialize)]
pub(crate) struct RawDoorRig {
    bones: Vec<RawBone>,
    open: RawClip,
    close: Option<RawClip>,
}

impl RawDoorRig {
    pub(crate) fn rig(self) -> Result<DoorRig, String> {
        let parents = RawBone::parents(&self.bones).map_err(|error| error.to_string())?;
        let rest: Vec<Transform> = self.bones.iter().map(RawBone::rest).collect();
        let clip = |raw: RawClip| -> Result<(Clip, bool), String> {
            let additive = raw.additive;
            let clip = raw.clip(rest.len()).map_err(|error| error.to_string())?;
            Ok((clip, additive))
        };
        let open = clip(self.open)?;
        let close = self.close.map(clip).transpose()?;
        let rest_places = places(&parents, rest.clone());
        Ok(DoorRig {
            parents,
            rest,
            rest_places,
            open,
            close,
        })
    }
}

/// Which of its clips a door plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorClip {
    Open,
    Close,
}

/// Where a door's animation stands: the clip, and how far into it the
/// state that plays it began (`m_startTime`, a fraction of the clip) and
/// how long ago, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorPlay {
    pub clip: DoorClip,
    pub start: f64,
    pub elapsed: f64,
}

impl DoorRig {
    /// Its bone count.
    pub fn bones(&self) -> usize {
        self.rest.len()
    }

    /// Each bone's move from the rest pose (the door shut) to its pose in
    /// `play`, the clip held at its ends; `None` plays nothing (shut).
    pub(crate) fn moves(&self, play: Option<DoorPlay>) -> Vec<Transform> {
        let mut pose = self.rest.clone();
        let playing = play.and_then(|play| {
            let clip = match play.clip {
                DoorClip::Open => Some(&self.open),
                DoorClip::Close => self.close.as_ref(),
            };
            Some((play, clip?))
        });
        if let Some((play, (clip, additive))) = playing {
            let frame = clip.frame(play.start * clip.duration + play.elapsed, false);
            if *additive {
                clip.add(frame, &mut pose);
            } else {
                clip.replace(frame, &mut pose);
            }
        }
        moves_from_rest(&self.parents, &self.rest_places, pose)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slab bone that the open clip sinks 12 m over 2 s (30 fps) and the
    /// close clip raises back.
    fn rig() -> DoorRig {
        let raw: RawDoorRig = serde_json::from_value(serde_json::json!({
            "bones": [
                {"parent": null, "rotation": [0, 0, 0, 1], "scale": [1, 1, 1], "translation": [0, 0, 0]},
                {"parent": 0, "rotation": [0, 0, 0, 1], "scale": [1, 1, 1], "translation": [0, 0, 0]}
            ],
            "open": {"duration": 2.0, "fps": 30.0, "frames": 61,
                "tracks": [{"bone": 1, "positions": [[0, 0, 0, 0], [60, 0, -12, 0]]}]},
            "close": {"duration": 2.0, "fps": 30.0, "frames": 61,
                "tracks": [{"bone": 1, "positions": [[0, 0, -12, 0], [60, 0, 0, 0]]}]}
        }))
        .unwrap();
        raw.rig().unwrap()
    }

    #[test]
    fn a_door_is_shut_at_rest_and_plays_its_clips_from_their_start_time() {
        let rig = rig();
        let slab = |play| rig.moves(play)[1].translation[1];
        assert_eq!(slab(None), 0.0);
        let play = |clip, start, elapsed| {
            Some(DoorPlay {
                clip,
                start,
                elapsed,
            })
        };
        // Played: half way after 1 s, held open at the end.
        assert!((slab(play(DoorClip::Open, 0.0, 1.0)) + 6.0).abs() < 1e-9);
        assert!((slab(play(DoorClip::Open, 0.0, 5.0)) + 12.0).abs() < 1e-9);
        // At once (start time 1): open from the first moment.
        assert!((slab(play(DoorClip::Open, 1.0, 0.0)) + 12.0).abs() < 1e-9);
        // Closing again.
        assert!((slab(play(DoorClip::Close, 0.0, 0.5)) + 9.0).abs() < 1e-9);
        assert_eq!(slab(play(DoorClip::Close, 1.0, 0.0)), 0.0);
    }
}
