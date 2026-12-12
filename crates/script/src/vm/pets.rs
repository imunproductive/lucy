//! Graph-owned entities (`StatePet`, `STU_2CBEBF06`).
//!
//! The client has no implementation (inherited state record 160, null
//! begin/end). The authored fields are the same creation request as the
//! server-only `B6E3C77D` action. The state, rather than a hero rule, owns
//! the entity's lifetime. Research: `refs/reports/Barriers.md`.

use super::*;

impl<'graph, 'world, 'machine, W: World + ?Sized> Vm<'graph, 'world, 'machine, W> {
    pub(super) fn begin_pet(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let target = match expr::lvalue(field(&node.fields, "m_B3019338")) {
            Ok(target) => target.map(|target| source_key(id, target)),
            Err(error) => {
                self.report(site, Issue::Expression(error));
                return Ok(());
            }
        };
        let Some(creation) = self.evaluate_spawn(id, node)? else {
            return Ok(());
        };
        let Some(entity) = self.world.create_entity(site, creation) else {
            self.report(site, Issue::UnsupportedState(node.class.clone()));
            return Ok(());
        };
        if let Some(state) = self.state_mut(key) {
            state.kind = StateKind::CreateEntity {
                entity: Some(entity),
            };
        }
        if let Some(target) = target {
            self.write(target, Value::Entity(entity))?;
        }
        Ok(())
    }

    /// The Pet states whose entity is gone (`retired`) end: the pet holds
    /// its state as the state holds it. Zarya's barriers rest on it: a
    /// broken bubble (`0256` dies at zero, rid2 → rid7 removes it) must end
    /// the Invincible state under her `0244` rid7 / `025C` rid24 Pet, and no
    /// other path of hers ends it before the ability's 2 s (no graph of hers
    /// takes the bubble's `0053`); Reinhardt's barrier going down when it
    /// breaks is the same (`0095` pos51). Inference: the class has no client
    /// code (`refs/reports/BarrierHeroes.md` "ZaryaBarrier").
    pub(super) fn end_retired_pets(
        &mut self,
        retired: impl Fn(u32) -> bool,
    ) -> Result<(), InitFault> {
        let retired = &retired;
        let keys: Vec<StateKey> = self
            .machine
            .snapshot
            .instances
            .iter()
            .flat_map(|(&instance, snapshot)| {
                snapshot
                    .states
                    .iter()
                    .filter_map(move |(&raw, state)| match state.kind {
                        StateKind::CreateEntity {
                            entity: Some(entity),
                        } if state.active && retired(entity) => Some(StateKey { instance, raw }),
                        _ => None,
                    })
            })
            .collect();
        for key in keys {
            let pet = self
                .graph(key.instance)
                .state(usize::from(key.raw))
                .is_some_and(|node| node.class == "STUStatescriptStatePet");
            if !pet {
                continue;
            }
            // Its entity is gone already: the end has nothing to destroy.
            if let Some(state) = self.state_mut(key) {
                state.kind = StateKind::CreateEntity { entity: None };
            }
            self.end(key, true, 0)?;
        }
        Ok(())
    }
}
