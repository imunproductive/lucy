//! How long an alias plays and its compiled animation outputs: the derived
//! file `game_anim_lengths_174.json` (the
//! `lucy-assets` derivation `game_anim_lengths`, which documents how the
//! data is read). A statescript `Anim` state without an authored length
//! runs for this length.
//!
//! A lookup takes the body's blend tree set, the alias and the animation
//! category the state names (0 for none), and falls back to the alias's
//! length for every category (`any`) when that category has no entry.
//! The blend tree sets a body's graphs layer on it (an emote's,
//! `STU_A875CA49`) come first, the first that lists the alias answering.
//! An alias none of them nor the body's set lists is 0 s long, as the
//! client's lookup gives it (OwnerPrediction.md "DayFirstShot2").
//! Ported from leafall903/ORPHEUS (MIT), commit `c239a84`,
//! `src/ow174/game/script/driver.py` (`wheel_animation_durations`,
//! `wheel_animation_scalars`, `animation_duration`): lengths outside
//! (0, 3600] seconds are dropped, values are `f32`.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
};

use serde::Deserialize;

#[path = "anim_samples.rs"]
mod samples;

use crate::expr::Value;
use crate::vm::AnimationQuery;

/// Native f32 fractional time used by animation playback and row sampling.
pub(crate) fn wrap_time(time: f32) -> f32 {
    let sign = if time < 0.0 { -1.0 } else { 1.0 };
    let mut shifted = sign * time + 1.0;
    let exponent = ((shifted.to_bits() >> 23) & 0xFF) as i32 - 127;
    if exponent > 0 {
        shifted = f32::from_bits(
            (shifted.to_bits().wrapping_shl(exponent as u32) & 0x7F_FFFF) | 0x3F80_0000,
        );
    }
    let result = (shifted - 1.0) * sign;
    if time < 0.0 { result + 1.0 } else { result }
}

pub const ANIM_LENGTHS_FILE: &str = "game_anim_lengths_174.json";

/// The category key of the length for every category.
const ANY: u64 = u64::MAX;
/// The longest length kept, in seconds.
const MAX_SECONDS: f64 = 3600.0;

type Key = (u64, u64, u64);

#[derive(Debug, Default)]
pub struct AnimLengths {
    /// Each body's blend tree set.
    bodies: HashMap<u64, u64>,
    /// Every alias each set lists.
    aliases: HashMap<u64, HashSet<u64>>,
    /// Seconds by set, alias and category.
    lengths: HashMap<Key, f64>,
    samples: HashMap<Key, samples::Sample>,
}

#[derive(Deserialize)]
struct Raw {
    bodies: HashMap<String, String>,
    sets: HashMap<String, HashMap<String, RawAlias>>,
}

#[derive(Deserialize)]
struct RawAlias {
    #[serde(default)]
    lengths: HashMap<String, f64>,
    #[serde(default)]
    samples: HashMap<String, samples::Sample>,
}

fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn guid(text: &str) -> io::Result<u64> {
    text.strip_prefix("0x")
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        .ok_or_else(|| invalid(format!("invalid GUID {text:?}")))
}

fn category(text: &str) -> io::Result<u64> {
    if text == "any" { Ok(ANY) } else { guid(text) }
}

fn f32_value(value: f64) -> f64 {
    f64::from(value as f32)
}

impl AnimLengths {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let data = fs::read(path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        Self::from_json(&data)
    }

    pub fn from_json(data: &[u8]) -> io::Result<Self> {
        let raw: Raw = serde_json::from_slice(data).map_err(invalid)?;
        let mut table = Self {
            bodies: raw
                .bodies
                .iter()
                .map(|(body, set)| Ok((guid(body)?, guid(set)?)))
                .collect::<io::Result<_>>()?,
            ..Self::default()
        };
        for (set, aliases) in raw.sets {
            let set = guid(&set)?;
            let listed = table.aliases.entry(set).or_default();
            for (alias, entry) in aliases {
                let alias = guid(&alias)?;
                listed.insert(alias);
                for (key, &seconds) in &entry.lengths {
                    if seconds.is_finite() && 0.0 < seconds && seconds <= MAX_SECONDS {
                        table
                            .lengths
                            .insert((set, alias, category(key)?), f32_value(seconds));
                    }
                }
                for (key, sample) in entry.samples {
                    table.samples.insert((set, alias, category(&key)?), sample);
                }
            }
        }
        Ok(table)
    }

    pub fn is_empty(&self) -> bool {
        self.lengths.is_empty() && self.samples.is_empty()
    }

    /// The set that answers for `alias` on `body` with the blend tree sets
    /// `trees` layered on it: the first of `trees` that lists the alias,
    /// else the body's set, with whether it lists the alias.
    fn set_for(&self, body: u64, trees: &[u64], alias: u64) -> Option<(u64, bool)> {
        let listed = |set| {
            self.aliases
                .get(set)
                .is_some_and(|aliases| aliases.contains(&alias))
        };
        if let Some(&tree) = trees.iter().find(|tree| listed(tree)) {
            return Some((tree, true));
        }
        let set = *self.bodies.get(&body)?;
        self.aliases.get(&set)?;
        Some((set, listed(&set)))
    }

    /// The length in seconds of `alias` on `body`, with the blend tree
    /// sets `trees` layered on it, with `category` set (0: none): 0 when no
    /// set lists the alias (the client's lookup `BB8970` fails and its
    /// `Anim` state keeps the length 0); none when the data can't tell.
    pub fn length(&self, body: u64, trees: &[u64], alias: u64, category: u64) -> Option<f64> {
        let (set, listed) = self.set_for(body, trees, alias)?;
        if !listed {
            return Some(0.0);
        }
        self.lengths
            .get(&(set, alias, category))
            .or_else(|| self.lengths.get(&(set, alias, ANY)))
            .copied()
    }

    /// Compiled model-row output, at normalized animation time. The
    /// layered set/category selection is shared with the length lookup.
    pub fn output(&self, body: u64, trees: &[u64], query: AnimationQuery) -> Option<Value> {
        let (set, listed) = self.set_for(body, trees, query.alias)?;
        if !listed {
            return if query.slot >= 5 {
                Some(Value::Bool(false))
            } else {
                samples::Sample::default().output(query.time, query.slot)
            };
        }
        let sample = self
            .samples
            .get(&(set, query.alias, query.category))
            .or_else(|| self.samples.get(&(set, query.alias, ANY)))?;
        if query.slot >= 5 {
            sample.named(query.time, query.identifier)
        } else {
            sample.output(query.time, query.slot)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: u64 = 0x0400_0000_0000_03CF;
    const ALIAS: u64 = 0x0C80_0000_0000_043C;
    const OTHER: u64 = 0x0C80_0000_0000_0001;
    const CATEGORY: u64 = 0x0280_0000_0000_011B;

    const EMOTE: u64 = 0x0040_0000_0000_0644;
    const EMOTE_ALIAS: u64 = 0x0C80_0000_0000_045C;

    fn table() -> AnimLengths {
        AnimLengths::from_json(
            br#"{
                "bodies": {"0x04000000000003CF": "0x0040000000000123"},
                "sets": {"0x0040000000000123": {
                    "0x0C8000000000043C": {
                        "lengths": {"0x0000000000000000": 1.5, "0x028000000000011B": 0.7, "any": 1.5},
                        "samples": {
                            "any": {"scalar":{"times":[0.0],"values":[0.25]}},
                            "0x028000000000011B": {"scalar":{"times":[0.0,1.0],"values":[0.0,1.0]}}
                        }
                    },
                    "0x0C80000000000001": {"lengths": {"any": 7200.0, "0x028000000000011B": 0.1}},
                    "0x0C80000000000002": {}
                }, "0x0040000000000644": {
                    "0x0C8000000000045C": {"lengths": {"any": 3.0}, "samples": {"any": {"scalar":{"times":[0.0],"values":[0.5]}}}},
                    "0x0C8000000000043C": {"lengths": {"any": 2.0}}
                }}
            }"#,
        )
        .unwrap()
    }

    /// Upstream `animation_duration`: the exact category first, then the
    /// length for every category. An alias the set doesn't list is 0 s
    /// long (the client's lookup fails); an unknown body can't tell.
    #[test]
    fn a_length_falls_back_to_every_category() {
        let table = table();
        assert_eq!(
            table.length(BODY, &[], ALIAS, CATEGORY),
            Some(f64::from(0.7_f32))
        );
        assert_eq!(table.length(BODY, &[], ALIAS, 0), Some(1.5));
        assert_eq!(table.length(BODY, &[], ALIAS, CATEGORY + 1), Some(1.5));
        assert_eq!(table.length(BODY + 1, &[], ALIAS, 0), None);
        assert_eq!(table.length(BODY, &[], ALIAS + 1, 0), Some(0.0));
        // A listed alias whose length the derivation couldn't read.
        assert_eq!(table.length(BODY, &[], 0x0C80_0000_0000_0002, 0), None);
    }

    /// An emote's blend tree set layered on the body answers for the
    /// aliases it lists, before the body's set; the body's set answers
    /// for the rest.
    #[test]
    fn a_layered_set_answers_for_its_aliases() {
        let table = table();
        assert_eq!(table.length(BODY, &[], EMOTE_ALIAS, 0), Some(0.0));
        assert_eq!(table.length(BODY, &[EMOTE], EMOTE_ALIAS, 0), Some(3.0));
        assert_eq!(
            table.output(
                BODY,
                &[EMOTE],
                AnimationQuery {
                    alias: EMOTE_ALIAS,
                    category: 0,
                    time: 0.0,
                    slot: 2,
                    identifier: 0,
                }
            ),
            Some(Value::Float(0.5))
        );
        assert_eq!(table.length(BODY, &[EMOTE], ALIAS, 0), Some(2.0));
        assert_eq!(
            table.length(BODY, &[EMOTE], OTHER, CATEGORY),
            Some(f64::from(0.1_f32))
        );
        assert_eq!(table.length(BODY, &[EMOTE + 1], EMOTE_ALIAS, 0), Some(0.0));
    }

    /// Upstream `wheel_animation_durations` keeps lengths up to an hour.
    #[test]
    fn a_length_over_an_hour_is_dropped() {
        let table = table();
        assert_eq!(table.length(BODY, &[], OTHER, 0), None);
        assert_eq!(
            table.length(BODY, &[], OTHER, CATEGORY),
            Some(f64::from(0.1_f32))
        );
    }

    /// A category's dynamic track overrides the all-category constant.
    #[test]
    fn a_dynamic_output_uses_its_category_and_normalized_time() {
        let table = table();
        let query = AnimationQuery {
            alias: ALIAS,
            category: 0,
            time: 0.5,
            slot: 2,
            identifier: 0,
        };
        assert_eq!(table.output(BODY, &[], query), Some(Value::Float(0.25)));
        assert_eq!(
            table.output(
                BODY,
                &[],
                AnimationQuery {
                    category: CATEGORY,
                    ..query
                }
            ),
            Some(Value::Float(0.5))
        );
        assert_eq!(
            table.output(
                BODY,
                &[],
                AnimationQuery {
                    alias: OTHER,
                    ..query
                }
            ),
            None
        );
        assert!(!table.is_empty() && AnimLengths::default().is_empty());
    }
}
