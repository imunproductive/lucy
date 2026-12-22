//! Graph-held controller possession, shared by D.Va, RIP-Tire and Duplicate.
use super::{Issue, Node, PossessionChange, StateKey, Value, Vm, World, field};

impl<'graph, 'world, 'machine, W: World + ?Sized> Vm<'graph, 'world, 'machine, W> {
    pub(super) fn begin_possession(&mut self, key: StateKey, node: &Node) -> Option<u32> {
        let site = self.site(key.instance, node);
        let Some(Value::Entity(controller)) =
            self.evaluate(key.instance, node, field(&node.fields, "m_F3E612FD"), None)
        else {
            self.report(site, Issue::UnsupportedField("possession controller"));
            return None;
        };
        let Some(Value::Entity(body)) =
            self.evaluate(key.instance, node, field(&node.fields, "m_50D63347"), None)
        else {
            self.report(site, Issue::UnsupportedField("possession body"));
            return None;
        };
        if self.world.set_possession(PossessionChange {
            site,
            controller,
            body: Some(body),
        }) {
            Some(controller)
        } else {
            self.report(site, Issue::UnsupportedField("possession hold"));
            None
        }
    }
}
