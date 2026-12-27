use super::*;

impl FolderView {
    /// One worker per tab. Superseded requests coalesce into the latest spec.
    pub(super) fn request_view(&mut self, cx: &mut Context<Self>) {
        if self.entries.len() < 2048 || self.loading || self.sort.key.needs_ranks() {
            self.rebuild_visible();
            return;
        }
        if self.computing_view {
            self.view_pending = true;
            return;
        }
        self.computing_view = true;
        let entries = self.entries.clone();
        let version = (self.generation, self.entries_gen);
        let (sort, filter, group, split) = (
            self.sort,
            self.filter.clone(),
            self.group,
            self.content_start,
        );
        let cached = self
            .sorted_cache
            .as_ref()
            .filter(|(s, g, _)| *s == sort && *g == version.1)
            .map(|(_, _, order)| order.clone());
        let job = cx.background_spawn(async move {
            let order = cached.unwrap_or_else(|| {
                let mut indices = (0..entries.len() as u32).collect::<Vec<_>>();
                sort.sort_indices(&entries, &mut indices);
                Arc::new(indices)
            });
            let view = (!group.needs_extra()).then(|| {
                view_from_sorted(&entries, order.clone(), &filter, sort, group, None, split)
            });
            (order, view)
        });
        cx.spawn(async move |this, cx| {
            let (order, view) = job.await;
            let _ = this.update(cx, |v, cx| {
                v.computing_view = false;
                let pending = std::mem::take(&mut v.view_pending);
                if version != (v.generation, v.entries_gen)
                    || sort != v.sort
                    || split != v.content_start
                {
                    if pending && !v.sortx_must_wait() {
                        v.request_view(cx);
                    }
                    return;
                }
                v.sorted_cache = Some((sort, version.1, order));
                if pending {
                    v.request_view(cx);
                    return;
                }
                let cursor = v.cursor_entry();
                let anchor = v.anchor.and_then(|i| v.visible.get(i).copied());
                let top = f32::from(-v.scroll.0.borrow().base_handle.offset().y);
                let height = if v.view_mode == ViewMode::Grid {
                    v.grid_row_h()
                } else {
                    v.row_h()
                };
                let row = (top / f32::from(height).max(1.)) as usize;
                let first = if row == 0 {
                    None
                } else {
                    let i = if v.view_mode == ViewMode::Grid {
                        row * v.grid_cols.max(1)
                    } else if v.grouped() {
                        v.row_of_vi.partition_point(|r| *r < row)
                    } else {
                        row
                    };
                    v.visible.get(i).copied()
                };
                if !v.try_install_view(view) {
                    v.rebuild_visible();
                }
                let find = |id| v.visible.iter().position(|&i| i == id);
                v.cursor = cursor.and_then(find);
                v.anchor = anchor.and_then(find);
                if let Some(i) = first.and_then(find) {
                    v.scroll
                        .scroll_to_item(v.scroll_row(i), ScrollStrategy::Top);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{FolderView, ImageCache, Location, Places, SortDir};
    use gpui::{AppContext, TestAppContext};
    use rf_core::{Entry, EntryKind};

    #[gpui::test]
    fn latest_sort_wins_and_preserves_selection(cx: &mut TestAppContext) {
        let view = cx.update(|cx| {
            cx.set_global(crate::settings::Settings::default());
            let places = cx.new(|_| Places::empty_for_test());
            let images = cx.new(ImageCache::new);
            let view = cx.new(|cx| FolderView::new(Location::Home, places, images, true, cx));
            view.update(cx, |v, cx| {
                v.loading = false;
                v.entries = std::sync::Arc::new(
                    (0..4096)
                        .map(|i| Entry::new(&format!("项目_{i}.txt"), EntryKind::File, 0, 0, 0, 0))
                        .collect(),
                );
                v.visible = (0..4096).collect();
                v.select_only(120);
                v.sort = Default::default();
                v.request_view(cx);
                v.sort.dir = SortDir::Desc;
                v.request_view(cx);
                assert!(v.view_pending);
            });
            view
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let v = view.read(cx);
            assert!(!v.computing_view && !v.view_pending);
            assert_eq!(v.visible[0], 4095);
            assert_eq!(v.cursor_entry(), Some(120));
            assert!(v.selected.contains(&120));
        });
    }
}
