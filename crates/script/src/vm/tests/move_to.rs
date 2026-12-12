//! Native kind1 target addressing and authored victim-state regressions.

use super::*;

const TARGET: u32 = 0xa000_0201;

struct MoveWorld {
    target: Option<expr::EntityTransform>,
    velocity: Option<[f64; 3]>,
}

impl World for MoveWorld {
    fn unknowns(&self) -> Unknowns {
        Unknowns::Tolerate
    }

    fn entity_transform(
        &self,
        site: Site,
        entity: u32,
        bone: Option<u32>,
        hardpoint: Option<u64>,
    ) -> Option<expr::EntityTransform> {
        assert_eq!((bone, hardpoint), (None, None));
        if entity == site.entity {
            Some(expr::EntityTransform::IDENTITY)
        } else if entity == TARGET {
            self.target
        } else {
            None
        }
    }

    fn entity_position(&self, site: Site, entity: u32) -> Option<[f64; 3]> {
        self.entity_transform(site, entity, None, None)
            .map(|frame| frame.translation)
    }

    fn entity_facing(&self, site: Site, entity: u32) -> Option<[i32; 2]> {
        self.entity_position(site, entity).map(|_| [0, 0])
    }

    fn entity_velocity(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
        (entity == TARGET).then_some(self.velocity).flatten()
    }

    fn body_scale(&mut self, site: Site, entity: u32, _value: &Value) -> Option<f64> {
        self.entity_position(site, entity).map(|_| 1.0)
    }

    fn body_radius(&self, site: Site, entity: u32) -> Option<f64> {
        self.entity_position(site, entity).map(|_| 0.5)
    }

    fn eye(&self, site: Site, entity: u32) -> Option<([f64; 3], [i32; 2])> {
        let [x, y, z] = self.entity_position(site, entity)?;
        Some(([x, y + 2.0, z], [0, 0]))
    }
}

fn active_rows(component: &mut Component) -> Vec<MoveRequest> {
    // Frame 0 delivers held rows without consuming a retired one.
    let mut rows = component.take_move_requests(0);
    rows.retain(|row| row.end_frame.is_none());
    rows
}

fn destination(component: &mut Component, state: u16) -> [f64; 3] {
    let request = active_rows(component)
        .into_iter()
        .find(|request| request.raw_state == state)
        .unwrap();
    let Behaviour::MoveTo(block) = request.params else {
        panic!("kind1")
    };
    block.destination
}

#[test]
fn root_entity_frames_accept_zero_bones_without_a_model_catalog() {
    struct RootWorld;
    impl World for RootWorld {
        fn entity_position(&self, _site: Site, entity: u32) -> Option<[f64; 3]> {
            (entity == TARGET).then_some([3.0, 4.0, 5.0])
        }
        fn entity_facing(&self, _site: Site, entity: u32) -> Option<[i32; 2]> {
            (entity == TARGET).then_some([0, 0])
        }
    }
    impl expr::Context for RootWorld {
        fn entity_position(&mut self, entity: u32) -> Option<[f64; 3]> {
            (entity == TARGET).then_some([3.0, 4.0, 5.0])
        }
        fn entity_facing(&mut self, entity: u32) -> Option<[i32; 2]> {
            (entity == TARGET).then_some([0, 0])
        }
    }
    let mut world = RootWorld;
    let site = Site {
        entity: TARGET,
        instance: 1,
        graph: 42,
        node: None,
    };
    let root = expr::EntityTransform {
        translation: [3.0, 4.0, 5.0],
        ..expr::EntityTransform::IDENTITY
    };
    for bone in [None, Some(0)] {
        assert_eq!(
            World::entity_transform(&world, site, TARGET, bone, None),
            Some(root)
        );
        assert_eq!(
            expr::Context::entity_transform(&mut world, TARGET, bone, None),
            Some(root)
        );
    }
    for (bone, hardpoint) in [
        (Some(1), None),
        (None, Some(0x0dc0_0000_0000_0001)),
        (Some(0), Some(0x0dc0_0000_0000_0001)),
    ] {
        assert_eq!(
            World::entity_transform(&world, site, TARGET, bone, hardpoint),
            None
        );
        assert_eq!(
            expr::Context::entity_transform(&mut world, TARGET, bone, hardpoint),
            None
        );
    }
}

#[test]
fn entity_move_to_tracks_live_targets_and_retains_a_disappeared_target_until_cancel() {
    let fixture = external_state_fixture(
        "STUStatescriptStateMoveTo",
        json!({
            "m_B060F688":1, "m_destinationEntity":var(40,false),
            "m_865F3D01":{"$":"STUConfigVarVec3","m_value":{"X":1,"Y":2,"Z":3}},
            "m_speed":{"$":"STUConfigVarFloat","m_value":40},
        }),
    );
    let mut world = MoveWorld {
        target: Some(expr::EntityTransform {
            translation: [10.0, 0.0, 0.0],
            ..expr::EntityTransform::IDENTITY
        }),
        velocity: None,
    };
    let mut component = start(fixture.clone(), 100, &mut world);
    component
        .set_instance_variable(1, 40, Value::Entity(TARGET), &mut world)
        .unwrap();
    component.begin_state(1, 0, &mut world).unwrap();
    assert_eq!(destination(&mut component, 0), [11.0, 2.0, 3.0]);
    world.target.as_mut().unwrap().translation = [20.0, 4.0, 0.0];
    component.advance_frame(101, &mut world).unwrap();
    assert_eq!(destination(&mut component, 0), [21.0, 6.0, 3.0]);
    assert_eq!(active_rows(&mut component)[0].activation, 1);
    world.target = None;
    component.advance_frame(102, &mut world).unwrap();
    assert_eq!(destination(&mut component, 0), [21.0, 6.0, 3.0]);
    component.end_state(1, 0, false, &mut world).unwrap();
    assert!(active_rows(&mut component).is_empty());
    assert!(!component.has_move_requests());
    assert_eq!(
        component.snapshot().unwrap().variables[&101],
        Value::Integer(3)
    );
    // Invalid entity addresses the world. A valid handle already absent at
    // begin also leaves B47E00's input unchanged; neither is an active no-op.
    for entity in [0, 0x1fff_ffff, TARGET] {
        let mut component = start(fixture.clone(), 100, &mut world);
        component
            .set_instance_variable(1, 40, Value::Entity(entity), &mut world)
            .unwrap();
        component.begin_state(1, 0, &mut world).unwrap();
        assert_eq!(destination(&mut component, 0), [1.0, 2.0, 3.0]);
        assert!(component.has_move_requests());
        component.finish_move(1, 0, true, 0, &mut world).unwrap();
        component.advance_frame(101, &mut world).unwrap();
        assert!(active_rows(&mut component).is_empty());
        assert!(!component.has_move_requests());
        assert_eq!(
            component.snapshot().unwrap().variables[&101],
            Value::Integer(2)
        );
    }
}

#[test]
fn move_to_refreshes_authored_points_and_predicts_only_known_target_velocity() {
    let fixture = external_state_fixture(
        "STUStatescriptStateMoveTo",
        json!({
            "m_B060F688":0, "m_destinationEntity":var(40,false),
            "m_84D349FB":{"$":"STUConfigVarBool","m_value":true},
            "m_865F3D01":var(600,false),
            "m_speed":{"$":"STUConfigVarFloat","m_value":40},
        }),
    );
    let mut world = MoveWorld {
        target: Some(expr::EntityTransform::IDENTITY),
        velocity: Some([2.0, 0.0, 0.0]),
    };
    let mut component = start(fixture, 100, &mut world);
    component
        .set_instance_variable(1, 40, Value::Entity(TARGET), &mut world)
        .unwrap();
    component
        .set_instance_variable(1, 600, Value::Vector([1.0, 0.0, 0.0]), &mut world)
        .unwrap();
    component.begin_state(1, 0, &mut world).unwrap();
    let expected = f64::from(1.0_f32 + 2.0_f32 * 0.016_f32);
    assert_eq!(destination(&mut component, 0), [expected, 0.0, 0.0]);
    component
        .set_instance_variable(1, 40, Value::Entity(0), &mut world)
        .unwrap();
    component
        .set_instance_variable(1, 600, Value::Vector([5.0, 6.0, 7.0]), &mut world)
        .unwrap();
    component.advance_frame(101, &mut world).unwrap();
    assert_eq!(destination(&mut component, 0), [5.0, 6.0, 7.0]);
    assert_eq!(active_rows(&mut component)[0].activation, 1);
}

#[test]
fn entity_move_to_clips_only_backward_local_target_velocity() {
    let fixture = external_state_fixture(
        "STUStatescriptStateMoveTo",
        json!({
            "m_destinationEntity":var(40,false),
            "m_B769BC47":{"$":"STUConfigVarBool","m_value":true},
            "m_865F3D01":{"$":"STUConfigVarVec3","m_value":{"X":0,"Y":0,"Z":1}},
            "m_speed":{"$":"STUConfigVarFloat","m_value":40},
        }),
    );
    let mut world = MoveWorld {
        target: Some(expr::EntityTransform {
            rows: [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
            translation: [0.0; 3],
        }),
        velocity: Some([-2.0, 0.0, 0.0]),
    };
    let mut component = start(fixture, 100, &mut world);
    component
        .set_instance_variable(1, 40, Value::Entity(TARGET), &mut world)
        .unwrap();
    component.begin_state(1, 0, &mut world).unwrap();
    assert_eq!(destination(&mut component, 0), [1.0, 0.0, 0.0]);
    world.velocity = Some([2.0, 0.0, 0.0]);
    component.advance_frame(101, &mut world).unwrap();
    assert_eq!(
        destination(&mut component, 0),
        [f64::from(1.0_f32 + 2.0_f32 * 0.016_f32), 0.0, 0.0]
    );
}

#[test]
fn entity_move_to_reads_raw_bone_assets_and_falls_back_only_at_the_native_state() {
    struct BoneWorld {
        bone: Option<u32>,
        missing: bool,
    }
    impl World for BoneWorld {
        fn entity_transform(
            &self,
            _site: Site,
            entity: u32,
            bone: Option<u32>,
            hardpoint: Option<u64>,
        ) -> Option<expr::EntityTransform> {
            assert_eq!((entity, hardpoint), (TARGET, None));
            let translation = if let Some(bone) = bone {
                assert_eq!(Some(bone), self.bone);
                if self.missing {
                    return None;
                }
                [4.0, 5.0, 6.0]
            } else {
                [10.0, 20.0, 30.0]
            };
            Some(expr::EntityTransform {
                translation,
                ..expr::EntityTransform::IDENTITY
            })
        }
    }
    let fixture = external_state_fixture(
        "STUStatescriptStateMoveTo",
        json!({
            "m_destinationEntity":var(40,false), "m_destinationBone":var(41,false),
            "m_865F3D01":{"$":"STUConfigVarVec3","m_value":{"X":0,"Y":0,"Z":0}},
            "m_speed":{"$":"STUConfigVarFloat","m_value":40},
        }),
    );
    for (asset, bone, missing, expected) in [
        (0x0880_0000_0000_1234, Some(0x1234), false, [4.0, 5.0, 6.0]),
        (0x0880_0000_0000_0000, None, false, [10.0, 20.0, 30.0]),
        (
            0x0880_0000_0000_1234,
            Some(0x1234),
            true,
            [10.0, 20.0, 30.0],
        ),
    ] {
        let mut world = BoneWorld { bone, missing };
        let mut component = start(fixture.clone(), 100, &mut world);
        component
            .set_instance_variable(1, 40, Value::Entity(TARGET), &mut world)
            .unwrap();
        component
            .set_instance_variable(1, 41, Value::Asset(asset), &mut world)
            .unwrap();
        component.begin_state(1, 0, &mut world).unwrap();
        assert_eq!(destination(&mut component, 0), expected);
    }
}

#[test]
#[ignore = "requires a derived 1.74 graph bundle"]
fn authored_hook_and_halt_native_states_produce_kind1_and_release_it_on_completion() {
    let data = lucy_testkit::runtime_dir().join("data");
    let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
    for (graph, state, expected) in [(0x01c9, 0, [10.0, 0.0, 2.0]), (0x0cce, 2, [9.0, 0.0, 0.0])] {
        let mut world = MoveWorld {
            target: Some(expr::EntityTransform {
                translation: [10.0, 0.0, 0.0],
                ..expr::EntityTransform::IDENTITY
            }),
            velocity: None,
        };
        let mut root = Root::new(1, graph);
        root.variables = Variables::from([
            (40, Value::Entity(TARGET)),
            (41, Value::Entity(TARGET)),
            (431, Value::Vector([10.0, 0.0, 0.0])),
            (9482, Value::Vector([0.0, 0.0, 1.0])),
            (9424, Value::Float(0.0)),
            (10535, Value::Float(2.0)),
        ]);
        let mut component = Component::start(
            Arc::clone(&graphs),
            0xa000_0101,
            Variables::new(),
            vec![root],
            100,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.begin_state(1, state, &mut world).unwrap();
        assert_eq!(
            destination(&mut component, state),
            expected,
            "graph {graph:04X}"
        );
        component
            .finish_move(1, state, true, 0, &mut world)
            .unwrap();
        component.advance_frame(101, &mut world).unwrap();
        assert!(
            !active_rows(&mut component)
                .iter()
                .any(|request| request.raw_state == state)
        );
        assert!(
            component
                .snapshot()
                .unwrap()
                .instances
                .get(&1)
                .is_none_or(|instance| instance
                    .states
                    .get(&state)
                    .is_none_or(|state| !state.active))
        );
    }
}
