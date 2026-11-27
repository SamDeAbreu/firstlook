//! Bounded LRU caches keyed by byte budget, shared by the client and agent.

use parking_lot::{Condvar, Mutex};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Least-recently-used map that evicts once the stored bytes exceed a budget.
pub struct ByteLru<K, V> {
    map: HashMap<K, (V, u64, usize)>,
    order: BTreeMap<u64, K>,
    tick: u64,
    used: usize,
    budget: usize,
}

impl<K: Hash + Eq + Clone, V: Clone> ByteLru<K, V> {
    pub fn new(budget: usize) -> Self {
        ByteLru {
            map: HashMap::new(),
            order: BTreeMap::new(),
            tick: 0,
            used: 0,
            budget,
        }
    }

    pub fn get(&mut self, k: &K) -> Option<V> {
        let (v, t, _) = self.map.get_mut(k)?;
        self.order.remove(t);
        self.tick += 1;
        *t = self.tick;
        self.order.insert(self.tick, k.clone());
        Some(v.clone())
    }

    pub fn contains(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    pub fn insert(&mut self, k: K, v: V, bytes: usize) {
        self.remove(&k);
        self.tick += 1;
        self.order.insert(self.tick, k.clone());
        self.map.insert(k, (v, self.tick, bytes));
        self.used += bytes;
        self.evict();
    }

    pub fn remove(&mut self, k: &K) -> Option<V> {
        let (v, t, b) = self.map.remove(k)?;
        self.order.remove(&t);
        self.used -= b;
        Some(v)
    }

    fn evict(&mut self) {
        // Always keep the newest entry, even if it alone exceeds the budget.
        while self.used > self.budget && self.map.len() > 1 {
            let Some((&t, _)) = self.order.iter().next() else {
                break;
            };
            if let Some(k) = self.order.remove(&t)
                && let Some((_, _, b)) = self.map.remove(&k)
            {
                self.used -= b;
            }
        }
    }

    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.evict();
    }

    pub fn budget(&self) -> usize {
        self.budget
    }

    pub fn used(&self) -> usize {
        self.used
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.used = 0;
    }

    /// Remove every entry matching `pred`.
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let drop: Vec<K> = self.map.keys().filter(|k| !keep(k)).cloned().collect();
        for k in drop {
            self.remove(&k);
        }
    }
}

/// Counters for the cache panel and benchmarks.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub used: usize,
    pub budget: usize,
    pub entries: usize,
    pub bytes_read: u64,
}

/// A thread-safe LRU that loads missing values once even when several
/// threads ask for the same key at the same time.
pub struct LoadingCache<K, V> {
    inner: Mutex<(ByteLru<K, V>, HashSet<K>)>,
    ready: Condvar,
    hits: AtomicU64,
    misses: AtomicU64,
    bytes_read: AtomicU64,
}

impl<K: Hash + Eq + Clone, V: Clone> LoadingCache<K, V> {
    pub fn new(budget: usize) -> Self {
        LoadingCache {
            inner: Mutex::new((ByteLru::new(budget), HashSet::new())),
            ready: Condvar::new(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
        }
    }

    pub fn get(&self, k: &K) -> Option<V> {
        self.inner.lock().0.get(k)
    }

    pub fn contains(&self, k: &K) -> bool {
        self.inner.lock().0.contains(k)
    }

    /// Return the cached value or run `load` (once across threads) and cache
    /// it with the byte size it reports.
    pub fn get_or_load<E>(
        &self,
        k: &K,
        load: impl FnOnce() -> Result<(V, usize), E>,
    ) -> Result<V, E> {
        let mut g = self.inner.lock();
        loop {
            if let Some(v) = g.0.get(k) {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(v);
            }
            if g.1.contains(k) {
                self.ready.wait(&mut g);
                continue;
            }
            g.1.insert(k.clone());
            break;
        }
        drop(g);
        self.misses.fetch_add(1, Ordering::Relaxed);
        let result = load();
        let mut g = self.inner.lock();
        g.1.remove(k);
        let out = match result {
            Ok((v, bytes)) => {
                self.bytes_read.fetch_add(bytes as u64, Ordering::Relaxed);
                g.0.insert(k.clone(), v.clone(), bytes);
                Ok(v)
            }
            Err(e) => Err(e),
        };
        drop(g);
        self.ready.notify_all();
        out
    }

    pub fn set_budget(&self, bytes: usize) {
        self.inner.lock().0.set_budget(bytes);
    }

    pub fn clear(&self) {
        self.inner.lock().0.clear();
    }

    pub fn retain(&self, keep: impl FnMut(&K) -> bool) {
        self.inner.lock().0.retain(keep);
    }

    pub fn stats(&self) -> CacheStats {
        let g = self.inner.lock();
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            used: g.0.used(),
            budget: g.0.budget(),
            entries: g.0.len(),
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
        }
    }
}

/// Shared handle type.
pub type Shared<K, V> = Arc<LoadingCache<K, V>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recently_used() {
        let mut c = ByteLru::new(30);
        c.insert("a", 1, 10);
        c.insert("b", 2, 10);
        c.insert("c", 3, 10);
        assert_eq!(c.get(&"a"), Some(1)); // a is now most recent
        c.insert("d", 4, 10); // evicts b
        assert!(c.contains(&"a") && !c.contains(&"b") && c.contains(&"c") && c.contains(&"d"));
        assert_eq!(c.used(), 30);
        c.set_budget(10);
        assert_eq!(c.len(), 1);
        assert!(c.contains(&"d"));
    }

    #[test]
    fn oversized_entry_is_kept_alone() {
        let mut c = ByteLru::new(5);
        c.insert(1, 1, 10);
        assert_eq!(c.len(), 1);
        c.insert(2, 2, 10);
        assert_eq!(c.len(), 1);
        assert!(c.contains(&2));
    }

    #[test]
    fn loads_once_across_threads() {
        let cache: Arc<LoadingCache<u32, u32>> = Arc::new(LoadingCache::new(1000));
        let loads = Arc::new(AtomicU64::new(0));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let cache = cache.clone();
                let loads = loads.clone();
                std::thread::spawn(move || {
                    cache
                        .get_or_load::<()>(&7, || {
                            loads.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(30));
                            Ok((49, 4))
                        })
                        .unwrap()
                })
            })
            .collect();
        for h in handles {
            assert_eq!(h.join().unwrap(), 49);
        }
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        let st = cache.stats();
        assert_eq!(st.misses, 1);
        assert_eq!(st.hits, 7);
    }
}
