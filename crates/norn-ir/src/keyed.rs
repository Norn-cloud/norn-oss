use std::collections::BTreeMap;

fn gathered<K: Ord, V>(pairs: Vec<(K, V)>) -> BTreeMap<K, V> {
    pairs.into_iter().collect()
}

pub trait Keyed: Iterator + Sized {
    fn keyed<K: Ord, V>(self) -> BTreeMap<K, V>
    where
        Self: Iterator<Item = (K, V)>,
    {
        gathered(self.collect())
    }

    fn try_keyed<K: Ord, V, E>(self) -> Result<BTreeMap<K, V>, E>
    where
        Self: Iterator<Item = Result<(K, V), E>>,
    {
        self.collect::<Result<Vec<_>, E>>().map(gathered)
    }

    fn all_keyed<K: Ord, V>(self) -> Option<BTreeMap<K, V>>
    where
        Self: Iterator<Item = Option<(K, V)>>,
    {
        self.collect::<Option<Vec<_>>>().map(gathered)
    }
}

impl<I: Iterator> Keyed for I {}
