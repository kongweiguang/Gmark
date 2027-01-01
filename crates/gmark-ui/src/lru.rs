// @author kongweiguang

//! A cache with O(1) performance and bounded capacity, requiring zero external dependencies.
//!
//! Using `HashMap` to locate the index and `Vec` as a doubly linked list node (including reuse of
//! the idle list) achieves this. This approach avoids introducing additional dependencies, thereby
//! eliminating linear searches and FIFO jitter in high-frequency render cache systems (such as
//! source code decoration cache, paging texture cache, font stack cache).

use std::collections::HashMap;
use std::hash::Hash;

/// A single node in a doubly linked list.
struct LruNode<K, V> {
    key: Option<K>,
    value: Option<V>,
    prev: Option<usize>,
    next: Option<usize>,
}

/// A bounded LRU cache with a fixed capacity, where all operations are performed in O(1) time.
pub struct BoundedLru<K, V> {
    capacity: usize,
    map: HashMap<K, usize>,
    nodes: Vec<LruNode<K, V>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl<K: Eq + Hash + Clone, V> BoundedLru<K, V> {
    /// Create an empty LRU cache with a capacity of `capacity` (retain at least 1 slot to ensure semantic consistency).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            map: HashMap::with_capacity(cap.min(64)),
            nodes: Vec::with_capacity(cap.min(64)),
            free: Vec::new(),
            head: None,
            tail: None,
        }
    }

    /// Returns the number of current cache entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Check whether the cache is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Return to the maximum capacity.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Find `key`, and elevate it to the position of Most Recently Used item (MRU).
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let index = *self.map.get(key)?;
        self.move_to_front(index);
        self.nodes[index].value.as_ref()
    }

    /// Only `key` is searched for; the LRU order remains unchanged.
    #[must_use]
    pub fn peek(&self, key: &K) -> Option<&V> {
        let index = *self.map.get(key)?;
        self.nodes[index].value.as_ref()
    }

    /// Returns the key references of the LRU entries that have not been used for the longest time.
    #[must_use]
    pub fn lru_key(&self) -> Option<&K> {
        let index = self.tail?;
        self.nodes[index].key.as_ref()
    }

    /// Insert or update entries. Entries that have not been used for a long time will be removed when the capacity is exceeded.
    ///
    /// The old value that was replaced (if the key already exists) or the `(old_key, old_value)` that was discarded, will be returned.
    pub fn insert(&mut self, key: K, value: V) -> (Option<V>, Option<(K, V)>) {
        if let Some(&index) = self.map.get(&key) {
            let previous = self.nodes[index].value.replace(value);
            self.move_to_front(index);
            return (previous, None);
        }

        let evicted = if self.map.len() >= self.capacity {
            self.pop_lru()
        } else {
            None
        };

        let index = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = LruNode {
                key: Some(key.clone()),
                value: Some(value),
                prev: None,
                next: self.head,
            };
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(LruNode {
                key: Some(key.clone()),
                value: Some(value),
                prev: None,
                next: self.head,
            });
            slot
        };

        if let Some(old_head) = self.head {
            self.nodes[old_head].prev = Some(index);
        } else {
            self.tail = Some(index);
        }
        self.head = Some(index);
        self.map.insert(key, index);
        (None, evicted)
    }

    /// Removes the specified key and returns its value.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let index = self.map.remove(key)?;
        self.unlink(index);
        self.nodes[index].key = None;
        let value = self.nodes[index].value.take();
        self.free.push(index);
        value
    }

    /// The most recently used entries (LRU entries) are removed from the system.
    pub fn pop_lru(&mut self) -> Option<(K, V)> {
        let index = self.tail?;
        self.unlink(index);
        let key = self.nodes[index].key.take()?;
        let value = self.nodes[index].value.take()?;
        self.map.remove(&key);
        self.free.push(index);
        Some((key, value))
    }

    /// The entry that has not been accessed for the longest time and meets the conditions specified in `predicate` is displayed.
    ///
    /// The cache for the paging texture prioritizes the elimination of the oldest stale scale
    /// entries, preventing the accidental removal of visible slices at the current viewport scale
    /// when budget is limited.
    pub fn pop_lru_matching(
        &mut self,
        mut predicate: impl FnMut(&K, &V) -> bool,
    ) -> Option<(K, V)> {
        let mut cursor = self.tail;
        while let Some(index) = cursor {
            let prev = self.nodes[index].prev;
            let matched = match (
                self.nodes[index].key.as_ref(),
                self.nodes[index].value.as_ref(),
            ) {
                (Some(k), Some(v)) => predicate(k, v),
                _ => false,
            };
            if matched {
                self.unlink(index);
                let key = self.nodes[index].key.take()?;
                let value = self.nodes[index].value.take()?;
                self.map.remove(&key);
                self.free.push(index);
                return Some((key, value));
            }
            cursor = prev;
        }
        None
    }

    /// Iterate through all key-value pairs in LRU order, from those that have not been used for the longest time to those that have been used most recently (read-only).
    pub fn iter_lru(&self) -> impl Iterator<Item = (&K, &V)> {
        LruIter {
            nodes: &self.nodes,
            cursor: self.tail,
        }
    }

    /// Clear all entries and reset the state of the linked list.
    pub fn clear(&mut self) {
        self.map.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = None;
        self.tail = None;
    }

    fn move_to_front(&mut self, index: usize) {
        if self.head == Some(index) {
            return;
        }
        self.unlink(index);
        self.nodes[index].prev = None;
        self.nodes[index].next = self.head;
        if let Some(old_head) = self.head {
            self.nodes[old_head].prev = Some(index);
        } else {
            self.tail = Some(index);
        }
        self.head = Some(index);
    }

    fn unlink(&mut self, index: usize) {
        let prev = self.nodes[index].prev.take();
        let next = self.nodes[index].next.take();
        match prev {
            Some(p) => self.nodes[p].next = next,
            None => self.head = next,
        }
        match next {
            Some(n) => self.nodes[n].prev = prev,
            None => self.tail = prev,
        }
    }
}

struct LruIter<'a, K, V> {
    nodes: &'a [LruNode<K, V>],
    cursor: Option<usize>,
}

impl<'a, K, V> Iterator for LruIter<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        let index = self.cursor?;
        let node = &self.nodes[index];
        self.cursor = node.prev;
        match (node.key.as_ref(), node.value.as_ref()) {
            (Some(k), Some(v)) => Some((k, v)),
            _ => None,
        }
    }
}

impl<K, V> Clone for LruNode<K, V>
where
    K: Clone,
    V: Clone,
{
    fn clone(&self) -> Self {
        Self {
            key: self.key.clone(),
            value: self.value.clone(),
            prev: self.prev,
            next: self.next,
        }
    }
}

impl<K, V> Clone for BoundedLru<K, V>
where
    K: Clone,
    V: Clone,
{
    fn clone(&self) -> Self {
        Self {
            capacity: self.capacity,
            map: self.map.clone(),
            nodes: self.nodes.clone(),
            free: self.free.clone(),
            head: self.head,
            tail: self.tail,
        }
    }
}

impl<K, V> Default for BoundedLru<K, V>
where
    K: Eq + Hash + Clone,
{
    fn default() -> Self {
        Self::new(64)
    }
}
