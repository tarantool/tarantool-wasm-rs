use super::{HashMap, PathBuf, VecDeque};

const CAPACITY: usize = 32;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ComponentKey {
    pub(super) path: PathBuf,
    pub(super) use_fuel: bool,
    pub(super) precompiled: bool,
}

struct Entry<T> {
    source: Vec<u8>,
    prepared: T,
}

pub(in crate::runtime::tarantool_wasm) struct ComponentCache<T> {
    entries: HashMap<ComponentKey, Entry<T>>,
    insertion_order: VecDeque<ComponentKey>,
}

impl<T> ComponentCache<T> {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            insertion_order: VecDeque::new(),
        }
    }

    pub(super) fn get(&self, key: &ComponentKey, source: &[u8]) -> Option<&T> {
        let entry = self.entries.get(key)?;
        (entry.source == source).then_some(&entry.prepared)
    }

    pub(super) fn insert(&mut self, key: ComponentKey, source: Vec<u8>, prepared: T) {
        let entry = Entry { source, prepared };
        // Recompiling a path replaces its value without changing its FIFO position.
        if let Some(current) = self.entries.get_mut(&key) {
            *current = entry;
            return;
        }
        if self.entries.len() == CAPACITY {
            let oldest = self
                .insertion_order
                .pop_front()
                .expect("full cache has an oldest entry");
            self.entries.remove(&oldest);
        }
        self.insertion_order.push_back(key.clone());
        self.entries.insert(key, entry);
    }

    pub(in crate::runtime::tarantool_wasm) fn clear(&mut self) {
        self.entries.clear();
        self.insertion_order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: usize) -> ComponentKey {
        ComponentKey {
            path: format!("{id}.wasm").into(),
            use_fuel: false,
            precompiled: false,
        }
    }

    fn fill(cache: &mut ComponentCache<usize>) {
        for id in 0..CAPACITY {
            cache.insert(key(id), b"wasm".to_vec(), id);
        }
    }

    #[test]
    fn lookup_compares_source_bytes() {
        let mut cache = ComponentCache::new();
        cache.insert(key(1), b"old".to_vec(), 7);
        assert_eq!(cache.get(&key(1), b"old"), Some(&7));
        assert_eq!(cache.get(&key(1), b"new"), None);
        assert_eq!(cache.get(&key(2), b"old"), None);
    }

    #[test]
    fn fuel_and_precompiled_modes_are_independent() {
        let mut cache = ComponentCache::new();
        for use_fuel in [false, true] {
            for precompiled in [false, true] {
                let key = ComponentKey {
                    use_fuel,
                    precompiled,
                    ..key(1)
                };
                cache.insert(key, Vec::new(), (use_fuel, precompiled));
            }
        }
        assert_eq!(cache.entries.len(), 4);
        for key in cache.entries.keys() {
            assert_eq!(cache.get(key, &[]), Some(&(key.use_fuel, key.precompiled)));
        }
    }

    #[test]
    fn hits_do_not_change_eviction_order() {
        let mut cache = ComponentCache::new();
        fill(&mut cache);
        assert_eq!(cache.get(&key(0), b"wasm"), Some(&0));
        cache.insert(key(CAPACITY), Vec::new(), CAPACITY);
        assert!(cache.get(&key(0), b"wasm").is_none());
        assert_eq!(cache.get(&key(1), b"wasm"), Some(&1));
        assert_eq!(cache.entries.len(), CAPACITY);
    }

    #[test]
    fn replacement_does_not_evict_or_reorder_entries() {
        let mut cache = ComponentCache::new();
        fill(&mut cache);
        cache.insert(key(0), b"new".to_vec(), 42);
        assert_eq!(cache.get(&key(0), b"new"), Some(&42));
        assert!(cache.get(&key(0), b"wasm").is_none());
        assert_eq!(cache.insertion_order.len(), CAPACITY);
        cache.insert(key(CAPACITY), Vec::new(), CAPACITY);
        assert!(cache.get(&key(0), b"new").is_none());
        assert_eq!(cache.get(&key(1), b"wasm"), Some(&1));
    }

    #[test]
    fn clear_resets_the_fifo_before_refill() {
        let mut cache = ComponentCache::new();
        cache.insert(key(CAPACITY + 1), Vec::new(), 99);
        cache.clear();
        assert!(cache.get(&key(CAPACITY + 1), &[]).is_none());
        fill(&mut cache);
        cache.insert(key(CAPACITY), Vec::new(), CAPACITY);
        assert_eq!(cache.entries.len(), CAPACITY);
        assert!(cache.get(&key(0), b"wasm").is_none());
    }
}
