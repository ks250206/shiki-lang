//! One store and one instance for several calls, and the resources that the
//! caller owns in it (ADR 0364 section 6). A process has at most one session,
//! so the end of the process ends no other.
use crate::{Failure, Usage, value::Handles, wire};
use wasmtime::{
    Store,
    component::{Component, Instance, ResourceAny, ResourceType},
};

/// Values by a slot number and a generation. A generation never comes back.
struct Table<T> {
    slots: Vec<Slot<T>>,
    limit: usize,
    acquired: u64,
}

struct Slot<T> {
    /// That of the entry, or of the next one. 0 retires the slot.
    generation: u32,
    /// With its place in the order of acquisition.
    entry: Option<(u64, T)>,
}

fn id(slot: usize, generation: u32) -> u64 {
    u64::from(generation) << 32 | slot as u64
}

impl<T> Table<T> {
    fn new(limit: usize) -> Self {
        Self {
            slots: Vec::new(),
            limit,
            acquired: 0,
        }
    }

    /// How many more entries it can take.
    fn room(&self) -> usize {
        let free = |s: &&Slot<T>| s.entry.is_none() && s.generation > 0;
        self.limit - self.slots.len() + self.slots.iter().filter(free).count()
    }

    fn insert(&mut self, value: T) -> Option<u64> {
        let free = |s: &Slot<T>| s.entry.is_none() && s.generation > 0;
        let slot = match self.slots.iter().position(free) {
            Some(slot) => slot,
            None if self.slots.len() < self.limit => {
                self.slots.push(Slot {
                    generation: 1,
                    entry: None,
                });
                self.slots.len() - 1
            }
            None => return None,
        };
        self.acquired += 1;
        let found = &mut self.slots[slot];
        found.entry = Some((self.acquired, value));
        Some(id(slot, found.generation))
    }

    fn get(&self, handle: u64) -> Result<&T, Failure> {
        let (slot, generation) = (handle as u32 as usize, (handle >> 32) as u32);
        let known = self.slots.get(slot).filter(|_| generation > 0);
        let known = known.ok_or_else(|| refused("invalid WIT resource"))?;
        match &known.entry {
            Some((_, value)) if known.generation == generation => Ok(value),
            _ if known.generation == 0 || generation < known.generation => {
                Err(refused("WIT resource was dropped or transferred"))
            }
            // Nobody has seen the next generation of a free slot.
            _ => Err(refused("invalid WIT resource")),
        }
    }

    /// `handle` is one that `get` finds.
    fn remove(&mut self, handle: u64) -> Option<T> {
        let slot = self.slots.get_mut(handle as u32 as usize)?;
        let (_, value) = slot.entry.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        Some(value)
    }

    /// Everything that is left, the newest first.
    fn drain(&mut self) -> Vec<T> {
        let mut left: Vec<_> = (0..self.slots.len())
            .filter_map(|slot| {
                let slot = &mut self.slots[slot];
                let entry = slot.entry.take()?;
                slot.generation = slot.generation.wrapping_add(1);
                Some(entry)
            })
            .collect();
        left.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        left.into_iter().map(|(_, value)| value).collect()
    }
}

/// The guest has not run, and the session stays as it was.
pub fn refused(message: impl Into<String>) -> Failure {
    Failure::new(wire::REFUSED, message)
}

pub struct Resources {
    table: Table<(ResourceAny, u32)>,
    /// The number of a type is its place here.
    types: Vec<ResourceType>,
}

impl Resources {
    pub fn new(limit: usize) -> Self {
        Self {
            table: Table::new(limit),
            types: Vec::new(),
        }
    }

    /// Checks the generation, and that the resource has the type that the
    /// function expects and the type that the caller names.
    pub fn find(
        &self,
        (kind, handle): (u32, u64),
        expected: &ResourceType,
    ) -> Result<ResourceAny, Failure> {
        let (resource, actual) = self.table.get(handle)?;
        if *actual != kind || resource.ty() != *expected {
            return Err(refused("WIT resource has another type"));
        }
        Ok(*resource)
    }

    pub fn remove(&mut self, handle: u64) -> Option<ResourceAny> {
        self.table.remove(handle).map(|(resource, _)| resource)
    }

    pub fn room(&self) -> usize {
        self.table.room()
    }

    pub fn full(&self) -> Failure {
        refused(format!(
            "WIT session has no room for another resource (limit {})",
            self.table.limit
        ))
    }

    pub fn insert(&mut self, resource: ResourceAny) -> Result<(u32, u64), Failure> {
        let ty = resource.ty();
        let kind = match self.types.iter().position(|t| *t == ty) {
            Some(kind) => kind,
            None => {
                self.types.push(ty);
                self.types.len() - 1
            }
        } as u32;
        let handle = self.table.insert((resource, kind));
        Ok((kind, handle.ok_or_else(|| self.full())?))
    }

    pub fn drain(&mut self) -> Vec<ResourceAny> {
        let left = self.table.drain();
        left.into_iter().map(|(resource, _)| resource).collect()
    }
}

pub struct Session {
    pub(crate) store: Store<Usage>,
    pub(crate) instance: Instance,
    pub(crate) component: Component,
    pub(crate) resources: Resources,
}

/// Takes the arguments out of the table once all of them are valid. A resource
/// cannot move while the same call borrows it, or move twice.
pub fn transfer(handles: &mut Handles<'_>) -> Result<(), Failure> {
    let Some(table) = &mut handles.table else {
        return Ok(());
    };
    for (i, handle) in handles.owned.iter().enumerate() {
        if handles.lent.contains(handle) {
            return Err(refused("WIT resource is borrowed by the same call"));
        }
        if handles.owned[..i].contains(handle) {
            return Err(refused(
                "WIT resource is transferred twice by the same call",
            ));
        }
    }
    for handle in &handles.owned {
        table.remove(*handle);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why<T: std::fmt::Debug>(result: Result<T, Failure>) -> String {
        let e = result.unwrap_err();
        assert_eq!(e.kind, wire::REFUSED);
        e.message
    }

    const GONE: &str = "WIT resource was dropped or transferred";
    const INVALID: &str = "invalid WIT resource";

    #[test]
    fn a_used_slot_has_a_new_generation() {
        let mut table = Table::new(2);
        let (a, b) = (table.insert('a').unwrap(), table.insert('b').unwrap());
        assert_eq!((a, b), (1 << 32, 1 << 32 | 1));
        assert_eq!((table.room(), table.insert('x')), (0, None));
        assert_eq!(table.remove(a), Some('a'));
        assert_eq!(why(table.get(a)), GONE);
        assert_eq!(why(table.get(2 << 32)), INVALID, "not handed out yet");
        let c = table.insert('c').unwrap();
        assert_eq!(c, 2 << 32);
        assert_eq!(why(table.get(a)), GONE);
        assert_eq!((table.get(b).unwrap(), table.get(c).unwrap()), (&'b', &'c'));
        for forged in [0, 1, 2, 7 << 32, 1 << 32 | 2, u64::MAX] {
            assert_eq!(why(table.get(forged)), INVALID, "{forged:x}");
        }
        assert_eq!(table.drain(), ['c', 'b'], "the newest first");
        assert_eq!(why(table.get(b)), GONE);
        assert_eq!(why(table.get(c)), GONE);
    }

    #[test]
    fn a_slot_retires_after_its_last_generation() {
        let mut table = Table::new(2);
        table.insert('a').unwrap();
        table.slots[0].generation = u32::MAX;
        let last = u64::from(u32::MAX) << 32;
        assert_eq!(table.get(last).unwrap(), &'a');
        table.remove(last);
        assert_eq!(why(table.get(last)), GONE);
        assert_eq!(table.room(), 1);
        assert_eq!(table.insert('b').unwrap(), 1 << 32 | 1);
        assert_eq!(table.insert('c'), None, "the slot does not come back");
        assert_eq!(why(table.get(0)), INVALID);
    }
}
