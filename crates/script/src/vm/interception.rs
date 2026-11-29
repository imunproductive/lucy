//! DeflectProjectiles' native registration and result events (104319).
//!
//! `refs/reports/BarrierInterception.md`: C6BBD0 caches sorted box corners
//! at begin; C6C2D0 queues up to 32 reports; C6C060 writes four outputs then
//! follows 160B5DBE. The world owns intersection and projectile redirection.

use std::collections::VecDeque;

use super::*;

pub(super) const CLASS: &str = "STUStatescriptStateDeflectProjectiles";
const MAX_REPORTS: usize = 32;

/// Identifies one activation, not just a state which may have restarted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InterceptionToken {
    pub site: Site,
    pub raw_state: u16,
    pub activation: u16,
    pub start_ms: u64,
}

/// Begin-evaluated corners, sorted on every axis by native C6BBD0.
/// These are in the interception service's local frame, not world AABBs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterceptionBox {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// One active native registration. Borrowed enumeration allocates nothing.
///
/// Live policy configs retain their authored names: `interception_config`
/// evaluates them in this activation's context. C80AF0 uses the rewound
/// reference entity's aim-oriented eye frame when `eye_frame` is true.
/// `m_filter` tests the projectile itself, not just its shooter's team.
#[derive(Clone, Copy, Debug)]
pub struct InterceptionVolume<'a> {
    pub token: InterceptionToken,
    pub boxes: &'a [InterceptionBox],
    /// m_63A0EC6C, evaluated at begin; both shipped uses name owner().
    pub reference_entity: Option<u32>,
    /// m_8B251D53: 0 on Genji, 1 on Sigma (absorption).
    pub absorb: bool,
    /// m_ED96CD23: use aim yaw/pitch and eye origin rather than body frame.
    pub eye_frame: bool,
    /// Cached m_546DFAFF, m_92BDFE3F, m_66EBD486, in that order.
    pub scalars: [f64; 3],
    pub fields: &'a Json,
}

/// Native slot55's report. Damage is nominal flat direct + explosion
/// damage, before mitigation, summed as f32; tags belong to the intercepted
/// entity (component76), not the attack's damage-tag list. `source` is the
/// previous projectile owner/source (slot55 a6), and `position` is its a5
/// callback vector. Nothing here changes flight ownership or deals damage.
#[derive(Clone, Debug, PartialEq)]
pub struct InterceptionResult {
    pub amount: f64,
    pub tags: Vec<u64>,
    pub source: u32,
    pub position: [f64; 3],
}

#[derive(Clone, Debug)]
pub(super) struct InterceptionState {
    boxes: Vec<InterceptionBox>,
    reference_entity: Option<u32>,
    scalars: [f64; 3],
    pending: VecDeque<InterceptionResult>,
}

impl Component {
    /// Visit active registrations in instance/state order, without copying
    /// their boxes or allocating a per-frame request list. Ended states and
    /// halted components expose no registrations.
    pub fn visit_interception_volumes(&self, mut visit: impl FnMut(InterceptionVolume<'_>)) {
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        for (&id, instance) in &snapshot.instances {
            let Some(graph) = self.graphs.graph(instance.graph) else {
                continue;
            };
            for (&raw, state) in &instance.states {
                if !state.active {
                    continue;
                }
                let Some(registration) = &state.interception else {
                    continue;
                };
                let Some(node) = graph.state(usize::from(raw)) else {
                    continue;
                };
                visit(InterceptionVolume {
                    token: InterceptionToken {
                        site: Site {
                            entity: snapshot.entity,
                            instance: id,
                            graph: instance.graph,
                            node: Some(node.pos),
                        },
                        raw_state: raw,
                        activation: state.activation,
                        start_ms: state.start_ms,
                    },
                    boxes: &registration.boxes,
                    reference_entity: registration.reference_entity,
                    absorb: field(&node.fields, "m_8B251D53").as_u64().unwrap_or(0) != 0,
                    eye_frame: field(&node.fields, "m_ED96CD23").as_u64().unwrap_or(0) != 0,
                    scalars: registration.scalars,
                    fields: &node.fields,
                });
            }
        }
    }

    /// Evaluate a policy config (e.g. m_025D0C39, m_7735681B or
    /// m_FB342432) in the active state's graph. An absent config is Null;
    /// an unavailable native is an error, never a guessed value.
    pub fn interception_config(
        &self,
        token: InterceptionToken,
        name: &str,
        world: &mut impl World,
    ) -> Result<Value, EvalError> {
        if !self.interception_active(token) {
            return Err(EvalError::MalformedConfig("interception activation"));
        }
        self.evaluate_in_state(
            token.site.instance,
            token.raw_state,
            None,
            erase(world),
            |node, context| {
                let config = field(&node.fields, name);
                if config.is_null() {
                    Ok(Value::Null)
                } else {
                    expr::evaluate_in(config, node.configs(), context)
                }
            },
        )
    }

    /// Apply the authored projectile filter to the supplied candidate.
    /// The caller must expose that candidate's masks/tags/owner in World;
    /// projectile filtering must not substitute an unrelated body silently.
    pub fn passes_interception_filter(
        &self,
        token: InterceptionToken,
        candidate: u32,
        world: &mut impl World,
    ) -> Result<bool, EvalError> {
        if !self.interception_active(token) {
            return Ok(false);
        }
        let bound = Value::Entity(candidate);
        self.evaluate_in_state(
            token.site.instance,
            token.raw_state,
            Some(&bound),
            erase(world),
            |node, context| {
                expr::passes_filter_as_candidate(
                    field(&node.fields, "m_filter"),
                    candidate,
                    context,
                )
            },
        )
    }

    /// Queue the native delay-zero result event. Call `run_now` after the
    /// world's interception batch to deliver outputs/plugs in FIFO order.
    /// Returns false for an ended/restarted activation. At the native cap,
    /// only the last queued amount grows; its tags/source/vector stay put.
    pub fn queue_interception(
        &mut self,
        token: InterceptionToken,
        mut result: InterceptionResult,
        world: &mut impl World,
    ) -> Result<bool, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if !self.interception_active(token) {
            return Ok(false);
        }
        result.amount = f64::from(result.amount as f32);
        result.position = result.position.map(|n| f64::from(n as f32));
        let key = StateKey {
            instance: token.site.instance,
            raw: token.raw_state,
        };
        self.run(erase(world), |vm| {
            let pending = &mut vm
                .state_mut(key)
                .expect("active interception")
                .interception
                .as_mut()
                .expect("interception registration")
                .pending;
            if pending.len() == MAX_REPORTS {
                let last = pending.back_mut().expect("full interception queue");
                last.amount = f64::from(last.amount as f32 + result.amount as f32);
            } else {
                pending.push_back(result);
                vm.post(key.instance, Event::Interception(key.raw))?;
            }
            Ok(())
        })?;
        Ok(true)
    }

    fn interception_active(&self, token: InterceptionToken) -> bool {
        let Some(snapshot) = self.snapshot() else {
            return false;
        };
        if snapshot.entity != token.site.entity {
            return false;
        }
        snapshot
            .instances
            .get(&token.site.instance)
            .is_some_and(|instance| {
                instance.graph == token.site.graph
                    && instance.states.get(&token.raw_state).is_some_and(|state| {
                        state.active
                            && state.kind == StateKind::Interception
                            && state.activation == token.activation
                            && state.start_ms == token.start_ms
                            && state.interception.is_some()
                    })
            })
    }
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn begin_interception(&mut self, key: StateKey, node: &Node) {
        let mut boxes = Vec::with_capacity(array_field(&node.fields, "m_boxes").len());
        for bounds in array_field(&node.fields, "m_boxes") {
            let corner = |vm: &mut Self, name| {
                match vm.evaluate_quietly(key.instance, node, field(bounds, name)) {
                    Some(Value::Vector(value)) => value.map(|n| f64::from(n as f32)),
                    _ => [0.0; 3], // AA821B0's explicit zero-vector default.
                }
            };
            let a = corner(self, "m_CBA118B2");
            let b = corner(self, "m_AEF67365");
            boxes.push(InterceptionBox {
                min: std::array::from_fn(|axis| a[axis].min(b[axis])),
                max: std::array::from_fn(|axis| a[axis].max(b[axis])),
            });
        }
        let reference_entity = self
            .evaluate_quietly(key.instance, node, field(&node.fields, "m_63A0EC6C"))
            .and_then(|value| expr::to_entity(&value));
        let scalars = ["m_546DFAFF", "m_92BDFE3F", "m_66EBD486"].map(|name| {
            self.evaluate_quietly(key.instance, node, field(&node.fields, name))
                .map_or(0.0, |value| f64::from(expr::to_float(&value) as f32))
        });
        self.state_mut(key)
            .expect("active interception")
            .interception = Some(InterceptionState {
            boxes,
            reference_entity,
            scalars,
            pending: VecDeque::new(),
        });
    }

    pub(super) fn deliver_interception(&mut self, key: StateKey) -> Result<(), InitFault> {
        let Some(state) = self.state_mut(key).filter(|state| state.active) else {
            return Ok(());
        };
        let Some(result) = state
            .interception
            .as_mut()
            .and_then(|registration| registration.pending.pop_front())
        else {
            return Ok(());
        };
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("interception node");
        for (name, value) in [
            ("m_F6CDC81C", Value::Float(result.amount)),
            (
                "m_B3FB6575",
                Value::Array(result.tags.into_iter().map(Value::Asset).collect()),
            ),
            ("m_0A2CABA3", Value::Entity(result.source)),
            ("m_8CBA8876", Value::Vector(result.position)),
        ] {
            if let Some(target) = self.output_key(key.instance, node, name) {
                self.write(target, value)?;
            }
        }
        self.follow(key.instance, node, "m_160B5DBE", Some(key), 0)
            .map(|_| ())
    }
}

impl Component {
    /// C6E8B0's gate: authored degrees are a half-angle, compared with the
    /// opposite of travel direction in the box's rewound aim frame. Both
    /// supplied vectors must already be unit vectors. This does not perform
    /// the separate projectile filter or eye-to-contact obstruction test.
    pub fn interception_direction_passes(
        &self,
        token: InterceptionToken,
        incoming_unit: [f64; 3],
        forward_unit: [f64; 3],
        world: &mut impl World,
    ) -> Result<bool, EvalError> {
        if !self.interception_active(token) {
            return Ok(false);
        }
        let angle = self.interception_config(token, "m_025D0C39", world)?;
        let radians = expr::to_float(&angle) as f32 * 0.017_453_292_f32;
        let facing = -((incoming_unit[1] as f32 * forward_unit[1] as f32
            + incoming_unit[0] as f32 * forward_unit[0] as f32)
            + incoming_unit[2] as f32 * forward_unit[2] as f32);
        // COMISS/JBE also accepts unordered operands.
        Ok(native_cosine(radians).partial_cmp(&facing) != Some(std::cmp::Ordering::Greater))
    }
}

/// 8145F0, not libm cos: the client's cubic, with f32 operation order.
fn native_cosine(radians: f32) -> f32 {
    let turns = radians * 0.318_309_87_f32;
    let mut integral = turns as i32;
    if turns < integral as f32 {
        integral -= 1;
    }
    let part = turns - integral as f32;
    let value = 1.0 - (6.0 - part * 4.0) * (part * part);
    if integral & 1 != 0 { -value } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct Reports(Vec<f64>);

    impl World for Reports {
        fn track_stat(&mut self, _site: Site, stat: TrackedStat) -> bool {
            self.0.push(stat.amount);
            true
        }
    }

    fn variable(id: u32, entity: bool) -> Json {
        json!({"$":"STUConfigVarDynamic","m_identifier":id,"m_60DB8F99":entity})
    }

    fn fixture(absorb: bool, world: &mut Reports) -> Component {
        let nodes = json!([
            {"pos":0,"class":CLASS,"uid":0,"rid":0,"remote":-1,"state":0,
                "client_only":false,"server_only":false,"fields":{
                    "m_2BBEEAB8":true,"m_ADEB6E05":false,
                    "m_boxes":[{"m_CBA118B2":variable(10,true),
                        "m_AEF67365":{"$":"STUConfigVarVec3","m_value":{"X":-1.0,"Y":2.0,"Z":-0.5}}}],
                    "m_63A0EC6C":{"$":"STU_B5A0CAF0"},
                    "m_8B251D53":u8::from(absorb),
                    "m_025D0C39":{"$":"STUConfigVarInt","m_value":if absorb {180} else {90}},
                    "m_F6CDC81C":variable(6584,false),"m_B3FB6575":variable(10581,false),
                    "m_0A2CABA3":variable(41,false),"m_8CBA8876":variable(42,false),
                    "m_160B5DBE":{"$":"Plug","links":[[1,"m_inPlug"]]}
                }},
            {"pos":1,"class":"STU_CEBDAF17","uid":1,"rid":1,"remote":-1,"state":null,
                "client_only":false,"server_only":false,"fields":{
                    "m_2BBEEAB8":false,"m_ADEB6E05":true,
                    "m_stat":"0x0860000000000301","m_amount":variable(6584,false),
                    "m_targets":{"$":"STU_B5A0CAF0"}
                }}
        ]);
        let store = GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version":1,"graphs":[{"index":42,"items":2,"nodes":nodes,"states":[0],
                    "entries":[],"remote":[],"sync_vars":[],"containers":{},"unknown_nodes":[],
                    "fields":{},"header":{"m_nodesBitCount":2,"m_statesBitCount":1,
                        "m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1}}],
                "bodies":{},"missing":[]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut component = Component::start(
            Arc::new(store),
            7,
            Variables::from([(10, Value::Vector([1.0, -1.5, 1.0]))]),
            vec![Root::new(1, 42)],
            0,
            world,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert!(component.begin_state(1, 0, world).unwrap());
        component
    }

    fn token(component: &Component) -> InterceptionToken {
        let mut result = None;
        component.visit_interception_volumes(|volume| result = Some(volume.token));
        result.unwrap()
    }

    fn result(amount: f64, source: u32) -> InterceptionResult {
        InterceptionResult {
            amount,
            tags: vec![0x0d60_0000_0000_0145],
            source,
            position: [1.0, 2.0, 3.0],
        }
    }

    #[test]
    fn interception_boxes_are_sorted_and_frozen_at_begin() {
        let mut world = Reports::default();
        let mut component = fixture(false, &mut world);
        component
            .set_entity_variable(10, Value::Vector([9.0; 3]), &mut world)
            .unwrap();
        component.visit_interception_volumes(|volume| {
            assert_eq!(
                volume.boxes,
                &[InterceptionBox {
                    min: [-1.0, -1.5, -0.5],
                    max: [1.0, 2.0, 1.0],
                }]
            );
            assert_eq!(volume.reference_entity, Some(7));
            assert!(!volume.absorb);
        });
    }

    #[test]
    fn interception_writes_each_report_before_its_plug_and_keeps_the_state_running() {
        let mut world = Reports::default();
        let mut component = fixture(false, &mut world);
        let token = token(&component);
        component
            .queue_interception(token, result(20.0, 8), &mut world)
            .unwrap();
        component
            .queue_interception(token, result(30.0, 9), &mut world)
            .unwrap();
        assert!(world.0.is_empty());
        component.run_now(&mut world).unwrap();
        assert_eq!(world.0, [20.0, 30.0]);
        let instance = &component.snapshot().unwrap().instances[&1];
        assert_eq!(instance.variables[&6584], Value::Float(30.0));
        assert_eq!(
            instance.variables[&10581],
            Value::Array(vec![Value::Asset(0x0d60_0000_0000_0145)])
        );
        assert_eq!(instance.variables[&41], Value::Entity(9));
        assert_eq!(instance.variables[&42], Value::Vector([1.0, 2.0, 3.0]));
        assert!(instance.states[&0].active);
    }

    #[test]
    fn interception_cap_accumulates_only_last_amount_and_end_cancels_pending_reports() {
        let mut world = Reports::default();
        let mut component = fixture(true, &mut world);
        let old = token(&component);
        for source in 1..=33 {
            component
                .queue_interception(old, result(1.0, source), &mut world)
                .unwrap();
        }
        component.run_now(&mut world).unwrap();
        assert_eq!(world.0.len(), 32);
        assert_eq!(world.0[31], 2.0);
        assert_eq!(
            component.snapshot().unwrap().instances[&1].variables[&41],
            Value::Entity(32)
        );
        component
            .queue_interception(old, result(50.0, 99), &mut world)
            .unwrap();
        component.end_state(1, 0, false, &mut world).unwrap();
        component.begin_state(1, 0, &mut world).unwrap();
        assert!(
            !component
                .queue_interception(old, result(70.0, 99), &mut world)
                .unwrap()
        );
        component.run_now(&mut world).unwrap();
        assert_eq!(world.0.len(), 32);
    }

    #[test]
    fn interception_angular_gate_is_a_live_half_angle_against_travel_direction() {
        let mut world = Reports::default();
        let genji = fixture(false, &mut world);
        let sigma = fixture(true, &mut world);
        let forward = [0.0, 0.0, 1.0];
        assert!(
            genji
                .interception_direction_passes(token(&genji), [0.0, 0.0, -1.0], forward, &mut world)
                .unwrap()
        );
        assert!(
            !genji
                .interception_direction_passes(token(&genji), forward, forward, &mut world)
                .unwrap()
        );
        assert!(
            sigma
                .interception_direction_passes(token(&sigma), forward, forward, &mut world)
                .unwrap()
        );
    }
}
