use super::super::placement_probes::{probe_extents, probe_heights};
use super::*;

#[test]
fn opposed_extent_rays_keep_separate_minimum_and_maximum_distances() {
    let fractions = [
        Some(0.25),
        None,
        Some(0.5),
        Some(0.75),
        Some(0.5),
        Some(0.5),
        None,
        Some(0.25),
    ];
    let mut rays = Vec::new();
    let result = probe_extents(
        [10.0, 20.0, 30.0],
        [0.0, 0.0, 1.0],
        0.5,
        4.0,
        4,
        |start, end| {
            let fraction = fractions[rays.len()];
            rays.push((start, end));
            Some(fraction)
        },
    )
    .unwrap();
    assert_eq!(result, [1.0, 4.0, 1.0, 4.0]);
    assert_eq!(rays.len(), 8);
    for sample in 0..4 {
        let start = [10.0, 20.5 + sample as f32 * 0.875, 30.0];
        assert_eq!(rays[sample], (start, [10.0, start[1], 34.0]));
        assert_eq!(rays[sample + 4], (start, [10.0, start[1], 26.0]));
    }
}

#[test]
fn five_height_rays_use_world_axes_and_native_fraction_times_upper() {
    let fractions = [Some(0.5), Some(0.25), None, Some(0.75), Some(0.5)];
    let mut rays = Vec::new();
    let result = probe_heights([10.0, 20.0, 30.0], 2.0, -1.0, 3.0, |start, end| {
        let fraction = fractions[rays.len()];
        rays.push((start, end));
        Some(fraction)
    })
    .unwrap();
    // .25 * 3 = .75. Using the interpolated world height (-1 + .25*4)
    // would incorrectly produce zero, changing authored pillar conditions.
    assert_eq!(result, [0.75, 3.0, 0.0, 0.0]);
    assert_eq!(
        rays,
        [
            ([10.0, 19.0, 30.0], [10.0, 23.0, 30.0]),
            ([11.0, 19.0, 30.0], [11.0, 23.0, 30.0]),
            ([9.0, 19.0, 30.0], [9.0, 23.0, 30.0]),
            ([10.0, 19.0, 31.0], [10.0, 23.0, 31.0]),
            ([10.0, 19.0, 29.0], [10.0, 23.0, 29.0]),
        ]
    );
}

#[test]
fn all_obstructed_height_rays_do_not_default_to_the_unobstructed_upper() {
    let mut sample = 0;
    let result = probe_heights([0.0; 3], 1.0, 0.5, 3.5, |_, _| {
        sample += 1;
        Some(Some(0.25))
    });
    assert_eq!(sample, 5);
    assert_eq!(result, Some([0.875, 0.875, 0.0, 0.0]));
}

#[test]
fn unavailable_query_is_not_a_miss_or_a_successful_probe() {
    assert_eq!(
        probe_extents([0.0; 3], [1.0, 0.0, 0.0], 0.5, 2.0, 4, |_, _| None),
        None
    );
    assert_eq!(probe_heights([0.0; 3], 1.0, 0.5, 3.5, |_, _| None), None);
    // A genuine miss remains a usable measurement with the authored range.
    assert_eq!(
        probe_heights([0.0; 3], 1.0, 0.5, 3.5, |_, _| Some(None)),
        Some([3.5, 3.5, 0.0, 0.0])
    );
}

#[test]
fn empty_extent_sampling_retains_native_clamped_range() {
    let mut queried = false;
    let result = probe_extents([0.0; 3], [1.0, 0.0, 0.0], -1.0, -2.0, 0, |_, _| {
        queried = true;
        Some(None)
    });
    assert!(!queried);
    assert_eq!(result, Some([0.004; 4]));
}

/// Completion ends the preview scope before its on-End action reads the
/// measurement, just as 0622 does before its pillar PlayScripts. Ordinary
/// cancellation must still reveal the original base rather than bake.
#[test]
fn successful_probe_input_latches_before_scope_end_but_cancel_does_not() {
    #[derive(Debug)]
    struct ClearMap;
    impl World for ClearMap {
        fn map_rays(&self) -> Option<&dyn MapRays> {
            Some(self)
        }
    }
    impl MapRays for ClearMap {
        fn cast(
            &self,
            _: Option<u32>,
            _: [f64; 3],
            _: [f64; 3],
            _: f64,
            _: Option<u64>,
        ) -> Option<Option<MapHit>> {
            Some(None)
        }
        fn meets_bodies(&self, _: Option<u64>) -> bool {
            false
        }
        fn map_mask(&self, _: Option<u64>) -> u16 {
            u16::MAX
        }
        fn body_mask(&self, _: Option<u64>) -> u16 {
            u16::MAX
        }
        fn placement_cast(
            &self,
            _: &super::super::placement::PlacementCast<'_>,
        ) -> Option<Option<super::super::placement::PlacementHit>> {
            Some(None)
        }
    }
    for (class, output, expected) in [
        ("STU_6C7C71D8", "m_182435FB", 3.0),
        ("STU_41484EE1", "m_179FED70", 4.0),
    ] {
        for complete in [false, true] {
            let mut probe = json!({
                "m_FE7D7AE1":{"$":"STUConfigVarFloat","m_value":0.5},
                "m_AB733228":{"$":"STUConfigVarFloat","m_value":4.0},
                "m_9B77AA38":plug(&[(1,ABORT_PLUG)],&[]),
            });
            probe[output] = var(20, false);
            if class == "STU_6C7C71D8" {
                probe["m_8CAE4EBD"] = json!({"$":"STUConfigVarFloat","m_value":3.0});
                probe["m_692B766F"] = json!({"$":"STUConfigVarInt","m_value":4});
            }
            let message = |position, target, input| {
                node(
                    position,
                    "STUStatescriptEntryGameMessage",
                    None,
                    json!({
                        "m_gameMessage":{"m_gameMessage":format!("0x024000000000{position:04X}")},
                        "m_outPlug":plug(&[(target,input)],&[]),
                    }),
                )
            };
            let graphs = store(vec![graph(
                42,
                vec![
                    entry(&[(1, "m_beginPlug")]),
                    node(
                        1,
                        "STUStatescriptState",
                        Some(0),
                        json!({
                            "m_subgraphPlug":plug(&[(2,"m_beginPlug")],&[1]),
                            "m_onEndPlug":plug(&[(5,"m_inPlug")],&[]),
                        }),
                    ),
                    node(2, class, Some(1), probe),
                    message(3, 2, "m_C721B06C"),
                    message(4, 1, ABORT_PLUG),
                    node(
                        5,
                        "STUStatescriptActionSetVar",
                        None,
                        json!({
                            "m_out_Var":var(30,false), "m_value":var(20,false),
                        }),
                    ),
                ],
                json!([1, 2]),
                json!([0, 3, 4]),
            )]);
            let mut root = Root::new(1, 42);
            root.variables.insert(20, Value::Float(17.0));
            let mut world = ClearMap;
            let mut component = Component::start(
                Arc::new(graphs),
                42,
                Variables::new(),
                vec![root],
                0,
                &mut world,
                MAX_INIT_WORK,
            )
            .unwrap();
            component.advance_frame(1, &mut world).unwrap();
            let snapshot = component.snapshot().unwrap();
            assert_eq!(snapshot.resolved_bindings[&(1, 20)], Value::Float(expected));
            assert_eq!(snapshot.instances[&1].variables[&20], Value::Float(17.0));
            component
                .queue_message(
                    1,
                    0x0240_0000_0000_0000 | if complete { 3 } else { 4 },
                    Variables::new(),
                )
                .unwrap();
            component.run_now(&mut world).unwrap();
            let snapshot = component.snapshot().unwrap();
            let expected = Value::Float(if complete { expected } else { 17.0 });
            assert_eq!(snapshot.instances[&1].variables[&20], expected);
            assert_eq!(snapshot.instances[&1].variables[&30], expected);
            assert!(!snapshot.resolved_bindings.contains_key(&(1, 20)));
        }
    }
}
