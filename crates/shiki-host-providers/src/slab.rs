//! Generational handles: the low half selects an entry, the high half must
//! match its generation. A released handle never names a later entry.
pub struct Slab<T> {
    entries: Vec<(u32, Option<T>)>,
    free: Vec<u32>,
    live: usize,
}

impl<T> Default for Slab<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            free: Vec::new(),
            live: 0,
        }
    }
}

impl<T> Slab<T> {
    pub fn insert(&mut self, value: T) -> u64 {
        let index = self.free.pop().unwrap_or_else(|| {
            self.entries.push((1, None));
            u32::try_from(self.entries.len() - 1).expect("handle table")
        });
        let entry = &mut self.entries[index as usize];
        entry.1 = Some(value);
        self.live += 1;
        u64::from(entry.0) << 32 | u64::from(index)
    }

    pub fn get(&self, handle: u64) -> Option<&T> {
        let entry = self.entries.get(handle as u32 as usize)?;
        (entry.0 == (handle >> 32) as u32)
            .then_some(entry.1.as_ref())
            .flatten()
    }

    pub fn get_mut(&mut self, handle: u64) -> Option<&mut T> {
        let entry = self.entries.get_mut(handle as u32 as usize)?;
        (entry.0 == (handle >> 32) as u32)
            .then_some(entry.1.as_mut())
            .flatten()
    }

    pub fn remove(&mut self, handle: u64) -> Option<T> {
        let index = handle as u32;
        let entry = self.entries.get_mut(index as usize)?;
        if entry.0 != (handle >> 32) as u32 {
            return None;
        }
        let value = entry.1.take()?;
        self.live -= 1;
        // An exhausted generation retires the entry.
        if entry.0 < u32::MAX {
            entry.0 += 1;
            self.free.push(index);
        }
        Some(value)
    }

    pub fn len(&self) -> usize {
        self.live
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &T)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.1.as_ref().map(|v| (u64::from(e.0) << 32 | i as u64, v)))
    }
}

#[cfg(test)]
mod tests {
    use super::Slab;

    #[test]
    fn stale_handles_never_alias() {
        let mut slab = Slab::default();
        let a = slab.insert('a');
        assert_eq!(slab.remove(a), Some('a'));
        assert_eq!(slab.remove(a), None);
        let b = slab.insert('b');
        assert_eq!(a as u32, b as u32);
        assert_ne!(a, b);
        assert_eq!(
            (slab.get(a), slab.get(b), slab.get(0)),
            (None, Some(&'b'), None)
        );
        assert_eq!(slab.len(), 1);
    }
}
