//! What the 1.74 client does with the statescript chunks it receives, as far
//! as which script instances it then has. For tests: a server that numbers
//! or orders an entity's chunks wrong looks fine to a reader that takes each
//! chunk as it comes, and crashes the client.

use crate::wire::{self, DeltaInstance};
use lucy_core::bits::{BitError, BitReader, BitWriter};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A chunk, or one part of it, as it stands in an entity's record.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub first: u32,
    pub span: u32,
    /// The part's number and whether it is the last.
    pub part: Option<(u16, bool)>,
    /// The payload's bits.
    pub width: usize,
    pub data: Vec<u8>,
}

impl Chunk {
    /// Reads what [`wire::chunk`] and [`wire::chunk_parts`] write.
    pub fn read(bits: &mut BitReader<'_>) -> Result<Self, BitError> {
        let first = bits.w_u32()?;
        let span = bits.w_var()?;
        let part = if bits.bit()? {
            Some((bits.w_u16()?, bits.bit()?))
        } else {
            None
        };
        let width = bits.w_var()? as usize;
        Ok(Self {
            first,
            span,
            part,
            width,
            data: bits.raw_bits(width)?,
        })
    }
}

/// The parts of one chunk, or the whole of it as part 0.
#[derive(Debug, Default)]
struct Queued {
    parts: BTreeMap<u16, (usize, Vec<u8>)>,
    /// The last part's number, once it came.
    end: Option<u16>,
    /// The tick of the datagram that brought it.
    tick: u32,
}

/// The script host of one entity.
#[derive(Debug, Default)]
struct Host {
    /// The newest chunk applied (`host+0x908`).
    applied: u32,
    /// The frame of the newest payload applied (`host+0x900`).
    frame: u32,
    /// The chunks that wait, by (last, first) number.
    queue: BTreeMap<(u32, u32), Queued>,
    instances: BTreeSet<u16>,
}

/// The script hosts of one client.
#[derive(Debug, Default)]
pub struct ScriptHosts {
    hosts: HashMap<u32, Host>,
}

impl ScriptHosts {
    /// The entity's destroy arrived: its host goes with it.
    pub fn destroy(&mut self, entity: u32) {
        self.hosts.remove(&entity);
    }

    /// The script instances the client has on `entity`.
    pub fn instances(&self, entity: u32) -> impl Iterator<Item = u16> + '_ {
        self.hosts
            .get(&entity)
            .into_iter()
            .flat_map(|host| host.instances.iter().copied())
    }

    /// `chunk` of `entity` came in the datagram of `tick`. The queue is
    /// taken in order (`0x7FF78991E630`): a chunk up to the newest applied
    /// is dropped, one that begins past the next waits. An error is what
    /// the client can't apply: it would crash or lose the frame for good.
    pub fn receive(&mut self, entity: u32, chunk: Chunk, tick: u32) -> Result<(), String> {
        let host = self.hosts.entry(entity).or_default();
        let last = chunk.first + chunk.span;
        let queued = host.queue.entry((last, chunk.first)).or_default();
        let (number, end) = chunk.part.unwrap_or((0, true));
        queued.parts.insert(number, (chunk.width, chunk.data));
        if end {
            queued.end = Some(number);
        }
        queued.tick = tick;
        while let Some(entry) = host.queue.first_entry() {
            let (last, first) = *entry.key();
            if last > host.applied {
                let complete = entry
                    .get()
                    .end
                    .is_some_and(|end| entry.get().parts.len() == usize::from(end) + 1);
                if !complete || first > host.applied + 1 {
                    break;
                }
                let queued = entry.remove();
                host.applied = last;
                host.apply(first == 0, queued).map_err(|error| {
                    format!("entity {entity:08X}, chunk {first}..{last}: {error}")
                })?;
            } else {
                entry.remove();
            }
        }
        Ok(())
    }
}

impl Host {
    fn apply(&mut self, full: bool, queued: Queued) -> Result<(), String> {
        // `0x7FF78991FE30` joins the parts.
        let mut payload = BitWriter::new();
        for (width, data) in queued.parts.values() {
            payload
                .raw_bits(data, *width)
                .map_err(|error| error.to_string())?;
        }
        let mut bits = BitReader::with_range(payload.as_bytes(), 0, payload.bit_len())
            .map_err(|error| error.to_string())?;
        let (frame, listed) = if full {
            let (frame, listed) =
                wire::full_instances(&mut bits).map_err(|error| error.to_string())?;
            (
                frame,
                listed.into_iter().map(DeltaInstance::Described).collect(),
            )
        } else {
            wire::delta_instances(&mut bits).map_err(|error| error.to_string())?
        };
        // An owner frame not past the last one is read past
        // (`0x7FF78991E050` returns 2), yet its chunk counts as applied: the
        // server never sends its changes again. A frame without a command
        // frame has its datagram's.
        if let Some(frame) = frame.filter(|&frame| frame <= self.frame) {
            return Err(format!(
                "an owner frame of command {frame}, not past {}, is read past",
                self.frame
            ));
        }
        self.frame = frame.unwrap_or(queued.tick);
        if full {
            // `0x7FF78991ECA0` ends the instances the frame doesn't list.
            self.instances.clear();
        }
        let mut parents = Vec::new();
        for instance in listed {
            match instance {
                DeltaInstance::Removed(id) => {
                    self.instances.remove(&id);
                }
                DeltaInstance::Described((id, _, _, parent)) => {
                    self.instances.insert(id);
                    parents.extend(parent.map(|(parent, _)| (id, parent)));
                }
                // Looked up by number and used unchecked
                // (`0x7FF78991F1AD`, `0x7FF78991BA5C`).
                DeltaInstance::Changed(id) if !self.instances.contains(&id) => {
                    return Err(format!("a change of instance {id}, which it doesn't have"));
                }
                DeltaInstance::Changed(_) => {}
            }
        }
        // The parent too (`0x7FF78991F2F9`).
        for (id, parent) in parents {
            if !u16::try_from(parent).is_ok_and(|parent| self.instances.contains(&parent)) {
                return Err(format!(
                    "instance {id} in instance {parent}, which it doesn't have"
                ));
            }
        }
        Ok(())
    }
}
