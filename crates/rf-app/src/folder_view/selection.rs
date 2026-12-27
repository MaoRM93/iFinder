use rf_core::Entry;
use std::{
    cell::Cell,
    collections::HashSet,
    ops::{Deref, DerefMut},
};

/// Index changes invalidate the aggregate even when the count stays the same.
#[derive(Default)]
pub(crate) struct Selection {
    indices: HashSet<u32>,
    totals: Cell<Option<(u64, u64, bool)>>,
}

impl Deref for Selection {
    type Target = HashSet<u32>;
    fn deref(&self) -> &Self::Target {
        &self.indices
    }
}

impl DerefMut for Selection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.totals.take();
        &mut self.indices
    }
}

impl From<HashSet<u32>> for Selection {
    fn from(indices: HashSet<u32>) -> Self {
        Self {
            indices,
            totals: Cell::default(),
        }
    }
}

impl FromIterator<u32> for Selection {
    fn from_iter<I: IntoIterator<Item = u32>>(i: I) -> Self {
        HashSet::from_iter(i).into()
    }
}

impl Selection {
    pub(super) fn invalidate_sizes(&self) {
        self.totals.set(None);
    }

    pub(super) fn summary(&self, entries: &[Entry], generation: u64) -> (usize, u64, bool) {
        if let Some((version, size, dirs)) = self.totals.get()
            && version == generation
        {
            return (self.len(), size, dirs);
        }
        let mut size = 0u64;
        let mut dirs = false;
        for &i in &self.indices {
            let e = &entries[i as usize];
            size = size.saturating_add(e.size);
            dirs |= e.is_dir();
        }
        self.totals.set(Some((generation, size, dirs)));
        (self.len(), size, dirs)
    }
}

#[test]
fn selection_changes_and_measurements_invalidate_totals() {
    use rf_core::EntryKind;
    let mut entries = [
        Entry::new("a", EntryKind::File, 1, 0, 0, 0),
        Entry::new("b", EntryKind::Dir, 2, 0, 0, 0),
    ];
    let mut s = Selection::default();
    s.insert(0);
    assert_eq!(s.summary(&entries, 0), (1, 1, false));
    s.clear();
    s.insert(1);
    assert_eq!(s.summary(&entries, 0), (1, 2, true));
    entries[1].size = 5;
    assert_eq!(s.summary(&entries, 1), (1, 5, true));
}
