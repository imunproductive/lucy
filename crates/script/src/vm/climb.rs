//! Native movement blocks and output callbacks for the retail wall/ledge states.
use super::*;
use lucy_physics::mover::{
    ledge::Ledge,
    wall_climb::{Profile, WallClimb},
};

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    fn climb_number(
        &mut self,
        key: StateKey,
        node: &Node,
        object: &Json,
        name: &str,
    ) -> Option<f32> {
        self.movement_number(key.instance, node, field(object, name), 0.0)
            .map(|v| v as f32)
    }
    fn climb_bool(
        &mut self,
        key: StateKey,
        node: &Node,
        object: &Json,
        name: &str,
    ) -> Option<bool> {
        let config = field(object, name);
        if config.is_null() {
            Some(false)
        } else {
            self.evaluate(key.instance, node, config, None)
                .map(|v| truthy(&v))
        }
    }
    fn climb_vector(
        &mut self,
        key: StateKey,
        node: &Node,
        object: &Json,
        name: &str,
    ) -> Option<[f32; 3]> {
        let config = field(object, name);
        if config.is_null() {
            return Some([0.0; 3]);
        }
        match self.evaluate(key.instance, node, config, None)? {
            // C39EE0 passes the zero vector to AA821B0 for both previous
            // contact inputs. An uninitialized dynamic variable is null,
            // not an unsupported vector: Lucio's 0263 has no previous wall
            // normal/point before its first ride.
            Value::Null => Some([0.0; 3]),
            Value::Vector(v) => Some(v.map(|v| v as f32)),
            _ => {
                self.report(
                    self.site(key.instance, node),
                    Issue::UnsupportedField("climb vector"),
                );
                None
            }
        }
    }

    pub(super) fn begin_climb(
        &mut self,
        key: StateKey,
        node: &Node,
        ledge: bool,
    ) -> Result<(), InitFault> {
        let f = &node.fields;
        let radians = 0.017_453_292f32;
        let cosine = |value: f32| f64::from((value * radians).abs()).cos() as f32;
        let behaviour = if ledge {
            let names = [
                "m_3D8D7099",
                "m_BC8CFAF7",
                "m_0495F9E1",
                "m_94554C04",
                "m_70E47D79",
                "m_E7146E0B",
                "m_4E3BB2CE",
            ];
            let values = names.map(|name| self.climb_number(key, node, f, name));
            let [
                Some(angle),
                Some(reach),
                Some(wall),
                Some(low),
                Some(high),
                Some(inset),
                Some(speed),
            ] = values
            else {
                return Ok(());
            };
            let angle = angle * radians;
            Behaviour::Ledge(Ledge {
                angle: angle + angle,
                facing_cosine: f64::from(angle).cos() as f32,
                reach,
                wall_cosine: cosine(wall),
                low,
                high: high.max(low),
                inset,
                speed: speed.max(0.1),
            })
        } else {
            let rows = array_field(f, "m_82B8DE3B");
            let [row] = rows else {
                self.report(
                    self.site(key.instance, node),
                    Issue::UnsupportedField("climb profile count"),
                );
                return Ok(());
            };
            let identifier = match self.evaluate(key.instance, node, field(row, "m_A9EFE4DD"), None)
            {
                Some(Value::Asset(id)) => id as u32,
                Some(Value::Null) => 0,
                _ => {
                    self.report(
                        self.site(key.instance, node),
                        Issue::UnsupportedField("climb profile identifier"),
                    );
                    return Ok(());
                }
            };
            let names = [
                "m_612CE3B3",
                "m_543725F7",
                "m_E0E2C915",
                "m_C6546C69",
                "m_52DA5C08",
                "m_82BF9656",
                "m_5B7874B5",
                "m_49138914",
                "m_21411EEE",
                "m_DF63D700",
                "m_7776FA89",
                "m_BA8C2F5D",
                "m_CE90CC52",
                "m_BC97C7BD",
            ];
            let values = names.map(|name| self.climb_number(key, node, row, name));
            let [
                Some(angle),
                Some(vertical),
                Some(horizontal),
                Some(startup),
                Some(ramp),
                Some(minimum_up),
                Some(slowdown),
                Some(seconds),
                Some(gravity_after),
                Some(slowdown_after),
                Some(correction),
                Some(bonus),
                Some(curve_distance),
                Some(curve_angle),
            ] = values
            else {
                return Ok(());
            };
            let angle = angle.min((179.996 - bonus.max(0.0)).max(0.0)).max(0.0);
            let half_angle = angle * radians + bonus.max(0.0) * radians;
            let Some(direction) = self.climb_vector(key, node, row, "m_408295AF") else {
                return Ok(());
            };
            let names = ["m_59ED78CF", "m_B29B96B2", "m_EBB5399F", "m_F60FB4F7"];
            let values = names.map(|name| self.climb_bool(key, node, row, name));
            let [
                Some(require_input),
                Some(allow_initial_opposed),
                Some(lock_side),
                Some(tangent),
            ] = values
            else {
                return Ok(());
            };
            let names = [
                "m_0495F9E1",
                "m_BC8CFAF7",
                "m_1190FA0E",
                "m_DA00FE9C",
                "m_CAEC4C29",
                "m_BB4909D2",
                "m_E83464F9",
                "m_4573AFA0",
            ];
            let values = names.map(|name| self.climb_number(key, node, f, name));
            let [
                Some(wall),
                Some(reach),
                Some(outer_reach),
                Some(minimum_speed),
                Some(facing),
                Some(extra_seconds),
                Some(repeat_distance),
                Some(repeat_angle),
            ] = values
            else {
                return Ok(());
            };
            let names = ["m_F9129CF7", "m_C2ED064C", "m_9B56D892", "m_D66A71D5"];
            let values = names.map(|name| self.climb_bool(key, node, f, name));
            let [
                Some(from_ground),
                Some(prevent_repeat),
                Some(scan_velocity),
                Some(input_direction),
            ] = values
            else {
                return Ok(());
            };
            let Some(previous_normal) = self.climb_vector(key, node, f, "m_4128E7C3") else {
                return Ok(());
            };
            let Some(previous_point) = self.climb_vector(key, node, f, "m_068B20CE") else {
                return Ok(());
            };
            let direction = lucy_physics::mover::wall_climb::normalize_direction(direction);
            Behaviour::WallClimb(WallClimb {
                profile: Profile {
                    identifier,
                    direction,
                    acceleration: [horizontal, vertical],
                    start_cosine: f64::from(half_angle).cos() as f32,
                    hold_cosine: f64::from(half_angle).cos() as f32,
                    half_angle,
                    startup,
                    ramp,
                    minimum_up,
                    slowdown_inverse: if slowdown > 0.004 {
                        1.0 / slowdown
                    } else {
                        0.0
                    },
                    seconds,
                    gravity_after,
                    slowdown_after,
                    correction_angle: correction * radians,
                    curve_distance,
                    curve_angle: curve_angle * radians,
                    require_input,
                    allow_initial_opposed,
                    lock_side,
                    tangent,
                },
                wall_cosine: cosine(wall),
                reach,
                outer_reach,
                minimum_speed,
                facing_cosine: cosine(facing),
                extra_seconds,
                from_ground,
                prevent_repeat,
                scan_velocity,
                input_direction,
                previous_normal,
                previous_point,
                repeat_distance_squared: repeat_distance * repeat_distance,
                repeat_angle: repeat_angle * radians,
            })
        };
        if !self.register_movement(key, node, behaviour) {
            return Ok(());
        }
        self.register_tick(key, self.machine.now_ms);
        self.update_climb(key, node, ledge)
    }

    /// C388E0 and C39A50 (the winning8C0750 calls C39A50 first; its
    /// remaining comp43/59 branch changes local mouse-look presentation).
    pub(super) fn update_climb(
        &mut self,
        key: StateKey,
        node: &Node,
        ledge: bool,
    ) -> Result<(), InitFault> {
        let Some(movement) = self.world.owner_movement(self.site(key.instance, node)) else {
            self.report(
                self.site(key.instance, node),
                Issue::UnsupportedField("owner climb movement"),
            );
            return Ok(());
        };
        let values = if ledge {
            let record = movement
                .nav_path
                .filter(|record| movement.flags & 0x20 != 0 && record.state == 1);
            let (point, heading, height) = record.map_or(([0.0; 3], 0.0, 0.0), |r| {
                let height = if r.count > 0 {
                    (r.ledge[1] - r.points[0][1]).max(0.0)
                } else {
                    0.0
                };
                (r.ledge, r.heading, height)
            });
            [
                ("m_EE855797", Value::Vector(point.map(f64::from))),
                ("m_DF4A5F82", Value::Float(heading.into())),
                ("m_B1AF1650", Value::Float(height.into())),
            ]
        } else {
            let record = movement.wall_climb.filter(|_| movement.flags & 0x80 != 0);
            let (normal, side, phase) =
                record.map_or(([0.0, 1.0, 0.0], 0, 1), |r| (r.normal, r.side, r.phase));
            [
                ("m_7F8E47ED", Value::Vector(normal.map(f64::from))),
                ("m_24680BA9", Value::Integer(side.into())),
                ("m_BA4F8248", Value::Integer(phase.into())),
            ]
        };
        for (name, value) in values {
            self.put(key.instance, node, name, value)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_wire::entity::{Movement, NAV_PATH, NavPathRecord, WALL_CLIMB, WallClimbRecord};

    struct TraversalWorld(Movement);
    impl World for TraversalWorld {
        fn owner_movement(&self, _: Site) -> Option<&Movement> {
            Some(&self.0)
        }
        fn movement_sample(&self, _: Site) -> Option<u16> {
            lucy_physics::mover::sample_movement_flags(&self.0)
        }
        fn position(&mut self, _: u32) -> [f64; 3] {
            self.0.position
        }
    }

    #[test]
    fn native_registration_uses_the_owner_frame_counter_not_timer_milliseconds() {
        let graph = serde_json::json!({
            "index":42,"items":1,"states":[0],"entries":[],"remote":[],"sync_vars":[],
            "header":{"m_nodesBitCount":3,"m_statesBitCount":1,"m_remoteSyncNodesBitCount":0,"m_syncVarsBitCount":0},
            "fields":{},"containers":{},"unknown_nodes":[],
            "nodes":[{
                "pos":0,"class":"STUStatescriptStateMoveTo","uid":1,"rid":4,"remote":-1,"state":0,
                "client_only":false,"server_only":false,
                "fields":{
                    "m_2BBEEAB8":true,"m_ADEB6E05":false,"m_B060F688":0,
                    "m_865F3D01":{"$":"STUConfigVarVec3","m_value":{"$":"teVec3","X":1.0,"Y":0.0,"Z":0.0}}
                }
            }]
        });
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&serde_json::json!({
                    "version":1,"graphs":[graph],"bodies":{},"missing":[]
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        let mut world = TraversalWorld(Movement::default());
        let mut component = Component::start(
            graphs,
            7,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        // Native C407D0 samples the host's owner-frame counter, not a
        // timer event's timestamp, which may be inside an older window.
        component.machine.frame = 8;
        component.machine.now_ms = 5;
        assert!(component.begin_state(1, 0, &mut world).unwrap());
        let requests = component.take_move_requests(8);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            (
                requests[0].start_frame,
                requests[0].node_rid,
                requests[0].raw_state
            ),
            (9, 4, 0)
        );
        assert_eq!(requests[0].priority, 0.0);
        let baked = requests[0];
        component.machine.frame = 5970;
        component.machine.now_ms = 5;
        assert!(component.end_state(1, 0, true, &mut world).unwrap());
        assert!(!component.snapshot().unwrap().instances[&1].states[&0].active);
        let retired = MoveRequest {
            end_frame: Some(5971),
            ..baked
        };
        assert_eq!(component.take_move_requests(5970), [retired]);
        assert!(component.begin_state(1, 0, &mut world).unwrap());
        let requests = component.take_move_requests(5970);
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].activation, baked.activation.wrapping_add(1));
        assert_eq!(requests[0].start_frame, 5971);
        assert_eq!(requests[0].end_frame, None);
        assert_eq!(
            requests[1], retired,
            "reentry must not rewrite the old key/block"
        );
        component.advance_frame(5971, &mut world).unwrap();
        assert_eq!(component.take_move_requests(5971), requests);
        assert_eq!(component.take_move_requests(5971), [requests[0]]);
        component.end_state(1, 0, false, &mut world).unwrap();
        component.advance_frame(5974, &mut world).unwrap();
        let expired = component.take_move_requests(5974);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].end_frame, Some(5972));
        assert!(component.take_move_requests(5974).is_empty());

        // Both counters wrap: activation65535 -> 0 and ownerMAX+1 -> 0.
        // Native unsigned bounds treat stop0 as already expired atMAX.
        component.machine.frame = u32::MAX;
        component.machine.now_ms = 5;
        component
            .machine
            .snapshot
            .instances
            .get_mut(&1)
            .unwrap()
            .states
            .get_mut(&0)
            .unwrap()
            .activation = u16::MAX;
        component.begin_state(1, 0, &mut world).unwrap();
        let wrapped = component.take_move_requests(u32::MAX)[0];
        assert_eq!((wrapped.start_frame, wrapped.activation), (0, 0));
        component.end_state(1, 0, false, &mut world).unwrap();
        assert_eq!(
            component.take_move_requests(u32::MAX),
            [MoveRequest {
                end_frame: Some(0),
                ..wrapped
            }]
        );
        // Delivery bounds do not rewind the VM's absolute timer clock
        // (advance_frame(0) after now_ms5 would correctly reject FrameOrder).
        assert!(component.take_move_requests(0).is_empty());
        // Event7/instance destruction removes even already-retired rows now.
        component.begin_state(1, 0, &mut world).unwrap();
        component.end_state(1, 0, true, &mut world).unwrap();
        component.begin_state(1, 0, &mut world).unwrap();
        component.run(&mut world, |vm| vm.destroy(1)).unwrap();
        assert!(component.take_move_requests(u32::MAX).is_empty());
        assert!(!component.snapshot().unwrap().instances.contains_key(&1));
    }

    #[test]
    fn an_unset_previous_wall_contact_registers_the_native_move_and_updates_its_outputs() {
        let dynamic = |id| {
            serde_json::json!({
                "$":"STUConfigVarDynamic","m_identifier":id,"m_60DB8F99":0
            })
        };
        let graph = serde_json::json!({
            "index":0x263,"items":1,"states":[0],"entries":[],"remote":[],"sync_vars":[],
            "header":{"m_nodesBitCount":7,"m_statesBitCount":1,"m_remoteSyncNodesBitCount":0,"m_syncVarsBitCount":0},
            "fields":{},"containers":{},"unknown_nodes":[],
            "nodes":[{
                "pos":0,"class":"STU_798B41F4","uid":198,"rid":13,"remote":-1,"state":0,
                "client_only":false,"server_only":false,
                "fields":{
                    "m_2BBEEAB8":true,"m_ADEB6E05":false,
                    "m_priority":{"$":"STUConfigVarInt","m_value":2},
                    "m_82B8DE3B":[{
                        "$":"STU_D906F79D",
                        "m_A9EFE4DD":{"$":"STUConfigVarIdentifier","m_identifier":"0x0D800000000004E9"},
                        "m_612CE3B3":{"$":"STUConfigVarInt","m_value":180}
                    }],
                    "m_4128E7C3":dynamic(5774),
                    "m_068B20CE":dynamic(14746),
                    "m_7F8E47ED":dynamic(1207),
                    "m_24680BA9":dynamic(14965),
                    "m_BA4F8248":dynamic(14980)
                }
            }]
        });
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&serde_json::json!({
                    "version":1,"graphs":[graph],"bodies":{},"missing":[]
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        let mut world = TraversalWorld(Movement::default());
        let mut component = Component::start(
            graphs,
            7,
            Variables::new(),
            vec![Root::new(1, 0x263)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.begin_state(1, 0, &mut world).unwrap();
        let requests = component.take_move_requests(0);
        assert_eq!(
            requests.len(),
            1,
            "null previous contacts must not discard kind3"
        );
        assert_eq!((requests[0].priority, requests[0].node_rid), (2.0, 13));
        let Behaviour::WallClimb(wall) = requests[0].params else {
            panic!("wall state must register the shared kind3 behavior");
        };
        assert_eq!(wall.profile.identifier, 0x4e9);
        assert_eq!(wall.previous_normal, [0.0; 3]);
        assert_eq!(wall.previous_point, [0.0; 3]);
        let outputs = |component: &Component| {
            let vars = &component.snapshot().unwrap().instances[&1].variables;
            (
                vars[&1207].clone(),
                vars[&14965].clone(),
                vars[&14980].clone(),
            )
        };
        assert_eq!(
            outputs(&component),
            (
                Value::Vector([0.0, 1.0, 0.0]),
                Value::Integer(0),
                Value::Integer(1),
            )
        );
        world.0.flags = WALL_CLIMB;
        world.0.wall_climb = Some(WallClimbRecord {
            phase: 4,
            side: 2,
            normal: [-1.0, 0.0, 0.0],
            identifier: 0x4e9,
            ..Default::default()
        });
        component.advance_frame(1, &mut world).unwrap();
        assert_eq!(
            outputs(&component),
            (
                Value::Vector([-1.0, 0.0, 0.0]),
                Value::Integer(2),
                Value::Integer(4),
            )
        );
        // A retained nested buffer without flag0x80 is not a live wall.
        world.0.flags = 0;
        component.advance_frame(2, &mut world).unwrap();
        assert_eq!(
            outputs(&component),
            (
                Value::Vector([0.0, 1.0, 0.0]),
                Value::Integer(0),
                Value::Integer(1),
            )
        );
        let baked = component.take_move_requests(2)[0];
        let last_outputs = outputs(&component);
        component.end_state(1, 0, true, &mut world).unwrap();
        let retired = MoveRequest {
            end_frame: Some(3),
            ..baked
        };
        assert_eq!(component.take_move_requests(2), [retired]);
        component.advance_frame(3, &mut world).unwrap();
        assert_eq!(component.take_move_requests(3), [retired]);
        assert_eq!(outputs(&component), last_outputs);
        assert!(component.take_move_requests(3).is_empty());
        component.advance_frame(4, &mut world).unwrap();
        assert!(component.take_move_requests(4).is_empty());
        assert_eq!(outputs(&component), last_outputs);
        assert!(component.snapshot().unwrap().diagnostics.is_empty());
    }

    #[test]
    #[ignore = "requires derived 104319 runtime data"]
    fn retail_0263_registers_the_ride_with_both_backward_settings_and_remembers_contact() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        for backwards in [false, true] {
            let mut variables = Variables::new();
            variables.insert(9473, Value::Bool(backwards));
            variables.insert(32856, Value::Bool(true));
            let mut world = TraversalWorld(Movement::default());
            let mut component = Component::start(
                graphs.clone(),
                7,
                variables,
                vec![Root::new(1, 0x263)],
                0,
                &mut world,
                MAX_INIT_WORK,
            )
            .unwrap();
            component.begin_state(1, 8, &mut world).unwrap();
            let requests = component.take_move_requests(0);
            let request = requests.iter().find(|r| r.node_rid == 13).unwrap();
            assert_eq!((request.raw_state, request.priority), (8, 2.0));
            let Behaviour::WallClimb(wall) = request.params else {
                panic!("0263 must use the shared native wall behavior");
            };
            assert_eq!(wall.profile.identifier, 0x4e9);
            assert_eq!(wall.profile.acceleration, [1.0, 0.0]);
            assert_eq!(
                (wall.reach, wall.outer_reach, wall.minimum_speed),
                (0.5, 1.0, 1.0)
            );
            assert_eq!((wall.profile.startup, wall.profile.ramp), (0.3, 0.1));
            assert_eq!(
                (wall.profile.minimum_up, wall.profile.slowdown_inverse),
                (3.0, 5.0)
            );
            assert_eq!(
                (wall.profile.seconds, wall.profile.gravity_after),
                (9999.0, 9998.0)
            );
            assert_eq!(
                (wall.profile.curve_distance, wall.profile.curve_angle),
                (1.7, 135.0 * 0.017_453_292_f32)
            );
            assert_eq!(wall.profile.allow_initial_opposed, backwards);
            assert!(wall.profile.lock_side && wall.profile.tangent && wall.scan_velocity);
            assert!(!wall.profile.require_input && !wall.from_ground && !wall.input_direction);
            assert_eq!(wall.previous_normal, [0.0; 3]);
            assert_eq!(wall.previous_point, [0.0; 3]);
            assert_eq!(
                (wall.repeat_distance_squared, wall.repeat_angle),
                (9.0, 10.0 * 0.017_453_292_f32)
            );
            world.0.flags = WALL_CLIMB;
            world.0.wall_climb = Some(WallClimbRecord {
                phase: 3,
                side: 1,
                normal: [0.0, 0.0, -1.0],
                identifier: 0x4e9,
                ..Default::default()
            });
            component.advance_frame(1, &mut world).unwrap();
            let vars = &component.snapshot().unwrap().instances[&1].variables;
            assert_eq!(vars[&1207], Value::Vector([0.0, 0.0, -1.0]));
            assert_eq!(vars[&14965], Value::Integer(1));
            assert_eq!(vars[&14980], Value::Integer(3));
            // Actual rid24 Watch -> rid25 condition -> rid22 remembers the
            // non-default normal. No Rust wall-normal impulse is substituted.
            assert_eq!(vars[&5774], Value::Vector([0.0, 0.0, -1.0]));
            component.end_state(1, 8, true, &mut world).unwrap();
            let retired = component
                .take_move_requests(1)
                .into_iter()
                .find(|r| r.node_rid == 13)
                .unwrap();
            assert_eq!(retired.end_frame, Some(2));
            component.begin_state(1, 8, &mut world).unwrap();
            let requests = component.take_move_requests(1);
            let Behaviour::WallClimb(wall) = requests
                .iter()
                .find(|r| r.node_rid == 13 && r.end_frame.is_none())
                .unwrap()
                .params
            else {
                unreachable!()
            };
            assert_eq!(wall.previous_normal, [0.0, 0.0, -1.0]);
        }
    }

    #[test]
    #[ignore = "requires derived 104319 runtime data"]
    fn retail_0263_release_setting_selects_release_or_repress_and_crouch_exits() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        for (on_release, crouch) in [(false, false), (true, false), (true, true)] {
            let mut variables = Variables::new();
            variables.insert(9473, Value::Bool(false));
            variables.insert(32856, Value::Bool(on_release));
            let mut world = TraversalWorld(Movement::default());
            let mut component = Component::start(
                graphs.clone(),
                7,
                variables,
                vec![Root::new(1, 0x263)],
                0,
                &mut world,
                MAX_INIT_WORK,
            )
            .unwrap();
            component
                .advance_command(
                    Command {
                        frame: 1,
                        buttons: 0x40,
                        ..Command::default()
                    },
                    &mut world,
                )
                .unwrap();
            // The real body's movement sampler supplies #1204e. Its change
            // drives 0263's actual root switches, not a copied state machine.
            component
                .set_entity_variable(1204, Value::Bool(true), &mut world)
                .unwrap();
            // The setter queues Changed events; the runtime drains them in
            // its script update before observing the resulting graph states.
            component.run_now(&mut world).unwrap();
            assert!(
                component
                    .take_move_requests(1)
                    .iter()
                    .any(|r| r.node_rid == 13)
            );
            if crouch {
                component
                    .advance_command(
                        Command {
                            frame: 2,
                            buttons: 0xc0,
                            ..Command::default()
                        },
                        &mut world,
                    )
                    .unwrap();
                let retired = component
                    .take_move_requests(2)
                    .into_iter()
                    .find(|r| r.node_rid == 13)
                    .unwrap();
                assert_eq!(retired.end_frame, Some(3));
                assert!(!component.snapshot().unwrap().instances[&1].states[&8].active);
            } else {
                // Hold the ride through the next command before contact
                // loss. advance_command also advances the VM clock through
                // the command window; no separate clock update is needed.
                component
                    .advance_command(
                        Command {
                            frame: 2,
                            buttons: 0x40,
                            ..Command::default()
                        },
                        &mut world,
                    )
                    .unwrap();
                component
                    .set_entity_variable(1204, Value::Bool(false), &mut world)
                    .unwrap();
                // notify_value only posts Event::Changed. Drain that event
                // so rid15's false output can select the release/repress
                // branch before inspecting its listener states.
                component.run_now(&mut world).unwrap();
                let states = &component.snapshot().unwrap().instances[&1].states;
                let active = |raw| states.get(&raw).is_some_and(|state| state.active);
                if on_release {
                    // rid95 -> rid92 sees held jump -> rid16 wait + rid17
                    // listener: release takes the authored impulse path.
                    assert!(active(11) && active(12));
                    assert!(!active(35));
                } else {
                    // rid95 false -> rid97's 0.2s wait + rid96 listener:
                    // only another down edge takes the impulse path.
                    assert!(active(35) && active(34));
                    assert!(!active(11));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires derived 104319 runtime data"]
    fn retail_0157_builds_both_native_moves_and_writes_the_real_output_bindings() {
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let dash = graphs.graph(0x1db).unwrap().state(1).unwrap();
        assert_eq!(
            (dash.state, dash.rid),
            (Some(1), 4),
            "Genji dash's state slot is not its native node RID"
        );
        let mut world = TraversalWorld(Movement {
            flags: NAV_PATH | WALL_CLIMB,
            wall_climb: Some(WallClimbRecord {
                phase: 4,
                normal: [0.0, 0.0, -1.0],
                identifier: 0x4ea,
                ..Default::default()
            }),
            nav_path: Some(NavPathRecord {
                state: 1,
                ledge: [1.0, 2.0, 3.0],
                heading: 0.75,
                ..Default::default()
            }),
            ..Movement::default()
        });
        let mut variables = Variables::new();
        variables.insert(7642, Value::Bool(false));
        let mut component = Component::start(
            graphs,
            7,
            variables,
            vec![Root::new(1, 0x157)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        // Enter the actual native nodes, not copies of their config fields.
        // The surrounding graph remains loaded and its child plugs run normally.
        component.begin_state(1, 3, &mut world).unwrap();
        component.begin_state(1, 5, &mut world).unwrap();
        let requests = component.take_move_requests(0);
        let wall = requests
            .iter()
            .find(|r| matches!(r.params, Behaviour::WallClimb(_)))
            .unwrap();
        let ledge = requests
            .iter()
            .find(|r| matches!(r.params, Behaviour::Ledge(_)))
            .unwrap();
        assert_eq!(
            (
                (wall.priority, wall.node_rid),
                (ledge.priority, ledge.node_rid)
            ),
            ((2.0, 9), (1.0, 11))
        );
        let Behaviour::WallClimb(wall) = wall.params else {
            unreachable!()
        };
        assert_eq!(wall.profile.identifier, 0x4ea);
        assert_eq!(
            (wall.reach, wall.outer_reach, wall.minimum_speed),
            (0.8, 0.8, 1.0)
        );
        assert_eq!(wall.profile.acceleration, [0.0, 1.0]);
        assert_eq!(
            (
                wall.profile.minimum_up,
                wall.profile.slowdown_inverse,
                wall.profile.seconds
            ),
            (4.5, 5.0, 1.0)
        );
        assert!(
            wall.profile.require_input && wall.profile.allow_initial_opposed && wall.from_ground
        );
        let Behaviour::Ledge(ledge) = ledge.params else {
            unreachable!()
        };
        assert_eq!(
            (ledge.reach, ledge.low, ledge.high, ledge.inset, ledge.speed),
            (0.6, -0.5, 0.25, 0.75, 7.5)
        );
        let instance = &component.snapshot().unwrap().instances[&1];
        assert_eq!(instance.variables[&1207], Value::Vector([0.0, 0.0, -1.0]));
        assert_eq!(instance.variables[&1630], Value::Vector([1.0, 2.0, 3.0]));
        assert_eq!(instance.variables[&1631], Value::Float(0.75));
        component.end_state(1, 3, true, &mut world).unwrap();
        component.end_state(1, 5, true, &mut world).unwrap();
        let retired = component.take_move_requests(0);
        assert_eq!(retired.len(), 2);
        assert!(retired.iter().all(|r| r.end_frame == Some(1)));
        component.advance_frame(1, &mut world).unwrap();
        assert_eq!(component.take_move_requests(1), retired);
        assert!(component.take_move_requests(1).is_empty());
        component.advance_frame(2, &mut world).unwrap();
        assert!(component.take_move_requests(2).is_empty());
    }
}
