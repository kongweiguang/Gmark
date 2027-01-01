// @author kongweiguang

//! 零外部依赖的 O(1) 有界 LRU 缓存。
//!
//! 使用 `HashMap` 定位索引 + `Vec` 双向链表节点（含空闲链表复用）实现，
//! 避免引入额外依赖即可在高频渲染缓存（源码装饰缓存、分页纹理缓存、字体栈缓存）中消除
//! 线性查找与 FIFO 抖动。

use std::collections::HashMap;
use std::hash::Hash;

/// 双向链表中的单个节点。
struct LruNode<K, V> {
    key: Option<K>,
    value: Option<V>,
    prev: Option<usize>,
    next: Option<usize>,
}

/// 固定容量、全操作均摊 O(1) 的有界 LRU 缓存。
pub struct BoundedLru<K, V> {
    capacity: usize,
    map: HashMap<K, usize>,
    nodes: Vec<LruNode<K, V>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl<K: Eq + Hash + Clone, V> BoundedLru<K, V> {
    /// 创建容量为 `capacity` 的空 LRU 缓存（至少保留 1 槽以保证语义一致）。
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

    /// 返回当前缓存条目数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// 返回缓存是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// 返回最大容量。
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// 查找 `key` 并将其提升为最近使用（MRU）。
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let index = *self.map.get(key)?;
        self.move_to_front(index);
        self.nodes[index].value.as_ref()
    }

    /// 仅查找 `key`，不修改 LRU 顺序。
    #[must_use]
    pub fn peek(&self, key: &K) -> Option<&V> {
        let index = *self.map.get(key)?;
        self.nodes[index].value.as_ref()
    }

    /// 返回当前最久未使用（LRU）条目的键引用。
    #[must_use]
    pub fn lru_key(&self) -> Option<&K> {
        let index = self.tail?;
        self.nodes[index].key.as_ref()
    }

    /// 插入或更新条目，并在超出容量时淘汰最久未使用条目。
    ///
    /// 返回被替换的旧值（若键已存在）或被淘汰的 `(old_key, old_value)`。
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

    /// 移除指定键并返回其值。
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let index = self.map.remove(key)?;
        self.unlink(index);
        self.nodes[index].key = None;
        let value = self.nodes[index].value.take();
        self.free.push(index);
        value
    }

    /// 弹出并移除最久未使用（LRU）条目。
    pub fn pop_lru(&mut self) -> Option<(K, V)> {
        let index = self.tail?;
        self.unlink(index);
        let key = self.nodes[index].key.take()?;
        let value = self.nodes[index].value.take()?;
        self.map.remove(&key);
        self.free.push(index);
        Some((key, value))
    }

    /// 弹出满足 `predicate` 的最久未使用条目。
    ///
    /// 用于分页纹理缓存优先淘汰最旧的陈旧缩放层级（stale scale）条目，
    /// 避免在预算紧张时误驱逐当前视口缩放级别的可见切片。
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

    /// 按 LRU 顺序从最久未使用到最近使用迭代所有键值对（只读）。
    pub fn iter_lru(&self) -> impl Iterator<Item = (&K, &V)> {
        LruIter {
            nodes: &self.nodes,
            cursor: self.tail,
        }
    }

    /// 清空全部条目并重置链表状态。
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
