//! Tracer's authored recorder, state handle, and Recall lifecycle.
//! Native evidence: BA2160, BA4A00, BB2660, 7FD090 and 7FE0E0.
use super::*;
use lucy_physics::mover::{
    MoveKey,
    recorder::{Recording, RewindConfig},
};

impl<'graph, 'world, 'machine, W: World + ?Sized> Vm<'graph, 'world, 'machine, W> {
    pub(super) fn begin_recorder(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let (Some(seconds), Some(rate)) = (
            self.movement_number(key.instance, node, field(&node.fields, "m_9943A997"), 10.0),
            self.movement_number(key.instance, node, field(&node.fields, "m_4EBED643"), 10.0),
        ) else {
            return Ok(());
        };
        let config = Recording {
            seconds: seconds as f32,
            rate: rate as f32,
        };
        let identity = MoveKey {
            instance: key.instance,
            raw_state: key.raw,
            node_rid: node.rid,
            activation: u32::from(self.state(key).expect("active recorder").activation),
        };
        self.machine.recorders.insert(key, identity);
        self.machine.motions.push(Motion::Record {
            key: identity,
            config,
        });
        let target = match expr::lvalue(field(&node.fields, "m_1DEF59FA")) {
            Ok(Some(target)) => source_key(key.instance, target),
            Ok(None) => return Ok(()),
            Err(error) => {
                self.report(self.site(key.instance, node), Issue::Expression(error));
                return Ok(());
            }
        };
        self.state_mut(key)
            .expect("active recorder")
            .linked_variable = Some(target);
        self.insert_link(
            target,
            VariableLink {
                state: key,
                priority: LINK_PRIORITY,
                stack: false,
                output: LinkValue::Fixed(Value::Handle {
                    kind: 2,
                    instance: u32::from(key.instance),
                    state: key.raw,
                    extra: 0,
                }),
            },
            depth,
        )
    }

    /// The recorders of an instance that goes. The state's own end keeps
    /// them: its client class ends with an empty function (vtable
    /// `0x7FF78B530830` slot 24), and Recall ends the recorder's state in
    /// the frame its rewind begins.
    pub(super) fn drop_recorders(&mut self, instance: u16) {
        let machine = &mut *self.machine;
        machine.recorders.retain(|key, identity| {
            let kept = key.instance != instance;
            if !kept {
                machine.motions.push(Motion::EndRecord { key: *identity });
            }
            kept
        });
    }

    pub(super) fn end_rewind(&mut self, id: u16, node: &Node) {
        if let Some(seconds) =
            self.movement_number(id, node, field(&node.fields, "m_6B5DA460"), 0.0)
        {
            self.machine.motions.push(Motion::EndRewind {
                seconds: seconds as f32,
            });
        }
    }

    pub(super) fn begin_rewind(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let id = key.instance;
        let (Some(seconds), Some(duration), Some(blend_in), Some(blend_out), Some(smoothing)) = (
            self.movement_number(id, node, field(&node.fields, "m_6B5DA460"), 0.0),
            self.movement_number(id, node, field(&node.fields, "m_FAF3B2D3"), 0.0),
            self.movement_number(id, node, field(&node.fields, "m_57EB3097"), 0.0),
            self.movement_number(id, node, field(&node.fields, "m_001619B6"), 0.0),
            self.movement_number(id, node, field(&node.fields, "m_9B27B995"), 0.0),
        ) else {
            return Ok(());
        };
        let delay = f64::from((duration as f32 * 1000.0).round()).max(0.0) as u64;
        let end_ms = self.machine.now_ms.saturating_add(delay);
        self.state_mut(key).expect("active rewind").kind = StateKind::Rewind { end_ms, frames: 0 };
        self.post_after(id, delay, Event::Finish(key.raw))?;
        // BB2660 accepts only the recorder's kind-2 handle. A state payload
        // is not a substitute for having recorded real movement samples.
        let handle = self.evaluate(id, node, field(&node.fields, "m_609E2FBF"), None);
        let Some(Value::Handle {
            kind: 2,
            instance,
            state,
            ..
        }) = handle
        else {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("Recall recorder state handle"),
            );
            return Ok(());
        };
        let Ok(instance) = u16::try_from(instance) else {
            return Ok(());
        };
        let recorder_key = StateKey {
            instance,
            raw: state,
        };
        let Some(identity) = self.machine.recorders.get(&recorder_key).copied() else {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("Recall recorder never began"),
            );
            return Ok(());
        };
        // Observed normal owner path: +970=0 skips ABF230 and preserves
        // the already populated recorder. Do not invent a command-frame
        // copy window from either three seconds or the 10 Hz ring size.
        // Remote bodies fail 88A0A0's possessed-body equality guard and
        // are presented from authoritative movement records instead.
        self.machine.motions.push(Motion::Rewind {
            key: identity,
            config: RewindConfig {
                seconds: seconds as f32,
                duration: duration as f32,
                blend_in: blend_in as f32,
                blend_out: blend_out as f32,
                smoothing: smoothing as f32,
                curve: field(&node.fields, "m_DB02E9FF").as_u64().unwrap_or(0) as u8,
            },
        });
        Ok(())
    }
}
