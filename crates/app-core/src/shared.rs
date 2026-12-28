//! [`SharedMap`]: the ordered map of the state's two collections that grow with the mail,
//! `messages` and `threads` (ADR 0019).
//!
//! It reads and writes like an [`IndexMap`], and its JSON and its schema are the `IndexMap`'s.
//! Inside, the table and every entry sit behind an [`Arc`] and are written by copy-on-write: a
//! clone copies one pointer, and the first write after it copies the table of pointers and the
//! entry it writes, never the other entries. A clone never sees a later write (there is no
//! interior mutability), so a state stays a value.

use std::borrow::Cow;
use std::fmt;
use std::hash::Hash;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

use indexmap::IndexMap;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An insertion-ordered map whose clones share what did not change (see the module).
pub struct SharedMap<K, V>(Arc<IndexMap<K, Arc<V>>>);

impl<K, V> SharedMap<K, V> {
    /// Whether both are one table: nothing was written to either since one was cloned from the
    /// other. `false` says nothing about the contents.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there is no entry.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The keys, in order.
    pub fn keys(&self) -> indexmap::map::Keys<'_, K, Arc<V>> {
        self.0.keys()
    }

    /// The values, in the order of their keys.
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> + ExactSizeIterator + Clone {
        self.0.values().map(Arc::as_ref)
    }

    /// The entries, in order.
    pub fn iter(&self) -> Iter<'_, K, V> {
        Iter(self.0.iter())
    }
}

impl<K: Hash + Eq, V> SharedMap<K, V> {
    /// The value of `key`.
    pub fn get(&self, key: &K) -> Option<&V> {
        self.0.get(key).map(Arc::as_ref)
    }

    /// Whether `key` has an entry.
    pub fn contains_key(&self, key: &K) -> bool {
        self.0.contains_key(key)
    }

    /// Whether `key` has the same value in both (or in neither). Entries the two share are not
    /// compared.
    pub fn same_entry(&self, other: &Self, key: &K) -> bool
    where
        V: PartialEq,
    {
        match (self.0.get(key), other.0.get(key)) {
            (Some(a), Some(b)) => same(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl<K: Clone + Hash + Eq, V> SharedMap<K, V> {
    /// The entries whose value passes `keep`, shared with this map.
    #[must_use]
    pub fn filtered(&self, mut keep: impl FnMut(&V) -> bool) -> Self {
        Self(Arc::new(
            self.0
                .iter()
                .filter(|(_, value)| keep(value))
                .map(|(key, value)| (key.clone(), Arc::clone(value)))
                .collect(),
        ))
    }

    /// Sets the value of `key`: in place if it has one, else at the end.
    pub fn insert(&mut self, key: K, value: V) {
        Arc::make_mut(&mut self.0).insert(key, Arc::new(value));
    }

    /// Removes `key` and keeps the order of the others. Without the key nothing is copied.
    pub fn shift_remove(&mut self, key: &K) -> Option<Arc<V>> {
        if !self.contains_key(key) {
            return None;
        }
        Arc::make_mut(&mut self.0).shift_remove(key)
    }

    /// Puts the entries into the order of `order`; keys it does not name follow in the order
    /// they had.
    pub(crate) fn reorder(&mut self, order: &[K]) {
        let map = Arc::make_mut(&mut self.0);
        let mut old = std::mem::take(map);
        map.reserve(old.len());
        for key in order {
            // `swap_remove` would shuffle the keys the order does not name.
            if let Some(value) = old.get(key) {
                map.insert(key.clone(), Arc::clone(value));
            }
        }
        old.retain(|key, _| !map.contains_key(key));
        map.extend(old);
    }
}

impl<K: Clone + Hash + Eq, V: Clone> SharedMap<K, V> {
    /// The value of `key`, to write. The table and the entry are copied if a clone shares them,
    /// so ask only when there is something to write: a published state counts as changed
    /// after this call ([`SharedMap::ptr_eq`]). Without the key nothing is copied.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let at = self.0.get_index_of(key)?;
        let (_, value) = Arc::make_mut(&mut self.0).get_index_mut(at)?;
        Some(Arc::make_mut(value))
    }

    /// Every value, to write: this copies every entry a clone shares. The engine writes single
    /// entries ([`SharedMap::get_mut`]).
    pub fn values_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut V> {
        Arc::make_mut(&mut self.0).values_mut().map(Arc::make_mut)
    }
}

/// Equality of two entries, without comparing the contents of a shared one.
fn same<V: PartialEq>(a: &Arc<V>, b: &Arc<V>) -> bool {
    Arc::ptr_eq(a, b) || **a == **b
}

/// The entries of a [`SharedMap`], in order.
pub struct Iter<'a, K, V>(indexmap::map::Iter<'a, K, Arc<V>>);

impl<K, V> Clone for Iter<'_, K, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<'a, K, V> Iterator for Iter<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(key, value)| (key, value.as_ref()))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<K, V> DoubleEndedIterator for Iter<'_, K, V> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|(key, value)| (key, value.as_ref()))
    }
}

impl<K, V> ExactSizeIterator for Iter<'_, K, V> {}

impl<'a, K, V> IntoIterator for &'a SharedMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<K: Hash + Eq, V> FromIterator<(K, V)> for SharedMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        Self(Arc::new(
            entries
                .into_iter()
                .map(|(key, value)| (key, Arc::new(value)))
                .collect(),
        ))
    }
}

impl<K, V> Clone for SharedMap<K, V> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<K, V> Default for SharedMap<K, V> {
    fn default() -> Self {
        Self(Arc::new(IndexMap::default()))
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for SharedMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// As an `IndexMap`: the same entries, in any order.
impl<K: Hash + Eq, V: PartialEq> PartialEq for SharedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other)
            || (self.len() == other.len()
                && self
                    .0
                    .iter()
                    .all(|(key, value)| other.0.get(key).is_some_and(|theirs| same(value, theirs))))
    }
}

impl<K: Hash + Eq, V: Eq> Eq for SharedMap<K, V> {}

/// Panics without the key, as an `IndexMap` does.
impl<K: Hash + Eq, V> Index<&K> for SharedMap<K, V> {
    type Output = V;

    fn index(&self, key: &K) -> &V {
        &self.0[key]
    }
}

/// Panics without the key, as an `IndexMap` does.
impl<K: Clone + Hash + Eq, V: Clone> IndexMut<&K> for SharedMap<K, V> {
    fn index_mut(&mut self, key: &K) -> &mut V {
        Arc::make_mut(&mut Arc::make_mut(&mut self.0)[key])
    }
}

impl<K: Serialize, V: Serialize> Serialize for SharedMap<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self)
    }
}

impl<'de, K, V> Deserialize<'de> for SharedMap<K, V>
where
    K: Deserialize<'de> + Hash + Eq,
    V: Deserialize<'de>,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(IndexMap::<K, V>::deserialize(deserializer)?
            .into_iter()
            .collect())
    }
}

/// The schema of the `IndexMap`: clients and paired devices see no difference.
impl<K: JsonSchema, V: JsonSchema> JsonSchema for SharedMap<K, V> {
    fn inline_schema() -> bool {
        IndexMap::<K, V>::inline_schema()
    }

    fn schema_name() -> Cow<'static, str> {
        IndexMap::<K, V>::schema_name()
    }

    fn schema_id() -> Cow<'static, str> {
        IndexMap::<K, V>::schema_id()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        IndexMap::<K, V>::json_schema(generator)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> SharedMap<u32, String> {
        (1..=4).map(|n| (n, format!("v{n}"))).collect()
    }

    fn entries(map: &SharedMap<u32, String>) -> Vec<(u32, &str)> {
        map.iter().map(|(k, v)| (*k, v.as_str())).collect()
    }

    #[test]
    fn a_clone_never_sees_a_write_and_shares_the_other_entries() {
        let mut map = map();
        let kept = map.clone();
        assert!(map.ptr_eq(&kept));

        map.get_mut(&2).unwrap().push('!');
        assert!(!map.ptr_eq(&kept));
        assert_eq!((map[&2].as_str(), kept[&2].as_str()), ("v2!", "v2"));
        assert!(!Arc::ptr_eq(&map.0[&2], &kept.0[&2]));
        for n in [1, 3, 4] {
            assert!(Arc::ptr_eq(&map.0[&n], &kept.0[&n]), "{n}");
        }
        assert!(map.same_entry(&kept, &1) && !map.same_entry(&kept, &2));
        assert!(map.same_entry(&kept, &9), "in neither");

        map.insert(5, "v5".to_owned());
        map.shift_remove(&1);
        map[&3].push('?');
        for value in map.values_mut() {
            value.push('.');
        }
        assert_eq!(
            entries(&map),
            [(2, "v2!."), (3, "v3?."), (4, "v4."), (5, "v5.")]
        );
        assert_eq!(entries(&kept), [(1, "v1"), (2, "v2"), (3, "v3"), (4, "v4")]);
    }

    #[test]
    fn a_missing_key_copies_nothing() {
        let mut map = map();
        let kept = map.clone();
        assert!(map.get_mut(&9).is_none());
        assert!(map.shift_remove(&9).is_none());
        assert!(map.ptr_eq(&kept));
    }

    #[test]
    fn equality_is_by_contents() {
        let mut written = map();
        let kept = written.clone();
        written.get_mut(&1).unwrap().push('!');
        assert_ne!(written, kept);
        written.get_mut(&1).unwrap().pop();
        assert!(!written.ptr_eq(&kept));
        assert_eq!(written, kept);
        written.shift_remove(&4);
        assert_ne!(written, kept);
    }

    #[test]
    fn filtered_shares_and_reorder_keeps_the_unnamed_at_the_end() {
        let map = map();
        let mut odd = map.filtered(|v| v != "v2");
        assert!(Arc::ptr_eq(&odd.0[&3], &map.0[&3]));
        odd.reorder(&[4, 9]);
        assert_eq!(entries(&odd), [(4, "v4"), (1, "v1"), (3, "v3")]);
    }

    #[test]
    fn json_and_schema_are_the_index_maps() {
        let map = map();
        let plain: IndexMap<u32, String> = map.iter().map(|(k, v)| (*k, v.clone())).collect();
        let json = serde_json::to_string(&map).unwrap();
        assert_eq!(json, serde_json::to_string(&plain).unwrap());
        let back: SharedMap<u32, String> = serde_json::from_str(&json).unwrap();
        assert_eq!(entries(&back), entries(&map));
        assert_eq!(
            schemars::schema_for!(SharedMap<u32, String>),
            schemars::schema_for!(IndexMap<u32, String>)
        );
        assert_eq!(format!("{map:?}"), format!("{plain:?}"));
    }
}
