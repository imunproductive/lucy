//! Tracer's Blink effect (`STU_99B885B8`, `0024` st6).
//!
//! The payload is a movement-frame stamp, not a blink count or an entity ID.
//! Native slot 51 (`0x7FF7897F7920`) consumes `m_C2440186` and queues the
//! owner's component-28 `+0x28`: frame `+8` of its current movement state.
//! The graph pulses this input from the dash action's out plug (`0024`
//! pos3 -> pos9), after scheduling the dash, without beginning the state.
//! Slot 14 (`0x7FF7897F68C0`) waits until movement has passed that stamp,
//! then retrieves movement history at stamp - 1 to place the effect.
//!
//! The observer reader (`0x7FF7897F77D0`) queues the received stamp into
//! that same list. Thus the server projects the last input's movement
//! stamp (`+0x1C0`, writer `0x7FF789BA5C20`), initially zero; the clients
//! retain the rendering queue. Begin/end do not reset it. No render queue
//! or effect entities are needed on the server.

use super::*;

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    /// Consume the effect input, including while dormant, without beginning
    /// or restarting the state (native base plug enter `0x7FF78AA83D80`).
    pub(super) fn blink_input(&mut self, key: StateKey, node: &Node) -> bool {
        let site = self.site(key.instance, node);
        let Some(frame) = self.world.movement_frame(site) else {
            self.report(site, Issue::UnsupportedField("owner movement frame"));
            return false;
        };
        let state = self
            .machine
            .snapshot
            .instances
            .get_mut(&key.instance)
            .expect("blink instance")
            .states
            .entry(key.raw)
            .or_insert_with(|| State::dormant(StateKind::Blink { frame: 0 }));
        state.kind = StateKind::Blink { frame };
        true
    }
}
