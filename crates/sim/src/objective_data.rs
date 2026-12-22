//! Each map's capture points from the install (`game_objectives_174.json`
//! `maps`, the `lucy-assets` derivation `game_objectives`): their areas and
//! times. The match flow builds Control's and Elimination's points from
//! them (`match_flow.rs`, `objectives.rs`).
//!
//! The file is checked when it loads: data that doesn't fit (a box without
//! size) is an error, and so is a map whose derivation failed once a flow
//! plays on it ([`ObjectiveData::map`]).

use std::{collections::HashMap, fs, io, path::Path, sync::Arc};

use lucy_content::maps::GameMap;
use serde::Deserialize;

use crate::{match_flow::Mode, mode_rules_data::FILE, objectives::CaptureBox};

/// Every map's objective data, by map GUID.
#[derive(Debug, Default)]
pub struct ObjectiveData {
    maps: HashMap<u64, Result<Arc<MapObjectives>, String>>,
}

/// One map's objective data. Entities are named by their flat placeable
/// index, as `MapObjective::placeable`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapObjectives {
    pub points: Vec<PointData>,
}

/// A capture point (graph 0E8E): its base capture and decay seconds
/// (v12395, v12396) and its area's boxes.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PointData {
    pub placeable: u32,
    pub position: [f64; 3],
    pub capture: f64,
    pub decay: f64,
    pub boxes: Vec<CaptureBox>,
}

#[derive(Deserialize)]
struct RawFile {
    maps: HashMap<String, RawMap>,
}

#[derive(Deserialize)]
struct RawMap {
    #[serde(default)]
    points: Vec<PointData>,
    error: Option<String>,
}

impl ObjectiveData {
    /// Read the file from the runtime `data` folder.
    pub fn load(data: &Path) -> io::Result<Self> {
        let path = data.join(FILE);
        let bytes = fs::read(&path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        Self::read(&bytes)
    }

    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        let file: RawFile = serde_json::from_slice(bytes).map_err(invalid)?;
        let mut maps = HashMap::new();
        for (key, raw) in file.maps {
            let guid = u64::from_str_radix(key.trim_start_matches("0x"), 16)
                .map_err(|_| invalid(format!("{FILE}: map key {key}")))?;
            let entry = match raw.error {
                Some(error) => Err(error),
                None => {
                    Ok(Arc::new(MapObjectives::check(raw).map_err(|error| {
                        invalid(format!("{FILE}: map {key}: {error}"))
                    })?))
                }
            };
            maps.insert(guid, entry);
        }
        Ok(Self { maps })
    }

    /// The objective data of the map; an error when its derivation failed
    /// and its mode plays for objectives. A map without objective data has
    /// none.
    pub fn map(&self, map: &GameMap) -> io::Result<Arc<MapObjectives>> {
        match self.maps.get(&map.map_guid) {
            None => Ok(Arc::default()),
            Some(Ok(objectives)) => Ok(Arc::clone(objectives)),
            Some(Err(error)) if Mode::of(map.mode_guid).is_some_and(Mode::has_objectives) => {
                Err(invalid(format!(
                    "{FILE}: map {:016X} ({}) has no objective data: {error}",
                    map.map_guid, map.name
                )))
            }
            Some(Err(_)) => Ok(Arc::default()),
        }
    }
}

impl MapObjectives {
    fn check(raw: RawMap) -> Result<Self, String> {
        for point in &raw.points {
            if !(point.capture > 0.0 && point.decay > 0.0) {
                return Err(format!(
                    "point {}: capture {} s, decay {} s",
                    point.placeable, point.capture, point.decay
                ));
            }
            if point.boxes.is_empty() {
                return Err(format!("point {} has no boxes", point.placeable));
            }
            for area in &point.boxes {
                area.check()
                    .map_err(|error| format!("point {}: {error}", point.placeable))?;
            }
        }
        Ok(Self { points: raw.points })
    }

    pub fn point(&self, placeable: u32) -> Option<&PointData> {
        self.points
            .iter()
            .find(|point| point.placeable == placeable)
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use lucy_content::maps::{MapCatalog, ObjectiveKind};
    use lucy_script::graph::GraphStore;

    use super::*;
    use crate::{
        match_flow::{ASSAULT, CONTROL, ELIMINATION, HYBRID, MatchFlow, Timers},
        mode_graph_values::ModeGraphValues,
        mode_rules_data::ModeRulesData,
        objectives::Area,
    };

    const ANUBIS: u64 = 0x0800_0000_0000_005b;
    const KINGS_ROW: u64 = 0x0800_0000_0000_00d4;
    const HANAMURA: u64 = 0x0800_0000_0000_0165;
    const NEPAL: u64 = 0x0800_0000_0000_04b7;
    const LIJIANG: u64 = 0x0800_0000_0000_0662;
    const BLACK_FOREST: u64 = 0x0800_0000_0000_070c;

    struct Data {
        objectives: ObjectiveData,
        catalog: MapCatalog,
    }

    fn data() -> Data {
        let data = lucy_testkit::runtime_dir().join("data");
        Data {
            objectives: ObjectiveData::load(&data).unwrap(),
            catalog: MapCatalog::load(&data).unwrap(),
        }
    }

    impl Data {
        fn game_map(&self, map: u64, mode: u64) -> GameMap {
            self.catalog
                .game_map(map, mode, "", false, &[6, 6])
                .unwrap()
        }
    }

    /// The area of a point at the objective's height + 0.1 m, sampled on a
    /// 5 cm grid.
    fn footprint(point: &PointData) -> f64 {
        let area = Area::Boxes(point.boxes.clone());
        let [x, y, z] = point.position;
        let cell = 0.05;
        let reach = (20.0 / cell) as i32;
        let mut inside = 0;
        for i in -reach..=reach {
            for k in -reach..=reach {
                let at = [x + f64::from(i) * cell, y + 0.1, z + f64::from(k) * cell];
                inside += usize::from(area.contains(at));
            }
        }
        inside as f64 * cell * cell
    }

    /// The boxes are read with their rotation the right way round: the
    /// footprints match the refs report's (`CaptureAreas.md` §2: Anubis A
    /// 171.2 m², Hanamura B 271.9, Nepal B 275.6, Lijiang C 249.9, the
    /// last four boxes turned in 45° steps), and every point holds its
    /// objective's position.
    #[test]
    #[ignore = "requires the 1.74 game data (LUCY_GAME_DIR)"]
    fn the_capture_areas_have_the_reported_footprints() {
        let data = data();
        for (map, mode, order, expected) in [
            (ANUBIS, ASSAULT, 0, 171.2),
            (HANAMURA, ASSAULT, 1, 271.9),
            (NEPAL, CONTROL, 1, 275.6),
            (LIJIANG, CONTROL, 2, 249.9),
        ] {
            let game = data.game_map(map, mode);
            let objectives = data.objectives.map(&game).unwrap();
            let objective = game
                .objectives
                .iter()
                .find(|objective| {
                    objective.order == order
                        && matches!(
                            objective.kind,
                            ObjectiveKind::Point | ObjectiveKind::ControlPoint
                        )
                })
                .unwrap();
            let point = objectives.point(objective.placeable).unwrap();
            let found = footprint(point);
            assert!(
                (found - expected).abs() < 0.01 * expected,
                "map {map:X} objective {order}: {found} m², expected {expected}"
            );
            for point in &objectives.points {
                assert!(Area::Boxes(point.boxes.clone()).contains(point.position));
            }
        }
    }

    /// The flows of the install's maps find their points: Nepal's Control
    /// and Black Forest's Elimination. (The sided modes' clocks are
    /// `0F4A`'s, which the flow follows.)
    #[test]
    #[ignore = "requires the 1.74 game data (LUCY_GAME_DIR)"]
    fn the_install_maps_start_their_flows() {
        let data = data();
        let path = lucy_testkit::runtime_dir().join("data");
        let graphs = GraphStore::load_runtime(&path, "game_graphs_174.json.gz").unwrap();
        let values = ModeGraphValues::read(&graphs).unwrap();
        let rules = ModeRulesData::load(&graphs).unwrap();
        for (map, mode) in [(NEPAL, CONTROL), (BLACK_FOREST, ELIMINATION)] {
            let game = data.game_map(map, mode);
            let objectives = data.objectives.map(&game).unwrap();
            let rules = rules.rules(graphs.rulesets(), mode).unwrap();
            let mut flow = MatchFlow::new(&game, values, rules, objectives, Timers::default())
                .unwrap_or_else(|| panic!("map {map:X} mode {mode:X}"));
            flow.start();
            for _ in 0..80 * 60 {
                flow.advance(1.0 / 60.0, &[]);
            }
            assert_eq!(flow.phase(), crate::match_flow::Phase::Round, "{map:X}");
        }
    }
}
