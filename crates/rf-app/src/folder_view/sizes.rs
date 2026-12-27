use super::*;
use std::time::Duration;

impl FolderView {
    /// The virtual list has already queued its visible rows. Fill the rest
    /// gradually without requiring each row to be scrolled into view.
    pub(super) fn prefetch_folder_sizes(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.size_prefetch.is_some() || self.entries.is_empty() {
            return;
        }
        let Location::Path(root) = self.location() else {
            return;
        };
        if rf_mac::ftp::is_ftp(root) || root.parent().is_none() || root.starts_with("/Volumes") {
            return;
        }
        let mut cursor = 0;
        self.size_prefetch = Some(cx.spawn(async move |this, cx| {
            let mut delay = 20;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let more = this.update(cx, |v, cx| {
                    if !cx
                        .global::<crate::settings::Settings>()
                        .calculate_folder_sizes
                    {
                        return false;
                    }
                    // An exceptionally large visible directory must not block
                    // all the other sizes while free workers are available.
                    if v.size_batches
                        .iter()
                        .map(|(batch, _)| batch.remaining())
                        .sum::<usize>()
                        > 1
                    {
                        delay = 60;
                        return true;
                    }
                    let dirs = v.next_size_paths(&mut cursor);
                    delay = if dirs.is_empty() { 4 } else { 35 };
                    if !dirs.is_empty() {
                        v.run_size_batch(dirs, true, cx);
                    }
                    cursor < v.entries.len()
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn next_size_paths(&mut self, cursor: &mut usize) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let end = self.entries.len().min(*cursor + 1024);
        while *cursor < end && dirs.len() < 32 {
            let i = *cursor;
            *cursor += 1;
            let e = &self.entries[i];
            if !e.is_dir()
                || e.link
                || e.is_symlink()
                || e.is_cloud_placeholder()
                || !self.filter.accepts(e)
            {
                continue;
            }
            let Some(path) = self.path_of(i as u32) else {
                continue;
            };
            if self.folder_sizes.contains_key(&path) {
                continue;
            }
            self.size_indices.insert(path.clone(), i as u32);
            self.folder_sizes.insert(path.clone(), DirSize::Partial(0));
            dirs.push(path);
        }
        dirs
    }
}

#[cfg(test)]
mod tests {
    use super::{DirSize, FolderView, ImageCache, Location, Places};
    use gpui::{AppContext, TestAppContext};
    use rf_core::{Entry, EntryKind};

    #[gpui::test]
    fn prefetch_skips_visible_requests_and_reaches_offscreen_folders(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(crate::settings::Settings::default());
            let places = cx.new(|_| Places::empty_for_test());
            let images = cx.new(ImageCache::new);
            let view = cx.new(|cx| {
                FolderView::new(
                    Location::Path(root.path().to_owned()),
                    places,
                    images,
                    true,
                    cx,
                )
            });
            view.update(cx, |v, _| {
                v.entries = std::sync::Arc::new(
                    (0..80)
                        .map(|i| Entry::new(&format!("folder{i}"), EntryKind::Dir, 0, 0, 0, 0))
                        .collect(),
                );
                let first = root.path().join("folder0");
                v.folder_sizes.insert(first.clone(), DirSize::Partial(0));
                let mut cursor = 0;
                let mut queued = vec![];
                while cursor < v.entries.len() {
                    let batch = v.next_size_paths(&mut cursor);
                    assert!(batch.len() <= 32);
                    queued.extend(batch);
                }
                assert_eq!(queued.len(), 79);
                assert!(!queued.contains(&first));
                assert_eq!(v.size_indices[&root.path().join("folder79")], 79);
            });
        });
    }
}
