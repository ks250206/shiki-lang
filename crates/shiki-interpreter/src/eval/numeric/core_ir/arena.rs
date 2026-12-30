//! The closure environments of one run. A closure is a plain word, the index
//! of its environment, so nothing counts the references to one. Once enough
//! environments were made, the VM marks those that its registers still reach
//! and gives the others' slots to new closures.
use super::Value;
use crate::array::{Buffer, Kind};
use shiki_syntax::Literal;
use std::collections::HashSet;

/// One closure environment field.
#[derive(Clone)]
pub(super) enum Field {
    Word(u64),
    Val(Value),
}

struct Environment {
    /// The function of the closure, `FREE` for a slot without one.
    code: usize,
    fields: Vec<Field>,
}

const FREE: usize = usize::MAX;
/// The environments and fields made before the first collection.
const FIRST: usize = 1 << 14;

// Callbacks run synchronously. Keep the caller's captured slots and
// resource budget, including on nested differentiation.
pub(super) struct Arena {
    environments: Vec<Environment>,
    free: Vec<usize>,
    /// Environments and fields in use, and how many may be before a collection.
    used: usize,
    limit: usize,
    /// The run of a callback does not see the registers of its callers. It
    /// keeps every environment below this index.
    pub pinned: usize,
    pub depth: usize,
}

impl Arena {
    pub fn new() -> Self {
        Self {
            environments: vec![],
            free: vec![],
            used: 0,
            limit: FIRST,
            pinned: 0,
            depth: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.environments.len()
    }

    pub fn code(&self, index: usize) -> usize {
        self.environments[index].code
    }

    pub fn field(&self, index: usize, k: usize) -> &Field {
        &self.environments[index].fields[k]
    }

    /// Whether to `mark` and `sweep` before the next `insert`.
    pub fn full(&self) -> bool {
        self.used >= self.limit
    }

    pub fn insert(&mut self, code: usize, fields: impl Iterator<Item = Field>) -> usize {
        let index = self.free.pop().unwrap_or_else(|| {
            self.environments.push(Environment {
                code: FREE,
                fields: vec![],
            });
            self.environments.len() - 1
        });
        let slot = &mut self.environments[index];
        slot.code = code;
        slot.fields.extend(fields);
        self.used += 1 + slot.fields.len();
        index
    }

    /// Start a collection. Handles in registers count from `base`.
    pub fn mark(&self, base: usize) -> Mark<'_> {
        let mut mark = Mark {
            arena: self,
            base,
            live: vec![false; self.environments.len()],
            environments: vec![],
            values: vec![],
            seen: HashSet::new(),
            work: self.environments.len(),
            all: false,
        };
        for index in 0..self.pinned {
            mark.environment(index);
        }
        mark
    }

    /// Free what the mark did not reach. The next collection waits for as
    /// many new environments as this one had to look at, within a constant
    /// factor, so a closure costs constant time on average.
    pub fn sweep(&mut self, Reached { live, work }: Reached) {
        for (index, slot) in self.environments.iter_mut().enumerate() {
            if slot.code != FREE && !live[index] {
                self.used -= 1 + slot.fields.len();
                slot.code = FREE;
                slot.fields.clear();
                self.free.push(index);
            }
        }
        self.limit = self.used * 2 + work / 4 + FIRST;
    }
}

pub(super) struct Reached {
    live: Vec<bool>,
    work: usize,
}

/// A closure inside an array or an ADT value is an `Int`. Every integer that
/// could be a handle counts as one, which can only keep too much.
pub(super) struct Mark<'a> {
    arena: &'a Arena,
    base: usize,
    live: Vec<bool>,
    environments: Vec<usize>,
    values: Vec<&'a Value>,
    /// Shared storage that was already visited.
    seen: HashSet<*const ()>,
    work: usize,
    /// A value of a kind that the Core VM does not make.
    all: bool,
}

impl<'a> Mark<'a> {
    pub fn registers(&mut self, words: &[u64], values: &'a [Value]) {
        self.words(words);
        self.values.extend(values);
    }

    pub fn words(&mut self, words: &[u64]) {
        self.work += words.len();
        for &word in words {
            if let Some(index) = usize::try_from(word)
                .ok()
                .and_then(|handle| handle.checked_sub(self.base))
            {
                self.environment(index);
            }
        }
    }

    fn environment(&mut self, index: usize) {
        if self
            .arena
            .environments
            .get(index)
            .is_some_and(|e| e.code != FREE)
            && !std::mem::replace(&mut self.live[index], true)
        {
            self.environments.push(index);
        }
    }

    pub fn finish(mut self) -> Reached {
        loop {
            if let Some(value) = self.values.pop() {
                self.value(value);
            } else if let Some(index) = self.environments.pop() {
                for field in &self.arena.environments[index].fields {
                    match field {
                        Field::Word(word) => self.words(&[*word]),
                        Field::Val(value) => self.values.push(value),
                    }
                }
            } else {
                break;
            }
        }
        if self.all {
            self.live.fill(true);
        }
        Reached {
            live: self.live,
            work: self.work,
        }
    }

    fn value(&mut self, value: &'a Value) {
        self.work += 1;
        match value {
            Value::Lit(Literal::Int(n)) => self.words(&[*n as u64]),
            Value::Lit(_) | Value::Data(_) | Value::Tracked(..) | Value::StrView(_) => {}
            Value::Variant(_, fields, _) => {
                if !fields.is_empty() && self.seen.insert(fields.as_ptr().cast()) {
                    self.values.extend(fields.iter());
                }
            }
            Value::Record(_, fields, _) => {
                if self.seen.insert(std::sync::Arc::as_ptr(fields).cast()) {
                    self.values.extend(fields.values());
                }
            }
            Value::Array(buffer, _) => self.buffer(buffer),
            Value::Slice(window, _) => self.buffer(&window.buffer),
            _ => self.all = true,
        }
    }

    fn buffer(&mut self, buffer: &'a Buffer) {
        match buffer {
            Buffer::Values(items) => {
                if self.seen.insert(std::sync::Arc::as_ptr(items).cast()) {
                    self.values.extend(items.iter());
                }
            }
            Buffer::Packed(packed) if packed.kind == Kind::Int => {
                if self.seen.insert(std::sync::Arc::as_ptr(packed).cast()) {
                    self.words(&packed.data);
                }
            }
            Buffer::Nullable(nullable) => self.buffer(&nullable.inner),
            Buffer::Packed(_) | Buffer::Bytes(_) | Buffer::Dense(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_syntax::Span;

    const BASE: usize = 10;

    fn collect(arena: &mut Arena, words: &[u64], values: &[Value]) {
        let mut mark = arena.mark(BASE);
        mark.registers(words, values);
        let reached = mark.finish();
        arena.sweep(reached);
    }

    fn insert(arena: &mut Arena, field: Field) -> u64 {
        (BASE + arena.insert(0, std::iter::once(field))) as u64
    }

    fn array(handles: &[u64]) -> Value {
        let items = handles
            .iter()
            .map(|&h| Value::Lit(Literal::Int(h as i64)))
            .collect();
        Value::array(items, Span::default()).unwrap()
    }

    #[test]
    fn dropped_environments_make_room() {
        let mut arena = Arena::new();
        let kept = insert(&mut arena, Field::Word(7));
        let mut last = kept;
        for i in 0..1_000_000 {
            if arena.full() {
                collect(&mut arena, &[kept, last], &[]);
            }
            last = insert(&mut arena, Field::Word(i));
        }
        assert!(arena.len() < 2 * FIRST, "{}", arena.len());
        let Field::Word(word) = arena.field(kept as usize - BASE, 0) else {
            panic!("expected a word")
        };
        assert_eq!(*word, 7);
    }

    #[test]
    fn values_and_environments_keep_what_they_hold() {
        let mut arena = Arena::new();
        let inner = insert(&mut arena, Field::Word(0));
        let middle = insert(&mut arena, Field::Val(array(&[inner])));
        let outer = insert(&mut arena, Field::Word(middle));
        let dropped = insert(&mut arena, Field::Word(inner));
        let nested = Value::array(vec![array(&[1]), array(&[outer])], Span::default()).unwrap();
        collect(&mut arena, &[], &[nested]);
        for handle in [inner, middle, outer] {
            assert_ne!(arena.code(handle as usize - BASE), FREE);
        }
        assert_eq!(arena.code(dropped as usize - BASE), FREE);
        collect(&mut arena, &[inner], &[]);
        assert_eq!(arena.used, 2);
    }

    #[test]
    fn a_callback_keeps_the_environments_of_its_callers() {
        let mut arena = Arena::new();
        let free = insert(&mut arena, Field::Word(0));
        let caller = insert(&mut arena, Field::Word(1));
        collect(&mut arena, &[caller], &[]);
        arena.pinned = arena.len();
        // An environment of the callback in a slot below the mark holds one above.
        let above = {
            let hole = arena.free.pop().unwrap();
            let above = insert(&mut arena, Field::Word(2));
            arena.free.push(hole);
            above
        };
        assert_eq!(insert(&mut arena, Field::Word(above)), free);
        let dropped = insert(&mut arena, Field::Word(3));
        collect(&mut arena, &[], &[]);
        for handle in [caller, free, above] {
            assert_ne!(arena.code(handle as usize - BASE), FREE);
        }
        assert_eq!(arena.code(dropped as usize - BASE), FREE);
    }
}
