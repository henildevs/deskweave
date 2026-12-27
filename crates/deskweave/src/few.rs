// SPDX-License-Identifier: GPL-3.0-only

//! A map for few entries, in order, and with `()` a set. Of those in the standard library, each kind is 2 to 11 KB of program, as
//! they are made for many. A new entry moves all behind it.

use std::borrow::Borrow;
use std::ops::{Deref, Index};

use serde::de::{Deserialize, Deserializer, Error};
use serde::ser::{Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FewMap<K, V>(Vec<(K, V)>);

impl<K, V> Default for FewMap<K, V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<K, V> Deref for FewMap<K, V> {
    type Target = [(K, V)];

    fn deref(&self) -> &[(K, V)] {
        &self.0
    }
}

impl<K, V> FewMap<K, V> {
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.0.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.0.iter().map(|(_, value)| value)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.0.iter_mut().map(|(_, value)| value)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&K, &mut V)> {
        self.0.iter_mut().map(|(key, value)| (&*key, value))
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn retain(&mut self, mut stays: impl FnMut(&K, &mut V) -> bool) {
        self.0.retain_mut(|(key, value)| stays(key, value));
    }
}

impl<K: Ord, V> FewMap<K, V> {
    /// Where it is, or where it belongs.
    fn find<Q: Ord + ?Sized>(&self, key: &Q) -> Result<usize, usize>
    where
        K: Borrow<Q>,
    {
        self.0
            .binary_search_by(|(other, _)| other.borrow().cmp(key))
    }

    pub fn has<Q: Ord + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.find(key).is_ok()
    }

    pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.find(key).ok().map(|at| &self.0[at].1)
    }

    pub fn get_mut<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
    {
        self.find(key).ok().map(|at| &mut self.0[at].1)
    }

    pub fn get_or_insert_with(&mut self, key: K, new: impl FnOnce() -> V) -> &mut V {
        let at = self.find(&key).unwrap_or_else(|at| {
            self.0.insert(at, (key, new()));
            at
        });
        &mut self.0[at].1
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.find(&key) {
            Ok(at) => return Some(std::mem::replace(&mut self.0[at].1, value)),
            Err(at) => self.0.insert(at, (key, value)),
        }
        None
    }

    pub fn remove<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        self.find(key).ok().map(|at| self.0.remove(at).1)
    }
}

#[cfg(feature = "kvm")]
impl<K: Ord> FewMap<K, ()> {
    /// Puts it in or takes it out. Whether that changed anything.
    pub fn set(&mut self, key: K, is_in: bool) -> bool {
        if is_in {
            self.insert(key, ()).is_none()
        } else {
            self.remove(&key).is_some()
        }
    }
}

impl<Q: Ord + ?Sized, K: Ord + Borrow<Q>, V> Index<&Q> for FewMap<K, V> {
    type Output = V;

    fn index(&self, key: &Q) -> &V {
        self.get(key).expect("nothing has this key")
    }
}

impl<K: Serialize, V: Serialize> Serialize for FewMap<K, V> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(self.iter().map(|(key, value)| (key, value)))
    }
}

impl<'de> Deserialize<'de> for FewMap<String, String> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let mut map = Self::default();
        for (key, value) in serde_json::Map::deserialize(from)? {
            let value = String::deserialize(value).map_err(D::Error::custom)?;
            map.insert(key, value);
        }
        Ok(map)
    }
}

#[cfg(test)]
impl<K: Ord, V, const N: usize> From<[(K, V); N]> for FewMap<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        let mut map = Self::default();
        for (key, value) in entries {
            map.insert(key, value);
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// 20,000 steps with 40 keys, always the same ones.
    fn steps() -> impl Iterator<Item = (u32, u32, u32)> {
        let mut seed = 1_u32;
        (0..20_000).map(move |step| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (step, (seed >> 16) % 40, (seed >> 8) % 11)
        })
    }

    #[test]
    fn the_map_does_what_the_large_one_does() {
        let (mut few, mut many) = (FewMap::default(), BTreeMap::new());
        let mut was_empty = 0;
        for (step, key, what) in steps() {
            match what {
                0 | 1 => assert_eq!(few.insert(key, step), many.insert(key, step)),
                2 | 3 => assert_eq!(few.remove(&key), many.remove(&key)),
                4 | 5 => assert_eq!(
                    few.get_or_insert_with(key, || step),
                    many.entry(key).or_insert(step)
                ),
                6 => assert_eq!(few.get_mut(&key), many.get_mut(&key)),
                7 if key < 4 => {
                    few.retain(|key, step| (*key + *step) % 3 > 0);
                    many.retain(|key, step| (*key + *step) % 3 > 0);
                }
                8 if key == 0 => {
                    few.clear();
                    many.clear();
                }
                9 => {
                    few.values_mut().for_each(|value| *value += 1);
                    many.values_mut().for_each(|value| *value += 1);
                }
                _ => assert_eq!(few.get(&key), many.get(&key)),
            }
            assert!(few.iter().map(|(key, value)| (key, value)).eq(&many));
            assert!(few.keys().eq(many.keys()) && few.values().eq(many.values()));
            assert!(few.iter_mut().eq(many.iter_mut()));
            was_empty += usize::from(few.is_empty());
        }
        assert!(was_empty > 10, "{was_empty}");
    }

    #[test]
    fn the_same_key_twice_is_one_entry() {
        let mut few = FewMap::default();
        assert_eq!(few.insert("a".to_owned(), 1), None);
        assert_eq!(few.insert("a".to_owned(), 2), Some(1));
        assert_eq!((few.len(), few["a"]), (1, 2));
        assert_eq!(few.remove("a"), Some(2));
        assert_eq!(few.remove("a"), None);
        assert!(few.is_empty() && !few.has("a"));
    }

    #[test]
    fn its_json_is_that_of_the_large_one() {
        for json in ["{}", r#"{"top":"a","left":"b","top":"c"}"#] {
            let few: FewMap<String, String> = serde_json::from_str(json).expect("few");
            let many: BTreeMap<String, String> = serde_json::from_str(json).expect("many");
            assert_eq!(
                serde_json::to_string(&few).expect("few"),
                serde_json::to_string(&many).expect("many")
            );
        }
        for wrong in [
            r#"{"top":1}"#,
            r#"["top"]"#,
            r#"{"top":null}"#,
            r#"{"top":"a""#,
        ] {
            assert!(
                serde_json::from_str::<FewMap<String, String>>(wrong).is_err(),
                "{wrong}"
            );
        }
    }

    #[cfg(feature = "kvm")]
    #[test]
    fn with_nothing_it_is_a_set() {
        let mut few = FewMap::default();
        let changed = [(7, true), (7, true), (7, false), (7, false)].map(|(k, on)| few.set(k, on));
        assert_eq!(changed, [true, false, true, false]);
    }
}
