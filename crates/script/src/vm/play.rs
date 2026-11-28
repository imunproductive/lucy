//! PlayScript actions on this entity and other bodies.
//!
//! The client's run (0x7FF789816D50) resolves `m_69F4B52C` first, then
//! legacy `m_script`. GraphWithOverrides is a value tree keyed by 4065
//! (graph) and schema variable ids (0x7FF789C158D0/C155D0). Overrides are
//! evaluated in the caller, separate from the start-entry parameters.
//! There is no graph/hero whitelist: victim helpers must be able to play
//! their own reaction graphs (Flashbang/Sleep 224E, EMP 0B1F).
//!
//! Parameters are arrays (1BA7C60). Policy (`m_AA4DE426`) 0 keeps a
//! running instance, 2 reuses it, 3 replaces it; otherwise a new root
//! instance is made. Start entries take the parameters and caller.

use super::*;

/// The health pack graph `0046`: its ModifyHealth st0 is the pack's heal
/// (the Workshop's Event Was Health Pack, `lucy_sim::combat`).
pub const HEALTH_PACK: u32 = 0x0046;

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn play_script(&mut self, id: u16, node: &Node) -> Result<(), InitFault> {
        let mut resolved = None;
        for name in ["m_69F4B52C", "m_script"] {
            let config = field(&node.fields, name);
            if config.is_null() {
                continue;
            }
            let Some(value) = self.evaluate(id, node, config, None) else {
                return Ok(());
            };
            let (resource, variables) = match value {
                Value::Asset(guid) => (guid, Variables::new()),
                Value::Map(entries) => {
                    let mut resource = 0;
                    let mut variables = Variables::new();
                    for (key, value) in entries {
                        let Value::Integer(key) = key else {
                            continue;
                        };
                        if key == 0x4065 {
                            if let Value::Asset(guid) = value {
                                resource = guid;
                            }
                        } else if let Ok(key) = u32::try_from(key) {
                            variables.insert(key, value);
                        }
                    }
                    (resource, variables)
                }
                _ => continue,
            };
            if resource >> 48 == 0x0580 {
                resolved = Some((resource as u32, variables));
                break;
            }
        }
        let Some((graph, variables)) = resolved else {
            return Ok(());
        };
        let entity = self.machine.snapshot.entity;
        let Some(targets) = self.evaluate(id, node, field(&node.fields, "m_targets"), None) else {
            return Ok(());
        };
        let targets: Vec<u32> = match targets {
            Value::Entity(target) => vec![target],
            Value::Array(items) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Entity(target) => Some(*target),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        if targets.is_empty() {
            return Ok(());
        }
        let Some(parameters) = self.play_parameters(id, node) else {
            return Ok(());
        };
        let policy = node
            .fields
            .get("m_AA4DE426")
            .and_then(Json::as_i64)
            .unwrap_or(0);
        let creator = match field(&node.fields, "m_6D7701B7") {
            Json::Null => self.source_of(id),
            config => self
                .evaluate(id, node, config, None)
                .and_then(|value| expr::to_entity(&value))
                .unwrap_or_else(|| self.source_of(id)),
        };
        let site = self.site(id, node);
        for target in targets {
            if target == entity {
                self.play_here(graph, &variables, &parameters, policy, creator, entity)?;
                continue;
            }
            // Another entity's: a world that plays none there leaves it.
            let request = PlayRequest {
                target,
                graph,
                variables: variables.clone(),
                creator,
                parameters: parameters.clone(),
                policy,
                caller: entity,
                site,
            };
            self.world.play_script(site, request);
        }
        Ok(())
    }

    /// Play `graph` on this entity with its start entries' `parameters`:
    /// `policy` 0 keeps a running instance, 2 restarts its entries, 3
    /// replaces it, others add another.
    pub(super) fn play_here(
        &mut self,
        graph: u32,
        variables: &Variables,
        parameters: &[(u64, Value)],
        policy: i64,
        source: u32,
        caller: u32,
    ) -> Result<(), InitFault> {
        let running: Vec<u16> = self
            .machine
            .snapshot
            .instances
            .iter()
            .filter(|(_, instance)| instance.graph == graph)
            .map(|(&running, _)| running)
            .collect();
        let target = match (policy, running.first()) {
            (0, Some(_)) => return Ok(()),
            (2, Some(&running)) => running,
            _ => {
                if policy == 3 {
                    for running in running {
                        self.destroy(running)?;
                    }
                }
                let created = u16::try_from(self.machine.next_id)
                    .map_err(|_| InitFault::InstanceIdExhausted)?;
                let mut root = Root::new(created, graph);
                if let Some(definition) = self.graphs.graph(graph) {
                    bind_defaults(&mut root, definition)?;
                }
                root.variables.extend(variables.clone());
                if !self.create(created, graph, None, root.variables, source)? {
                    return Ok(());
                }
                created
            }
        };
        for (&key, value) in variables {
            self.write(VarKey::Instance(target, key), value.clone())?;
        }
        self.start_entries(target, parameters, caller)
    }

    /// A PlayScript's (or `STU_CB4905E9`'s) `m_params` rows: each key with
    /// its value as an array (1BA7C60). None: a value can't be evaluated.
    pub(super) fn play_parameters(&mut self, id: u16, node: &Node) -> Option<Vec<(u64, Value)>> {
        let mut parameters = Vec::new();
        for row in array_field(&node.fields, "m_params") {
            let Some(key) = row.get("m_B5051BCE").and_then(asset_guid) else {
                continue;
            };
            let value = match field(row, "m_value") {
                Json::Null => Value::Array(Vec::new()),
                config => match self.evaluate_value(id, node, config, None)? {
                    Value::Array(items) => Value::Array(items),
                    Value::Null => Value::Array(Vec::new()),
                    value => Value::Array(vec![value]),
                },
            };
            parameters.push((key, value));
        }
        Some(parameters)
    }

    /// `Instance.start_entries`: bind each start entry's named parameters,
    /// then queue it. A parameter of one item binds as the item, as the
    /// client's binder does (`sub_7FF78AAA5950` copies each parameter and
    /// `sub_7FF789E78020` replaces a plain array of one by its item): the
    /// Workshop's Chase Variable `1CCF` reads its rate and destination
    /// (`#2316`, `#13151`) with `STU_77B0987E`, which takes only a value
    /// tree, not an array holding one.
    pub(super) fn start_entries(
        &mut self,
        id: u16,
        parameters: &[(u64, Value)],
        caller: u32,
    ) -> Result<(), InitFault> {
        let graph = self.graph(id);
        for &position in graph.entries.iter().flatten() {
            let Some(entry) = graph.node(position) else {
                continue;
            };
            if entry.client_only || entry.class != "STU_BB4AC733" {
                continue;
            }
            let disabled = field(&entry.fields, "m_5AEA0A51");
            if disabled.as_bool() == Some(true) || disabled.as_i64().is_some_and(|flag| flag != 0) {
                continue;
            }
            for (key, value) in parameters {
                let row = array_field(&entry.fields, "m_params").iter().find(|row| {
                    row.get("m_B5051BCE").and_then(asset_guid) == Some(*key)
                        && !field(row, "m_out_Var").is_null()
                });
                if let Some(row) = row {
                    let value = match value {
                        Value::Array(items) if items.len() == 1 => items[0].clone(),
                        value => value.clone(),
                    };
                    self.bind_start_value(id, entry, field(row, "m_out_Var"), value)?;
                }
            }
            let source = field(&entry.fields, "m_B60ABDA4");
            if !source.is_null() && expr::valid_entity(caller) {
                self.bind_start_value(id, entry, source, Value::Entity(caller))?;
            }
            self.post(id, Event::Entry(position))?;
        }
        Ok(())
    }

    pub(super) fn bind_start_value(
        &mut self,
        id: u16,
        entry: &Node,
        target: &Json,
        value: Value,
    ) -> Result<(), InitFault> {
        match expr::lvalue(target) {
            Ok(Some(target)) => self.write(source_key(id, target), value),
            Ok(None) => Ok(()),
            Err(error) => {
                self.report(self.site(id, entry), Issue::Expression(error));
                Ok(())
            }
        }
    }

    /// A networked action with a remote index ran: keep it for the
    /// clients' frames, with the values its remote sync list
    /// (`m_BF5B22B7`, `STUStatescriptRemoteSyncVar`: the variable
    /// `m_0D09D2D9`, its scope `m_56341592`, 0 the instance's, 1 the
    /// entity's) has as it runs. A remote index (`m_remoteSyncNodes`) is
    /// how the server tells the clients that the node ran: the client
    /// runs the node it names from the frame's remote messages (104319
    /// A0CCA0), and the owner's client records the actions it predicted
    /// itself (the base run, 0x7FF78AA7EBA0, host vt+312 with the node's
    /// uid). Any entity's graphs: the mode entity's (`0F4A`'s music and
    /// countdown messages), a body's (`01C7`'s hit and elimination
    /// effects), the wheel's, a Workshop action's (Small and Big
    /// Message's `STU_100EF8C2`).
    pub(super) fn record_frame_action(&mut self, id: u16, node: &Node) {
        if node.remote < 0 || !node.is_action() || !node.is_networked() {
            return;
        }
        let values = remote_sync_variables(node)
            .map(|variable| {
                let key = source_key(id, variable);
                let owner = match variable.scope {
                    Scope::Instance => id,
                    Scope::Entity => 0,
                };
                (owner, variable.id, self.machine.value(key, None))
            })
            .collect();
        let instance = &self.machine.snapshot.instances[&id];
        let instance_start_ms = instance.start_ms;
        let owner = self.machine.in_message || wheel::GRAPHS.contains(&instance.graph);
        let actions = &mut self.machine.snapshot.frame_actions;
        let serial = actions.last().map_or(1, |last| last.serial.wrapping_add(1));
        actions.push(FrameAction {
            serial,
            instance: id,
            instance_start_ms,
            node: node.pos,
            time_ms: self.machine.now_ms,
            values: Arc::new(values),
            owner,
        });
        if actions.len() > MAX_FRAME_ACTIONS {
            actions.remove(0);
        }
    }
}

/// The variables a networked action's remote sync list names
/// ([`Vm::record_frame_action`]); a row of another shape names none.
fn remote_sync_variables(node: &Node) -> impl Iterator<Item = Variable> + '_ {
    array_field(&node.fields, "m_BF5B22B7")
        .iter()
        .filter(|row| field(row, "$").as_str() == Some("STUStatescriptRemoteSyncVar"))
        .filter_map(|row| {
            let id = asset_guid(field(row, "m_0D09D2D9"))
                .filter(|guid| guid >> 48 == 0x0d80 && *guid as u16 != 0)?
                as u16;
            let scope = match field(row, "m_56341592").as_u64()? {
                0 => Scope::Instance,
                1 => Scope::Entity,
                _ => return None,
            };
            Some(Variable {
                scope,
                id: u32::from(id),
            })
        })
}
