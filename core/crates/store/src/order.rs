use std::fmt;

/// A position in an ordered list, by fractional indexing: there is always a key between any two
/// keys, so inserting or moving an element writes one row and never renumbers its siblings.
///
/// A key is a base-256 fraction `0.d₁d₂…` stored as its digits, never ending in a zero digit.
/// Keys compare byte-wise. The empty (default) key sorts before every generated key.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OrderKey(Vec<u8>);

impl OrderKey {
    /// A key for the first element of an empty list.
    pub fn first() -> Self {
        Self::between(None, None)
    }

    /// A key after `self` (and before any key that's greater than both).
    pub fn after(&self) -> Self {
        Self::between(Some(self), None)
    }

    /// A key before `self`, above the empty key.
    pub fn before(&self) -> Self {
        Self::between(None, Some(self))
    }

    /// A key strictly between `low` and `high`; `None` means the start or end of the list.
    ///
    /// Panics unless `low < high`.
    pub fn between(low: Option<&Self>, high: Option<&Self>) -> Self {
        let low = low.map_or(&[][..], |key| &key.0);
        let mut high = high.map(|key| &key.0[..]);
        if let Some(high) = high {
            assert!(low < high, "OrderKey::between needs low < high");
        }
        let mut key = Vec::new();
        for position in 0.. {
            let l = u32::from(low.get(position).copied().unwrap_or(0));
            // Before the keys diverge, `high` has a digit here: if it ran out first it would be
            // a prefix of `low`, i.e. not greater.
            let h = high.map_or(256, |high| u32::from(high[position]));
            if l == h {
                key.push(l as u8);
            } else if h - l > 1 {
                key.push(((l + h) / 2) as u8);
                break;
            } else {
                // No digit fits between: take `low`'s digit, and from here on only stay above
                // the rest of `low`.
                key.push(l as u8);
                high = None;
            }
        }
        Self(key)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for OrderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OrderKey(")?;
        for byte in &self.0 {
            write!(f, "{byte:02x}")?;
        }
        f.write_str(")")
    }
}

#[cfg(test)]
mod tests {
    use super::OrderKey;

    #[test]
    fn keys_fit_between_neighbours() {
        let first = OrderKey::first();
        let last = first.after();
        let middle = OrderKey::between(Some(&first), Some(&last));
        assert!(OrderKey::default() < first && first < middle && middle < last);
        assert!(first.before() < first && OrderKey::default() < first.before());
    }

    #[test]
    fn repeated_inserts_stay_ordered_and_short() {
        // Appending, prepending and bisecting the same gap again and again.
        let mut keys = vec![OrderKey::first()];
        for _ in 0..200 {
            let last = keys.last().unwrap().after();
            keys.push(last);
            let first = keys[0].before();
            keys.insert(0, first);
            let mid = OrderKey::between(Some(&keys[1]), Some(&keys[2]));
            keys.insert(2, mid);
        }
        assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(keys.iter().all(|key| key.as_bytes().last() != Some(&0)));
        let longest = keys.iter().map(|key| key.as_bytes().len()).max().unwrap();
        assert!(longest <= 210, "longest key: {longest} bytes");
    }

    proptest::proptest! {
        #[test]
        fn random_inserts_keep_keys_sorted(positions in proptest::collection::vec(0usize..1000, 1..300)) {
            let mut keys: Vec<OrderKey> = Vec::new();
            for position in positions {
                let at = position % (keys.len() + 1);
                let key = OrderKey::between(at.checked_sub(1).map(|i| &keys[i]), keys.get(at));
                keys.insert(at, key);
            }
            proptest::prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
            proptest::prop_assert!(keys.iter().all(|key| key.as_bytes().last() != Some(&0)));
        }
    }

    #[test]
    #[should_panic(expected = "low < high")]
    fn between_rejects_inverted_bounds() {
        let a = OrderKey::first();
        let _ = OrderKey::between(Some(&a.after()), Some(&a));
    }
}
