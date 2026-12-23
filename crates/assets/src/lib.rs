//! Derives the server's game data from the player's 1.74 install.
//!
//! Each derivation reads assets through [`Install`] and produces one file of
//! the runtime pack, in the pack's own format, so the server's loaders read
//! it unchanged. [`build`] runs them in dependency order and writes the
//! results to a cache folder; [`diff`] compares them with an existing pack,
//! the oracle each derivation is checked against.

#![forbid(unsafe_code)]

mod ai_cells;
mod ai_definitions;
mod ai_spawners;
mod anim_lengths;
mod animation;
mod arcade_cards;
mod blend_trees;
mod body_data;
mod bot_animation;
pub mod cache;
mod career_stats;
pub mod client;
mod collision;
mod economy;
mod game_maps;
mod game_modes;
mod game_queues;
mod graphs;
mod heroes;
mod hitboxes;
mod install;
mod lists;
mod map_areas;
mod map_breakables;
mod map_chunk;
mod mode_props;
pub mod model_pose;
mod navigation;
mod objectives;
mod preload;
mod progression;
mod props;
mod ray_profiles;
pub mod resource_keys;
mod seasons;
mod spawn_geometry;
mod tunables;
mod voice_sets;
mod workshop;

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

pub use collision::{collision_cache, ray_cache};
pub use install::{Install, guid_hex, guid_name, guid_type};

/// One derived file: its path inside the pack (`data/…` or `collision/…`)
/// and its bytes.
pub struct Output {
    pub path: String,
    pub bytes: Vec<u8>,
}

impl Output {
    /// A JSON file, written as the Python extractors did: two-space indent,
    /// keys in insertion order.
    pub fn json(path: impl Into<String>, value: &serde_json::Value) -> Self {
        let mut bytes = serde_json::to_vec_pretty(value).expect("JSON values serialize");
        bytes.push(b'\n');
        Self {
            path: path.into(),
            bytes,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// The install lacks or can't decode an asset a derivation needs.
    Asset(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asset(reason) => f.write_str(reason),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub(crate) fn asset_error(reason: impl Into<String>) -> Error {
    Error::Asset(reason.into())
}

/// A derivation: its name, the pack files it writes, and the function that
/// derives them. Derivations read earlier ones' outputs from the build
/// folder, so [`DERIVATIONS`] lists them in dependency order.
pub struct Derivation {
    pub name: &'static str,
    pub derive: fn(&Install, &Path) -> Result<Vec<Output>>,
}

/// Every derivation, inputs first.
pub const DERIVATIONS: &[Derivation] = &[
    Derivation {
        name: "client",
        derive: client::derive,
    },
    Derivation {
        name: "resource_keys",
        derive: resource_keys::derive,
    },
    Derivation {
        name: "lists",
        derive: lists::derive,
    },
    Derivation {
        name: "game_heroes",
        derive: heroes::derive,
    },
    Derivation {
        name: "game_ai_definitions",
        derive: ai_definitions::derive,
    },
    Derivation {
        name: "game_maps",
        derive: game_maps::derive,
    },
    Derivation {
        name: "ai_spawners",
        derive: ai_spawners::derive,
    },
    Derivation {
        name: "game_anim_lengths",
        derive: anim_lengths::derive,
    },
    Derivation {
        name: "game_stats",
        derive: heroes::stats::derive,
    },
    Derivation {
        name: "game_stat_rules",
        derive: heroes::stats::derive_rules,
    },
    Derivation {
        name: "career_stats",
        derive: career_stats::derive,
    },
    Derivation {
        name: "game_map_areas",
        derive: map_areas::derive,
    },
    Derivation {
        name: "game_map_breakables",
        derive: map_breakables::derive,
    },
    // The graph bundle reads the map areas' server placeables.
    Derivation {
        name: "graphs",
        derive: graphs::derive,
    },
    // Physical catalogs also read the graph bundle's created-entity definitions.
    Derivation {
        name: "hitboxes",
        derive: hitboxes::derive,
    },
    // Reads the hitbox catalog's body/model bindings.
    Derivation {
        name: "game_model_pose",
        derive: model_pose::derive,
    },
    Derivation {
        name: "game_movers",
        derive: heroes::movers::derive,
    },
    Derivation {
        name: "game_body_data",
        derive: body_data::derive,
    },
    Derivation {
        name: "game_spawn_geometry",
        derive: spawn_geometry::derive,
    },
    Derivation {
        name: "game_voice_sets",
        derive: voice_sets::derive,
    },
    Derivation {
        name: "game_queues",
        derive: game_queues::derive,
    },
    Derivation {
        name: "arcade_cards",
        derive: arcade_cards::derive,
    },
    Derivation {
        name: "competitive_seasons",
        derive: seasons::derive,
    },
    Derivation {
        name: "game_modes",
        derive: game_modes::derive,
    },
    Derivation {
        name: "game_tunables",
        derive: tunables::derive,
    },
    Derivation {
        name: "collision",
        derive: collision::derive,
    },
    Derivation {
        name: "collision_rays",
        derive: collision::derive_rays,
    },
    Derivation {
        name: "game_ray_profiles",
        derive: ray_profiles::derive,
    },
    Derivation {
        name: "collision_props",
        derive: mode_props::derive,
    },
    Derivation {
        name: "economy",
        derive: economy::derive,
    },
    Derivation {
        name: "navigation",
        derive: navigation::derive,
    },
    Derivation {
        name: "aicells",
        derive: ai_cells::derive,
    },
    Derivation {
        name: "game_objectives",
        derive: objectives::derive,
    },
    Derivation {
        name: "game_progression",
        derive: progression::derive,
    },
    Derivation {
        name: "workshop_catalog",
        derive: workshop::derive,
    },
    Derivation {
        name: "lobby_preload",
        derive: preload::derive,
    },
];

/// The list of what each derivation wrote, [`OUTPUTS`] in the pack: a line
/// `<derivation>\t<path>` per file, in the order they were derived. It lets a
/// derivation's test check the files it writes without deriving again.
pub const OUTPUTS: &str = "outputs.txt";

/// Run every derivation and write its files under `out`, and their list
/// ([`OUTPUTS`]).
pub fn build(install: &Install, out: &Path) -> Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    let mut list = String::new();
    for derivation in DERIVATIONS {
        for output in (derivation.derive)(install, out)? {
            let path = out.join(&output.path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, &output.bytes)?;
            written.push(path);
            list.push_str(&format!("{}\t{}\n", derivation.name, output.path));
        }
    }
    fs::write(out.join(OUTPUTS), list)?;
    Ok(written)
}

/// How a derived file compares with the oracle pack's.
#[derive(Debug, PartialEq)]
pub enum Difference {
    Same,
    /// The oracle has no such file.
    Missing,
    /// The first differing JSON path, or `bytes` for a binary file.
    Differs(String),
}

/// Compare a derived file with the pack's: JSON by value (`.json` and
/// `.json.gz`), everything else by bytes.
pub fn diff(output: &Output, pack: &Path) -> Result<Difference> {
    let oracle = match fs::read(pack.join(&output.path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Difference::Missing),
        Err(error) => return Err(error.into()),
    };
    let decode = |bytes: &[u8]| -> Result<Option<serde_json::Value>> {
        let text = if output.path.ends_with(".json.gz") {
            let mut text = Vec::new();
            io::Read::read_to_end(&mut flate2::read::GzDecoder::new(bytes), &mut text)?;
            text
        } else if output.path.ends_with(".json") {
            bytes.to_vec()
        } else {
            return Ok(None);
        };
        serde_json::from_slice(&text)
            .map(Some)
            .map_err(|error| asset_error(format!("{}: {error}", output.path)))
    };
    Ok(match (decode(&output.bytes)?, decode(&oracle)?) {
        (Some(derived), Some(oracle)) => match first_difference(&derived, &oracle, "") {
            None => Difference::Same,
            Some(path) => Difference::Differs(path),
        },
        _ if output.bytes == oracle => Difference::Same,
        _ => Difference::Differs("bytes".into()),
    })
}

/// The JSON path of the first place two values differ.
pub fn first_difference(a: &serde_json::Value, b: &serde_json::Value, at: &str) -> Option<String> {
    use serde_json::Value::{Array, Object};
    match (a, b) {
        (Object(a), Object(b)) => {
            for (key, value) in a {
                let path = format!("{at}.{key}");
                match b.get(key) {
                    None => return Some(format!("{path} (only derived)")),
                    Some(other) => {
                        if let Some(found) = first_difference(value, other, &path) {
                            return Some(found);
                        }
                    }
                }
            }
            b.keys()
                .find(|key| !a.contains_key(*key))
                .map(|key| format!("{at}.{key} (only in the pack)"))
        }
        (Array(a), Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{at} (length {} vs {})", a.len(), b.len()));
            }
            a.iter()
                .zip(b)
                .enumerate()
                .find_map(|(index, (a, b))| first_difference(a, b, &format!("{at}[{index}]")))
        }
        _ if numbers_equal(a, b) || a == b => None,
        _ => Some(format!("{at} ({a} vs {b})")),
    }
}

/// Integers and floats compare by value, as Python's `json` round trip
/// writes `1.0` where Rust may write `1`.
fn numbers_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}
