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
}
