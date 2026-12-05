//! Graph-owned health pool registration, outputs and lifetime.
//!
//! Outputless permanent pools are used by barrier entities (`0096`, `0EE4`,
//! `1A2A`, `0256`). They stay active at zero so their graphs can decide whether
//! to remove the entity or regenerate it. Temporary overhealth finishes at zero.
//! The client has no HealthPool runtime: worlds replicate component 51 instead
//! (refs report `BarrierPools.md`).

use super::*;

impl<'graph, 'world, 'machine, W: World + ?Sized> Vm<'graph, 'world, 'machine, W> {
    pub(super) fn begin_health_pool(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        if !matches!(
            self.evaluate(id, node, field(&node.fields, "m_FA3ECC43"), None),
            Some(Value::Entity(target)) if target == site.entity
        ) {
            self.report(site, Issue::UnsupportedField("health pool target"));
            return Ok(());
        }
        let Some(maximum) = self
            .evaluate(id, node, field(&node.fields, "m_amount"), Some(key))
            .and_then(pool_number)
        else {
            self.report(site, Issue::UnsupportedField("health pool capacity"));
            return Ok(());
        };
        let initial = field(&node.fields, "m_BCFDD2E9");
        let current = if initial.is_null() {
            maximum
        } else {
            let Some(current) = self.evaluate(id, node, initial, None).and_then(pool_number) else {
                self.report(site, Issue::UnsupportedField("health pool initial amount"));
                return Ok(());
            };
            current
        };
        let kind = pool_kind(field(&node.fields, "m_7E8B666C")).expect("validated pool kind");
        let pool = if health_pool_form(node) == Some(true) {
            let name = match field(&node.fields, "m_7BE02F89") {
                Json::Null => None,
                config => match self.evaluate(id, node, config, None) {
                    Some(Value::Asset(name)) => Some(name),
                    _ => {
                        self.report(site, Issue::UnsupportedField("health pool name"));
                        return Ok(());
                    }
                },
            };
            self.world
                .add_temporary_pool(site, kind, maximum, current, name)
        } else {
            self.world.add_health_pool(site, kind, maximum, current)
        };
        let Some(pool) = pool else {
            self.report(site, Issue::UnsupportedField("health pool registration"));
            return Ok(());
        };
        self.state_mut(key).expect("active health pool").kind =
            StateKind::HealthPool { pool: Some(pool) };
        if let Ok(Some(handle)) = expr::lvalue(field(&node.fields, "m_C99FAFDD")) {
            self.write(source_key(id, handle), Value::Integer(i64::from(pool)))?;
        }
        self.register_tick(key, self.machine.now_ms);
        self.publish_health_pool(key, node, current)
    }

    /// The pool's current amount to its output, the entity's totals to theirs;
    /// a temporary pool that has run out finishes its state, which takes it
    /// off the entity (its `onEnd`: `0DF3` exits its instance).
    pub(super) fn publish_health_pool(
        &mut self,
        key: StateKey,
        node: &Node,
        current: f64,
    ) -> Result<(), InitFault> {
        if let Ok(Some(output)) = expr::lvalue(field(&node.fields, "m_CEAB19E8")) {
            let output = source_key(key.instance, output);
            let current = Value::Float(current);
            if !same(&self.machine.value(output, None), &current) {
                self.write(output, current)?;
            }
        }
        if current <= 0.0 && health_pool_form(node) == Some(true) {
            self.post(key.instance, Event::Finish(key.raw))?;
        }
        self.publish_health_totals(self.site(key.instance, node))
    }

    pub(super) fn publish_health_totals(&mut self, site: Site) -> Result<(), InitFault> {
        for (variable, maximum) in [
            (OWNER_HEALTH, false),
            (HUD_HEALTH, false),
            (HUD_MAX_HEALTH, true),
        ] {
            if let Some(amount) = self
                .world
                .body_health(site, HealthScope::All, None, maximum)
            {
                let key = VarKey::Entity(variable);
                let value = Value::Float(amount);
                if !same(&self.machine.value(key, None), &value) {
                    self.write(key, value)?;
                }
            }
        }
        self.natives_changed(HEALTH_NATIVE_READS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vitals::Vitals;
    use lucy_wire::entity::ComponentValue;
    use serde_json::json;

    struct PoolWorld(Vitals);

    impl World for PoolWorld {
        fn body_health(
            &self,
            _: Site,
            scope: HealthScope,
            kind: Option<PoolKind>,
            maximum: bool,
        ) -> Option<f64> {
            Some(self.0.health_snapshot().amount(scope, kind, maximum))
        }

        fn add_health_pool(
            &mut self,
            _: Site,
            kind: PoolKind,
            maximum: f64,
            current: f64,
        ) -> Option<u32> {
            self.0.add_pool(kind, maximum, current)
        }

        fn add_temporary_pool(
            &mut self,
            _: Site,
            kind: PoolKind,
            maximum: f64,
            current: f64,
            name: Option<u64>,
        ) -> Option<u32> {
            self.0.add_temporary_pool(kind, maximum, current, name)
        }

        fn health_pool_current(&self, _: Site, pool: u32) -> Option<f64> {
            self.0.pool_current(pool)
        }

        fn remove_health_pool(&mut self, _: Site, pool: u32) -> Option<f64> {
            self.0.remove_pool(pool)
        }
    }

    fn outputless_pool(temporary: bool, initial: Option<f64>) -> Arc<GraphStore> {
        let owner = json!({"$":"STU_B5A0CAF0"});
        let number = |amount| json!({"$":"STUConfigVarFloat","m_value":amount});
        Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&json!({
                    "version":1, "bodies":{}, "missing":[], "graphs":[{
                        "index":42, "items":3, "containers":{}, "fields":{},
                        "unknown_nodes":[], "states":[1], "entries":[0,2],
                        "remote":[], "sync_vars":[],
                        "header":{
                            "m_nodesBitCount":4, "m_statesBitCount":4,
                            "m_remoteSyncNodesBitCount":4, "m_syncVarsBitCount":4
                        },
                        "nodes":[{
                            "pos":0, "uid":0, "rid":0, "remote":-1, "state":null,
                            "class":"STUStatescriptEntry", "client_only":false, "server_only":false,
                            "fields":{"m_outPlug":{"$":"Plug","links":[[1,"m_beginPlug"]]}}
                        },{
                            "pos":1, "uid":1, "rid":1, "remote":0, "state":0,
                            "class":"STUStatescriptStateHealthPool", "client_only":false, "server_only":false,
                            "fields":{
                                "m_2BBEEAB8":true, "m_FA3ECC43":owner, "m_7E8B666C":0,
                                "m_amount":number(200.0), "m_BCFDD2E9":initial.map(number),
                                "m_69A20070":{"$":"STU_FEDD683C","m_entity":owner},
                                "m_4895B8B6":null,
                                "m_64839023":{"$":"STUConfigVarBool","m_value":false},
                                "m_0E8A5C8E":{"$":"STUConfigVarBool","m_value":temporary},
                                "m_CEAB19E8":null, "m_C99FAFDD":null
                            }
                        },{
                            "pos":2, "uid":2, "rid":2, "remote":-1, "state":null,
                            "class":"STUStatescriptEntryGameMessage", "client_only":false, "server_only":false,
                            "fields":{
                                "m_gameMessage":{"m_gameMessage":"0x0240000000000002"},
                                "m_outPlug":{"$":"Plug","links":[[1,ABORT_PLUG]]}
                            }
                        }]
                    }]
                }))
                .unwrap(),
            )
            .unwrap(),
        )
    }

    #[test]
    fn outputless_pools_publish_totals_and_only_temporary_ones_finish_at_zero() {
        for temporary in [false, true] {
            // Covers both authored initialization forms: barrier supplied
            // current (Reinhardt/Sigma/Brigitte) and unset current (Zarya).
            for initial in [None, Some(175.0)] {
                let mut world = PoolWorld(Vitals::empty());
                let mut component = Component::start(
                    outputless_pool(temporary, initial),
                    42,
                    Variables::new(),
                    vec![Root::new(1, 42)],
                    0,
                    &mut world,
                    MAX_INIT_WORK,
                )
                .unwrap();
                let current = initial.unwrap_or(200.0);
                let snapshot = component.snapshot().unwrap();
                assert!(snapshot.initialization_complete());
                assert!(snapshot.diagnostics.is_empty(), "{snapshot:#?}");
                assert!(snapshot.instances[&1].states[&0].active, "{snapshot:#?}");
                assert_eq!(world.0.pool_current(1), Some(current));
                assert_eq!(world.0.maximum(), 200.0);
                assert_eq!(snapshot.variables[&OWNER_HEALTH], Value::Float(current));
                assert_eq!(snapshot.variables[&HUD_MAX_HEALTH], Value::Float(200.0));

                assert_eq!(world.0.drain_pool(1, 250.0), Some(current));
                component.advance_frame(1, &mut world).unwrap();
                let snapshot = component.snapshot().unwrap();
                assert_eq!(snapshot.variables[&OWNER_HEALTH], Value::Float(0.0));
                assert_eq!(snapshot.instances[&1].states[&0].active, !temporary);
                if temporary {
                    assert_eq!(world.0.pool_current(1), None);
                } else {
                    assert_eq!(world.0.pool_current(1), Some(0.0));
                    assert_eq!(world.0.heal(40.0), 40.0);
                    component.advance_frame(2, &mut world).unwrap();
                    assert_eq!(
                        component.snapshot().unwrap().variables[&OWNER_HEALTH],
                        Value::Float(40.0)
                    );
                    component
                        .queue_message(1, 0x0240_0000_0000_0002, Variables::new())
                        .unwrap();
                    component.run_now(&mut world).unwrap();
                    assert_eq!(world.0.pool_current(1), None);
                    assert_eq!(
                        component.snapshot().unwrap().variables[&OWNER_HEALTH],
                        Value::Float(0.0)
                    );
                }
                // Removed slots must still clear in a replacement update,
                // including when the client missed the preceding zero value.
                assert_eq!(
                    world.0.cumulative_component().fields[0],
                    Some(ComponentValue::Blob20([0; 20]))
                );
            }
        }
    }
}
