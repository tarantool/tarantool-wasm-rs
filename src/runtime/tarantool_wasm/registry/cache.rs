use std::io::{self, Read};

use super::{composition::Sources, Arc, Composition, PathBuf, VecDeque};
use hashbrown::HashMap;

const CAPACITY: usize = 32;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ComponentKey {
    pub(super) path: PathBuf,
    pub(super) use_fuel: bool,
    pub(super) precompiled: bool,
    pub(super) graph: Option<Arc<Composition>>,
}

enum Source {
    File(Vec<u8>),
    Graph(Sources),
}

struct Entry<T> {
    source: Source,
    prepared: T,
}

#[derive(Debug, PartialEq)]
pub(super) enum Lookup<'a, T> {
    Hit(&'a T),
    Miss(Vec<u8>),
}

pub(super) struct ComponentCache<T> {
    entries: HashMap<ComponentKey, Entry<T>>,
    insertion_order: VecDeque<ComponentKey>,
    scratch: Vec<u8>,
}

impl<T> ComponentCache<T> {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            insertion_order: VecDeque::new(),
            scratch: vec![0; 64 * 1024],
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn contains_key(&self, key: &ComponentKey) -> bool {
        self.entries.contains_key(key)
    }

    pub(super) fn get(&self, key: &ComponentKey, source: &[u8]) -> Option<&T> {
        let entry = self.entries.get(key)?;
        matches!(&entry.source, Source::File(bytes) if bytes == source).then_some(&entry.prepared)
    }

    pub(super) fn get_graph(&self, key: &ComponentKey, sources: &Sources) -> Option<&T> {
        let entry = self.entries.get(key)?;
        matches!(&entry.source, Source::Graph(bytes) if bytes == sources).then_some(&entry.prepared)
    }

    pub(super) fn lookup(
        &mut self,
        key: &ComponentKey,
        mut file: impl Read,
    ) -> io::Result<Lookup<'_, T>> {
        let Some(Entry {
            source: Source::File(bytes),
            prepared,
        }) = self.entries.get(key)
        else {
            let mut source = Vec::new();
            file.read_to_end(&mut source)?;
            return Ok(Lookup::Miss(source));
        };

        // The loader owns one comparison buffer across cache hits. On a
        // mismatch, keep the verified prefix and the entire last read.
        let mut matched = 0;
        loop {
            let chunk = match file.read(&mut self.scratch) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                result => &self.scratch[..result?],
            };
            if chunk.is_empty() {
                return Ok(if matched == bytes.len() {
                    Lookup::Hit(prepared)
                } else {
                    Lookup::Miss(bytes[..matched].to_vec())
                });
            }
            if !bytes[matched..].starts_with(chunk) {
                let mut source = Vec::with_capacity(matched + chunk.len());
                source.extend_from_slice(&bytes[..matched]);
                source.extend_from_slice(chunk);
                file.read_to_end(&mut source)?;
                return Ok(Lookup::Miss(source));
            }
            matched += chunk.len();
        }
    }

    pub(super) fn insert(&mut self, key: ComponentKey, source: Vec<u8>, prepared: T) {
        self.insert_entry(key, Source::File(source), prepared)
    }

    pub(super) fn insert_graph(&mut self, key: ComponentKey, sources: Sources, prepared: T) {
        self.insert_entry(key, Source::Graph(sources), prepared)
    }

    fn insert_entry(&mut self, key: ComponentKey, source: Source, prepared: T) {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_files_keep_the_verified_prefix_and_the_entire_suffix() {
        let mut cache = ComponentCache::new();
        let source = vec![42; 150_000];
        cache.insert(key(1), source.clone(), 7);
        assert_eq!(cache.lookup(&key(1), &source[..]).unwrap(), Lookup::Hit(&7));
        for len in [0, 65_536, 140_000, source.len(), 180_000] {
            let mut changed = vec![42; len];
            if len == source.len() {
                changed[90_000] = 13;
            }
            assert_eq!(
                cache.lookup(&key(1), &changed[..]).unwrap(),
                Lookup::Miss(changed)
            );
        }
    }

    #[test]
    fn short_reads_and_interrupts_preserve_bytes_across_cache_hits() {
        struct Fragmented<'a>(&'a [u8], bool);

        impl Read for Fragmented<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.1 = !self.1;
                if self.1 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let len = buf.len().min(3);
                self.0.read(&mut buf[..len])
            }
        }

        let mut cache = ComponentCache::new();
        cache.insert(key(1), b"abcdefg".to_vec(), 7);
        for (source, expected) in [
            (&b"abcdefg"[..], Lookup::Hit(&7)),
            (b"abcDefghij", Lookup::Miss(b"abcDefghij".to_vec())),
            (b"abcde", Lookup::Miss(b"abcde".to_vec())),
        ] {
            assert_eq!(
                cache.lookup(&key(1), Fragmented(source, false)).unwrap(),
                expected
            );
        }
    }

    fn key(id: usize) -> ComponentKey {
        ComponentKey {
            path: format!("{id}.wasm").into(),
            use_fuel: false,
            precompiled: false,
            graph: None,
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
}
