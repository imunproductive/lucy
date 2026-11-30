use serde_json::json;

/// These shapes live in the model-query list, not in the static physics
/// parts. The old static-only extractor omitted every one of them.
#[test]
#[ignore = "requires the Overwatch 1.74 install"]
fn barriers_keep_their_authored_meshes_spheres_and_relation_receivers() {
    let models = lucy_testkit::runtime_json("data/game_spawn_geometry_174.json");
    for (definition, vertices, triangles) in
        [("011A", 98, 192), ("2284", 68, 132), ("2D25", 62, 120)]
    {
        let model = &models[format!("0x040000000000{definition}")];
        let part = model["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["category"] == 0 && part["kind"] == "mesh")
            .unwrap();
        assert_eq!(part["vertices"].as_array().unwrap().len(), vertices);
        assert_eq!(part["triangles"].as_array().unwrap().len(), triangles);
    }
    for (definition, radius) in [("13F4", 1.5), ("03DA", 1.5), ("01C3", 5.0)] {
        let model = &models[format!("0x040000000000{definition}")];
        let part = model["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["category"] == 0)
            .unwrap();
        assert_eq!(part["kind"], "sphere");
        assert_eq!(part["center"], json!([0.0, 0.0, 0.0]));
        assert_eq!(part["radius"], radius);
    }
    for definition in ["011A", "2284", "2D25", "13F4", "03DA", "01C3"] {
        let receiver = &models[format!("0x040000000000{definition}")]["receiver"];
        assert_eq!(receiver["asset"], "0x0E9000000000002A");
        assert_eq!(receiver["result_a"], 0);
        assert_eq!(receiver["result_b"], 7);
    }
}
