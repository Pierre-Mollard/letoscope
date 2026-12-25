//! Many lists, kept in only two vectors: a project has millions of names.

use std::collections::HashMap;

#[derive(Debug)]
pub(crate) struct Lists<T> {
    all: Vec<T>,
    /// Where each list starts, then the end of the last one.
    starts: Vec<u32>,
    /// Those that changed since.
    changed: HashMap<usize, Vec<T>>,
}

impl<T> Default for Lists<T> {
    fn default() -> Self {
        Self {
            all: Vec::new(),
            starts: vec![0],
            changed: HashMap::new(),
        }
    }
}

impl<T: Copy> Lists<T> {
    /// Each item has the number of its list. Inside a list, they stay in the same order.
    pub fn new(count: usize, items: impl Iterator<Item = (usize, T)> + Clone) -> Self {
        let mut starts = vec![0u32; count + 1];
        for (list, _) in items.clone() {
            starts[list + 1] += 1;
        }
        for at in 1..starts.len() {
            starts[at] += starts[at - 1];
        }
        let Some((_, first)) = items.clone().next() else {
            return Self {
                starts,
                ..Self::default()
            };
        };
        let mut next = starts.clone();
        let mut all = vec![first; starts[count] as usize];
        for (list, item) in items {
            all[next[list] as usize] = item;
            next[list] += 1;
        }
        Self {
            all,
            starts,
            changed: HashMap::new(),
        }
    }

    pub fn get(&self, list: usize) -> &[T] {
        if !self.changed.is_empty()
            && let Some(changed) = self.changed.get(&list)
        {
            return changed;
        }
        // The names of a file that changed can be new.
        if list + 1 >= self.starts.len() {
            return &[];
        }
        &self.all[self.starts[list] as usize..self.starts[list + 1] as usize]
    }
}

impl<T: Copy + Ord> Lists<T> {
    /// Removes some items from the lists `from`, then adds others. The lists are sorted.
    pub fn replace(
        &mut self,
        from: impl Iterator<Item = usize>,
        is_removed: impl Fn(&T) -> bool,
        added: impl Iterator<Item = (usize, T)>,
    ) {
        for list in from {
            let mut items = self.get(list).to_vec();
            items.retain(|item| !is_removed(item));
            self.changed.insert(list, items);
        }
        for (list, item) in added {
            let mut items = match self.changed.remove(&list) {
                Some(items) => items,
                None => self.get(list).to_vec(),
            };
            let at = items.partition_point(|known| *known < item);
            items.insert(at, item);
            self.changed.insert(list, items);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_in_order() {
        let items = [(2, 'a'), (0, 'b'), (2, 'c')];
        let lists = Lists::new(4, items.into_iter());
        let all: Vec<_> = (0..4).map(|list| lists.get(list).to_vec()).collect();
        assert_eq!(all, [vec!['b'], vec![], vec!['a', 'c'], vec![]]);
        assert_eq!(Lists::<char>::new(1, [].into_iter()).get(0), []);
    }

    #[test]
    fn some_lists_change() {
        let mut lists = Lists::new(2, [(0, 3), (1, 1), (1, 3), (1, 5)].into_iter());
        let added = [(1, 4), (6, 9)].into_iter();
        lists.replace([0, 1].into_iter(), |&item| item == 3, added);
        assert_eq!(lists.get(0), []);
        assert_eq!(lists.get(1), [1, 4, 5]);
        assert_eq!(lists.get(6), [9]);
        assert_eq!(lists.get(4), []);
    }
}
