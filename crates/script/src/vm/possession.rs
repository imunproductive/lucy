//! The states that hold a controller's bodies (component 44,
//! [`crate::expr::BodyPossession`]): D.Va's mech (`026A`), RIP-Tire
//! (`0232`), Echo's Duplicate (`19EB`), and the possessions of `01CB` and
//! Elimination's `0D5E`.
//!
//! Both classes are server-only: the client has no registration of either
//! and runs them as plain states, so what they hold is read from their
//! authored uses and from component 44's client readers [INFERENCE]:
//!
//! - `STU_5AFB02C7` {`m_F3E612FD` controller, `m_50D63347` body} gives the
//!   controller the body's control, and at its end the one before.
//! - `STU_CA861E44` {`m_F3E612FD` controller, `m_C98661CF` body} wraps it in
//!   the three hero graphs and is the controller's view target. Echo's body
//!   holds one on itself for life (rid39), and Duplicate's (rid3) outlives
//!   its control (st10 aborts st3 alone).
//! - Its `m_ABB82E7C` makes the body the player's primary one. Only Echo
//!   sets it: her copy runs a hero's own graphs, which find their player
//!   with `DB742151(owner)`, and `19EB` keeps her controller in #9737 since
//!   that query fails on her own body meanwhile. D.Va and Junkrat ask
//!   `DB742151(owner)` of the body they left inside the state.
//! - `m_039F7BEA` (D.Va, Echo) and `m_27B227B7` (the mech, the copy) stay
//!   unread: nothing in the client or the graphs tells what they select.
use super::{
    Issue, Node, PossessionChange, PossessionRequest, StateKey, Value, Vm, World, field,
    targets::is_set,
};

impl<'graph, 'world, 'machine, W: World + ?Sized> Vm<'graph, 'world, 'machine, W> {
    /// Begin the state's hold; the controller it holds. A body nobody
    /// controls (no controller), or a named body that is gone, has none.
    pub(super) fn begin_possession(&mut self, key: StateKey, node: &Node) -> Option<u32> {
        let site = self.site(key.instance, node);
        let view = node.class == "STU_CA861E44";
        let body = if view { "m_C98661CF" } else { "m_50D63347" };
        let mut named = |path, issue| match self.evaluate(
            key.instance,
            node,
            field(&node.fields, path),
            None,
        )? {
            Value::Null | Value::Entity(0) => None,
            Value::Entity(entity) => Some(entity),
            _ => {
                self.report(site, Issue::UnsupportedField(issue));
                None
            }
        };
        let controller = named("m_F3E612FD", "possession controller")?;
        let body = named(body, "possession body")?;
        if self.world.set_possession(PossessionChange {
            site,
            controller,
            request: if view {
                PossessionRequest::View {
                    body,
                    primary: is_set(field(&node.fields, "m_ABB82E7C")),
                }
            } else {
                PossessionRequest::Control(body)
            },
        }) {
            Some(controller)
        } else {
            self.report(site, Issue::UnsupportedField("possession hold"));
            None
        }
    }
}
