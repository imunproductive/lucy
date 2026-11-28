//! Native model admission controlled by graph state registrations (104319).

use super::*;

/// The begin-evaluated payload of native component-31 action 8.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelAttachment {
    pub parent: u32,
    /// Native model-node identifier; zero selects the component1 root frame.
    pub bone: u32,
    pub hardpoint: Option<u64>,
    pub offset: [f64; 3],
    pub secondary_offset: Option<[f64; 3]>,
    pub max_distance: f64,
    /// Native payload byte 88: set mover flag 0x8000.
    pub collision_flag: bool,
    /// Native payload byte 91: permit relative movement.
    pub relative_motion: bool,
    /// Rebase the current world point into the selected parent at begin.
    pub preserve_world_position: bool,
    /// Native payload byte 90 and float84; radians when present.
    pub angle: Option<f64>,
    pub priority: f32,
    pub action_key: u64,
}

impl Component {
    /// Highest native action-8 registration. Native B3F640 orders priority
    /// with f32 tolerance0.004, then registration frame and packed state key.
    /// Ended states expose no relationship, even if their cached payload remains.
    pub fn native_attachment(&self) -> Option<&ModelAttachment> {
        let snapshot = self.snapshot()?;
        let mut best: Option<(&State, &ModelAttachment)> = None;
        for instance in snapshot.instances.values() {
            for state in instance.states.values().filter(|state| state.active) {
                let Some(attachment) = state.attachment.as_ref() else {
                    continue;
                };
                if best.is_none_or(|(held, current)| {
                    if (attachment.priority - current.priority).abs() > 0.004_000_000_2_f32 {
                        attachment.priority > current.priority
                    } else {
                        (state.start_ms, attachment.action_key)
                            > (held.start_ms, current.action_key)
                    }
                }) {
                    best = Some((state, attachment));
                }
            }
        }
        best.map(|(_, attachment)| attachment)
    }
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn begin_attachment(&mut self, key: StateKey, node: &Node) {
        self.state_mut(key).expect("attachment state").attachment = None;
        let attachment = self.read_attachment(key, node);
        self.state_mut(key).expect("attachment state").attachment = attachment;
    }

    fn attachment_value(
        &mut self,
        key: StateKey,
        node: &Node,
        name: &str,
        default: Value,
    ) -> Option<Value> {
        let config = field(&node.fields, name);
        if config.is_null() {
            return Some(default);
        }
        self.evaluate(key.instance, node, config, None)
    }

    fn attachment_vector(&mut self, key: StateKey, node: &Node, name: &str) -> Option<[f64; 3]> {
        match self.attachment_value(key, node, name, Value::Vector([0.0; 3]))? {
            Value::Vector(point) => Some(point.map(|part| f64::from(part as f32))),
            _ => {
                self.report(
                    self.site(key.instance, node),
                    Issue::UnsupportedField("attachment vector"),
                );
                None
            }
        }
    }

    fn read_attachment(&mut self, key: StateKey, node: &Node) -> Option<ModelAttachment> {
        let Value::Entity(parent) = self.attachment_value(key, node, "m_3E3E203A", Value::Null)?
        else {
            return None;
        };
        if !expr::valid_entity(parent) {
            return None;
        }
        let bone = match self.attachment_value(key, node, "m_888BCD8B", Value::Asset(0))? {
            Value::Asset(id) => id as u32,
            _ => {
                self.report(
                    self.site(key.instance, node),
                    Issue::UnsupportedField("attachment bone"),
                );
                return None;
            }
        };
        let hardpoint = match self.attachment_value(key, node, "m_9193F8E8", Value::Null)? {
            Value::Asset(0) | Value::Null => None,
            Value::Asset(id) => Some(id),
            _ => {
                self.report(
                    self.site(key.instance, node),
                    Issue::UnsupportedField("attachment hardpoint"),
                );
                return None;
            }
        };
        let offset = self.attachment_vector(key, node, "m_4B679A9F")?;
        let secondary_offset = if field(&node.fields, "m_B9E98480").is_null() {
            None
        } else {
            Some(self.attachment_vector(key, node, "m_B9E98480")?)
        };
        let max_distance =
            expr::to_float(&self.attachment_value(key, node, "m_253C764B", Value::Float(-1.0))?);
        let collision_flag =
            expr::truthy(&self.attachment_value(key, node, "m_C6CA4680", Value::Bool(false))?);
        let relative_motion =
            expr::truthy(&self.attachment_value(key, node, "m_0C19DB1E", Value::Bool(false))?);
        let preserve_world_position =
            expr::truthy(&self.attachment_value(key, node, "m_32E72218", Value::Bool(false))?);
        let angle = if field(&node.fields, "m_32E43969").is_null() {
            None
        } else {
            Some(f64::from(
                expr::to_float(&self.attachment_value(
                    key,
                    node,
                    "m_32E43969",
                    Value::Float(0.0),
                )?) as f32
                    * 0.017_453_292_f32,
            ))
        };
        let priority =
            expr::to_float(&self.attachment_value(key, node, "m_priority", Value::Float(0.0))?)
                as f32;
        let node_key = field(&node.fields, "m_871A8203").as_i64().unwrap_or(0) as u32;
        let action_key = ((u64::from(node_key) | ((i64::from(key.instance as i16) as u64) << 16))
            << 32)
            | u64::from(key.raw);
        Some(ModelAttachment {
            parent,
            bone,
            hardpoint,
            offset,
            secondary_offset,
            max_distance,
            collision_flag,
            relative_motion,
            preserve_world_position,
            angle,
            priority,
            action_key,
        })
    }
}

impl Component {
    /// Component-1 model-query admission from active 33A46033 registrations.
    /// Native 80ED10 reduces the enabled bit; 8093C0 applies it through
    /// 5DA4B0 to flags 0x8000 and 0x200000000000. Ending a registration
    /// restores admission without a second, independently cached state.
    pub fn model_query_enabled(&self, world: &mut impl World) -> Result<bool, EvalError> {
        let Some(snapshot) = self.snapshot() else {
            return Ok(false);
        };
        let mut enabled = true;
        for (&instance_id, instance) in &snapshot.instances {
            let Some(graph) = self.graphs.graph(instance.graph) else {
                continue;
            };
            for (&raw, state) in &instance.states {
                if !state.active {
                    continue;
                }
                let Some(node) = graph.state(usize::from(raw)) else {
                    continue;
                };
                if node.class != "STU_33A46033" {
                    continue;
                }
                enabled = self.evaluate_in_state(
                    instance_id,
                    raw,
                    None,
                    erase(world),
                    |node, context| {
                        if !model_bool(node, "m_3C443404", true, context)? {
                            return Ok(enabled);
                        }
                        if model_bool(node, "m_72FD7742", false, context)? {
                            return Ok(enabled);
                        }
                        let distance = field(&node.fields, "m_069FD7A5");
                        if !distance.is_null() {
                            let limit = expr::to_float(&expr::evaluate_in(
                                distance,
                                node.configs(),
                                context,
                            )?);
                            if limit >= 0.0 {
                                let site = Site {
                                    entity: snapshot.entity,
                                    instance: instance_id,
                                    graph: instance.graph,
                                    node: Some(node.pos),
                                };
                                let owner = context
                                    .world
                                    .related_entity(
                                        site,
                                        expr::EntityRelation::Owner,
                                        snapshot.entity,
                                    )
                                    .ok_or(EvalError::MalformedConfig("model control owner"))?;
                                let own = context
                                    .world
                                    .entity_position(site, snapshot.entity)
                                    .ok_or(EvalError::MalformedConfig("model control position"))?;
                                let parent = context.world.entity_position(site, owner).ok_or(
                                    EvalError::MalformedConfig("model control owner position"),
                                )?;
                                let squared: f64 =
                                    (0..3).map(|axis| (own[axis] - parent[axis]).powi(2)).sum();
                                if squared.sqrt() <= limit {
                                    return Ok(enabled);
                                }
                            }
                        }
                        Ok(enabled && !model_bool(node, "m_7E42F868", !enabled, context)?)
                    },
                )?;
            }
        }
        Ok(enabled)
    }
}

fn model_bool<W: World + ?Sized>(
    node: &Node,
    name: &str,
    default: bool,
    context: &mut InstanceContext<'_, W>,
) -> Result<bool, EvalError> {
    let config = field(&node.fields, name);
    if config.is_null() {
        Ok(default)
    } else {
        expr::evaluate_in(config, node.configs(), context).map(|value| expr::truthy(&value))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    #[test]
    fn native_model_query_toggle_uses_live_values_and_releases_with_its_state() {
        let graphs = GraphStore::from_json(&serde_json::to_vec(&json!({
            "version":1,"bodies":{},"missing":[],"graphs":[{
                "index":42,"items":3,"states":[0],"entries":[1,2],"remote":[],"sync_vars":[],
                "containers":{},"unknown_nodes":[],"fields":{},
                "header":{"m_nodesBitCount":2,"m_statesBitCount":1,
                    "m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1},"nodes":[
                    {"pos":0,"class":"STU_33A46033","uid":0,"rid":0,"remote":-1,"state":0,
                     "client_only":false,"server_only":false,"fields":{
                        "m_2BBEEAB8":true,"m_ADEB6E05":false,
                        "m_7E42F868":{"$":"STUConfigVarDynamic","m_identifier":10,"m_60DB8F99":1}}},
                    {"pos":1,"class":"STUStatescriptEntryGameMessage","uid":1,"rid":1,
                     "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000002"},
                        "m_outPlug":{"$":"Plug","links":[[0,"m_F198FD3A"]]}}},
                    {"pos":2,"class":"STUStatescriptEntry","uid":2,"rid":2,
                     "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_outPlug":{"$":"Plug","links":[[0,"m_beginPlug"]]}}}
                ]
            }]
        })).unwrap()).unwrap();
        let mut world = EmptyWorld;
        let mut component = Component::start(
            Arc::new(graphs),
            7,
            Variables::from([(10, Value::Bool(false))]),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        let snapshot = component.snapshot().unwrap();
        assert!(snapshot.diagnostics.is_empty(), "{snapshot:#?}");
        assert!(
            snapshot.instances[&1]
                .states
                .get(&0)
                .is_some_and(|state| state.active),
            "{snapshot:#?}"
        );
        assert!(component.model_query_enabled(&mut world).unwrap());
        component
            .set_entity_variable(10, Value::Bool(true), &mut world)
            .unwrap();
        assert!(!component.model_query_enabled(&mut world).unwrap());
        component
            .queue_message(1, 0x0240_0000_0000_0002, Variables::new())
            .unwrap();
        component.run_now(&mut world).unwrap();
        assert!(component.model_query_enabled(&mut world).unwrap());
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_attachment_caches_its_begin_payload_and_releases_with_the_state() {
        const FIRST: u32 = 0xa000_0101;
        const NEXT: u32 = 0xa000_0201;
        let graphs = GraphStore::from_json(&serde_json::to_vec(&json!({
            "version":1,"bodies":{},"missing":[],"graphs":[{
                "index":42,"items":4,"states":[0],"entries":[1,2,3],"remote":[],"sync_vars":[],
                "containers":{},"unknown_nodes":[],"fields":{},
                "header":{"m_nodesBitCount":2,"m_statesBitCount":1,
                    "m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1},
                "nodes":[
                    {"pos":0,"class":"STU_72DDE005","uid":0,"rid":0,"remote":-1,"state":0,
                     "client_only":false,"server_only":false,"fields":{
                        "m_2BBEEAB8":true,"m_ADEB6E05":false,
                        "m_3E3E203A":{"$":"STUConfigVarDynamic","m_identifier":10,"m_60DB8F99":1},
                        "m_888BCD8B":{"$":"STUConfigVarBone","m_bone":"0x088000000000008C","m_resourceKey":null},
                        "m_4B679A9F":{"$":"STUConfigVarVec3","m_value":{"X":0.5,"Y":1.0,"Z":2.0}},
                        "m_32E43969":{"$":"STUConfigVarInt","m_value":0}}},
                    {"pos":1,"class":"STUStatescriptEntryGameMessage","uid":1,"rid":1,
                     "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000002"},
                        "m_outPlug":{"$":"Plug","links":[[0,"m_F198FD3A"]]}}},
                    {"pos":2,"class":"STUStatescriptEntryGameMessage","uid":2,"rid":2,
                     "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000003"},
                        "m_outPlug":{"$":"Plug","links":[[0,"m_beginPlug"]]}}},
                    {"pos":3,"class":"STUStatescriptEntry","uid":3,"rid":3,
                     "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_outPlug":{"$":"Plug","links":[[0,"m_beginPlug"]]}}}
                ]
            }]
        })).unwrap()).unwrap();
        let mut world = EmptyWorld;
        let mut component = Component::start(
            Arc::new(graphs),
            7,
            Variables::from([(10, Value::Entity(FIRST))]),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        let snapshot = component.snapshot().unwrap();
        assert!(snapshot.diagnostics.is_empty(), "{snapshot:#?}");
        assert!(
            snapshot.instances[&1]
                .states
                .get(&0)
                .is_some_and(|state| state.active),
            "{snapshot:#?}"
        );
        let initial = *component.native_attachment().unwrap();
        assert_eq!(initial.parent, FIRST);
        assert_eq!(initial.bone, 0x8c);
        assert_eq!(initial.offset, [0.5, 1.0, 2.0]);
        assert_eq!(initial.max_distance, -1.0);
        assert_eq!(initial.secondary_offset, None);
        assert_eq!(initial.angle, Some(0.0));
        assert!(!initial.relative_motion);
        assert!(!initial.collision_flag);
        component
            .set_entity_variable(10, Value::Entity(NEXT), &mut world)
            .unwrap();
        assert_eq!(component.native_attachment(), Some(&initial));
        component
            .queue_message(1, 0x0240_0000_0000_0002, Variables::new())
            .unwrap();
        component.run_now(&mut world).unwrap();
        assert!(component.native_attachment().is_none());
        component
            .queue_message(1, 0x0240_0000_0000_0003, Variables::new())
            .unwrap();
        component.run_now(&mut world).unwrap();
        assert_eq!(component.native_attachment().unwrap().parent, NEXT);
        assert!(component.snapshot().unwrap().diagnostics.is_empty());
    }
}
