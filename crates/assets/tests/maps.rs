//! The map derivations (`game_maps`, `ai_spawners`, the collision caches)
//! against the runtime pack.

use lucy_assets::{DERIVATIONS, Difference, Install, diff};

#[path = "support/collision_legacy.rs"]
mod collision_legacy;

fn check(name: &str) {
    let install = Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
    let pack = lucy_testkit::oracle_pack();
    let derivation = DERIVATIONS
        .iter()
        .find(|derivation| derivation.name == name)
        .unwrap_or_else(|| panic!("no derivation {name}"));
    let outputs = (derivation.derive)(&install, &pack).unwrap();
    assert!(!outputs.is_empty());
    for output in outputs {
        let found = diff(&output, &pack).unwrap();
        assert_eq!(found, Difference::Same, "{}", output.path);
    }
}

/// Known difference: the PvE missions' start markers (entities whose only
/// team tag is 0x310, without the spawn component) are spawns now (upstream
/// kjs `08561fe4`): Junkenstein's Revenge `6C9` has 6, King's Row
/// (Uprising) `6FE` and Rialto (Retribution) `79F` 4 each, all team 0,
/// where the pack (Python's extractor) has none. The rest is the pack's.
#[test]
#[ignore = "requires an Overwatch 1.74 install and a runtime pack (just test-assets <install> <pack>)"]
fn game_maps_matches_the_pack() {
    use lucy_assets::Output;
    use serde_json::{Value, json};

    let install = Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
    let pack = lucy_testkit::oracle_pack();
    let derivation = DERIVATIONS
        .iter()
        .find(|derivation| derivation.name == "game_maps")
        .unwrap();
    let outputs = (derivation.derive)(&install, &pack).unwrap();
    assert_eq!(outputs.len(), 1);
    let output = &outputs[0];
    let mut derived: Value = serde_json::from_slice(&output.bytes).unwrap();
    for (map, starts) in [
        ("0x08000000000006C9", 6),
        ("0x08000000000006FE", 4),
        ("0x080000000000079F", 4),
    ] {
        let spawns = derived[map]["spawns"].take();
        let spawns = spawns.as_array().unwrap();
        assert_eq!(spawns.len(), starts, "{map}");
        assert!(spawns.iter().all(|spawn| spawn["team"] == 0), "{map}");
        derived[map]["spawns"] = json!([]);
    }
    let without_starts = Output {
        path: output.path.clone(),
        bytes: serde_json::to_vec(&derived).unwrap(),
    };
    // The pack's `mirrored` lists went in af71e54 (stage A: the server
    // placeables are in `game_map_areas` now); compare without them.
    let mut oracle: Value =
        serde_json::from_slice(&std::fs::read(pack.join(&output.path)).unwrap()).unwrap();
    for map in oracle.as_object_mut().unwrap().values_mut() {
        map.as_object_mut().unwrap().remove("mirrored");
    }
    let stripped = std::env::temp_dir().join(format!("lucy-game-maps-{}", std::process::id()));
    let file = stripped.join(&output.path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, serde_json::to_vec(&oracle).unwrap()).unwrap();
    let found = diff(&without_starts, &stripped).unwrap();
    std::fs::remove_dir_all(&stripped).unwrap();
    assert_eq!(found, Difference::Same);
}

#[test]
#[ignore = "requires an Overwatch 1.74 install and a runtime pack (just test-assets <install> <pack>)"]
fn ai_spawners_matches_the_pack() {
    check("ai_spawners");
}

/// The Practice Range's collision cache against the pack's `0688.col`.
///
/// Known difference: the pack's cache came from a prop catalogue whose tool
/// couldn't read models stored inside bundles, so it lacks the Practice
/// Range's definitions 049A to 049F (models 1391 to 1396). Their models have
/// no static shape that stops the mover. Two further empty entries now
/// distinguish authored looks: model 0B2E has looks 0B9B/17AC, model 118E
/// has 1469/17B3. Each has exactly one motion-0 hull with holder
/// m_B4D8D9BB = 0 (native category 0x100, excluded by the mover), so it
/// enters the catalogue without kept static geometry: 41 versus 33
/// models and eight empty extras. New solid flags, absent from the old
/// format, are projected out on both sides. The one mesh material
/// override absent from the old extractor is asserted explicitly below;
/// all geometric/header/placement comparisons remain exact.
///
/// Known difference since format 9: the props that break aren't in the
/// cache (`game_map_breakables` has them). On the Range those are the 7 of
/// definition 04D0, 2 of 0572 and 3 of 04AB, and their models 10C6, 1104
/// and 1102, which nothing else on it has: 12 placements and 3 models fewer.
#[test]
#[ignore = "requires an Overwatch 1.74 install and a runtime pack (just test-assets <install> <pack>)"]
fn collision_matches_the_pack() {
    use lucy_physics::collision::cache::read_cache;

    let install = Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
    let pack = lucy_testkit::oracle_pack();
    let derivation = DERIVATIONS
        .iter()
        .find(|derivation| derivation.name == "collision")
        .unwrap();
    let outputs = (derivation.derive)(&install, &pack).unwrap();
    assert_eq!(outputs.len(), 1);
    let output = &outputs[0];
    assert_eq!(output.path, "collision/0688.col");
    assert_eq!(
        diff(output, &pack).unwrap(),
        Difference::Differs("bytes".into())
    );

    let derived = collision_legacy::Geometry::from(read_cache(output.bytes.as_slice()).unwrap());
    let mut oracle = collision_legacy::read(&std::fs::read(pack.join(&output.path)).unwrap());
    let mut header = derived.header.clone();
    assert_eq!((header.models, oracle.header.models), (38, 33));
    header.models = oracle.header.models;
    assert_eq!((header.placements, oracle.header.placements), (163, 175));
    header.placements = oracle.header.placements;
    let props = header.source.insert("props".into(), 175.into());
    assert_eq!(props, Some(163.into()));
    assert_eq!(header, oracle.header);
    assert_eq!(derived.meshes, oracle.meshes);
    assert_eq!(derived.hulls, oracle.hulls);
    // Definition 25DB/placeable 498: model 1076, look 131E. Its first
    // mesh has 44 native records {material 0x8000, flags 0, mask 0x189F}.
    // MDLC slot 0 = 93396BA299BA1273; that identifier in the effective
    // look binds material 0E000000000008A5. AA60950 replaces all 44 query
    // highwords with that compiled material's word+56, which is 1.
    // The legacy extractor kept the raw zeros instead. Assert them
    // before applying this independently authored expected correction;
    // no v7 output supplies expected metadata, and no field is ignored.
    let material = install.raw(0x0E00_0000_0000_08A5).unwrap();
    assert_eq!(&material[56..58], &1u16.to_le_bytes());
    assert_eq!(oracle.models[31].len(), 1);
    let collision_legacy::Shape::Mesh { mesh, .. } = &mut oracle.models[31][0] else {
        panic!("the legacy model 1076 is a mesh");
    };
    assert_eq!(mesh.triangles.len(), 44);
    for triangle in &mut mesh.triangles {
        assert_eq!(triangle.surface, 0);
        triangle.surface = 1;
    }
    let breaks: Vec<_> = oracle
        .models
        .iter()
        .map(|model| !derived.models.contains(model))
        .collect();
    let broken: Vec<_> = (0..breaks.len())
        .filter(|&model| breaks[model])
        .map(|model| {
            let of = oracle.placements.iter().map(|placed| placed.model as usize);
            of.filter(|&placed| placed == model).count()
        })
        .collect();
    assert_eq!(broken, [7, 2, 3]);
    oracle
        .placements
        .retain(|placement| !breaks[placement.model as usize]);
    for placement in &mut oracle.placements {
        let before = &breaks[..placement.model as usize];
        placement.model -= before.iter().filter(|&&breaks| breaks).count() as u32;
    }
    let mut each = breaks.iter();
    oracle.models.retain(|_| !each.next().unwrap());
    // The rest of the oracle's models are the derived ones without eight
    // empty ones.
    let mut number = Vec::new();
    let mut extra = 0;
    let mut next = 0;
    for model in &derived.models {
        if oracle.models.get(next) == Some(model) {
            number.push(Some(next as u32));
            next += 1;
        } else {
            assert!(
                model.is_empty(),
                "a derived model the pack lacks has shapes"
            );
            number.push(None);
            extra += 1;
        }
    }
    assert_eq!((next, extra), (oracle.models.len(), 8));
    let mut placements = derived.placements.clone();
    for placement in &mut placements {
        placement.model = number[placement.model as usize].expect("placed models have shapes");
    }
    assert_eq!(placements, oracle.placements);
}

/// The game modes' identifiers, the part of `collision_props_174.json` the
/// server reads. Known difference: the derived file has only `_source` and
/// `modes`; the pack's also has the storage keys of the maps' ENTITY chunks
/// and of the prop models and the prop definitions, which the manifests and
/// the props rule replace.
#[test]
#[ignore = "requires an Overwatch 1.74 install and a runtime pack (just test-assets <install> <pack>)"]
fn collision_props_matches_the_pack() {
    let install = Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
    let pack = lucy_testkit::oracle_pack();
    let derivation = DERIVATIONS
        .iter()
        .find(|derivation| derivation.name == "collision_props")
        .unwrap();
    let outputs = (derivation.derive)(&install, &pack).unwrap();
    assert_eq!(outputs.len(), 1);
    let derived: serde_json::Value = serde_json::from_slice(&outputs[0].bytes).unwrap();
    let oracle: serde_json::Value =
        serde_json::from_slice(&std::fs::read(pack.join(&outputs[0].path)).unwrap()).unwrap();
    let keys = |value: &serde_json::Value| {
        value
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&derived), ["_source", "modes"]);
    assert_eq!(
        keys(&oracle),
        ["_source", "maps", "defs", "models", "modes"]
    );
    assert_eq!(derived["modes"], oracle["modes"]);
}
