//! Tags as a GPUI global, backed directly by macOS Finder's `_kMDItemUserTags` xattrs.
//! The in-memory `TagStore` acts as a live cache synced bidirectionally with Finder tags.

use std::path::PathBuf;

use gpui_kit::*;
use rf_core::tags::TagStore;

pub struct Tags(pub TagStore);
impl Global for Tags {}

pub fn load() -> Tags {
    Tags(TagStore::default())
}

pub fn update(cx: &mut App, f: impl FnOnce(&mut TagStore)) {
    // Snapshot prior per-file resolved Finder tags so we only write xattrs for files whose
    // tags actually changed instead of rewriting every tagged file on disk on every toggle.
    let resolve = |store: &TagStore, ids: &[u32]| -> Vec<(String, u8)> {
        ids.iter()
            .filter_map(|id| store.def(*id).map(|d| (d.name.clone(), finder_index(d.color))))
            .collect()
    };
    let before: std::collections::HashMap<String, (PathBuf, Vec<(String, u8)>)> = {
        let store = &cx.global::<Tags>().0;
        store
            .items
            .iter()
            .map(|(k, v)| (k.clone(), (v.path.clone(), resolve(store, &v.tags))))
            .collect()
    };
    cx.update_global::<Tags, _>(|t, _| f(&mut t.0));
    let mut writes: Vec<(PathBuf, Vec<(String, u8)>)> = Vec::new();
    {
        let store = &cx.global::<Tags>().0;
        for (key, item) in &store.items {
            let now = resolve(store, &item.tags);
            if before.get(key).is_none_or(|(_, prev)| *prev != now) {
                writes.push((item.path.clone(), now));
            }
        }
        for (key, (path, _)) in before {
            if !store.items.contains_key(&key) {
                writes.push((path, Vec::new()));
            }
        }
    }
    if !writes.is_empty() {
        write_finder(writes);
    }
    cx.refresh_windows();
}

// ---------------------------------------------------------------- Finder tags (macOS)

/// The Finder's tag colours, by index (1 grey … 7 orange), with the app's palette colours.
const FINDER_COLORS: [(u8, u32); 7] = [
    (1, 0x8E8E93),
    (2, 0x30D158),
    (3, 0xBF5AF2),
    (4, 0x0A84FF),
    (5, 0xFFD60A),
    (6, 0xFF453A),
    (7, 0xFF9F0A),
];

fn finder_index(color: u32) -> u8 {
    let d = |a: u32, b: u32| {
        let (ar, ag, ab) = ((a >> 16) & 0xFF, (a >> 8) & 0xFF, a & 0xFF);
        let (br, bg, bb) = ((b >> 16) & 0xFF, (b >> 8) & 0xFF, b & 0xFF);
        (ar as i64 - br as i64).pow(2) + (ag as i64 - bg as i64).pow(2) + (ab as i64 - bb as i64).pow(2)
    };
    FINDER_COLORS.iter().min_by_key(|(_, c)| d(*c, color)).map(|(i, _)| *i).unwrap_or(6)
}

fn finder_color(index: u8) -> u32 {
    FINDER_COLORS.iter().find(|(i, _)| *i == index).map(|(_, c)| *c).unwrap_or(0xC7C7CC)
}

/// Writes changed items' tags to macOS Finder's `_kMDItemUserTags` attribute (empty clears it).
fn write_finder(writes: Vec<(PathBuf, Vec<(String, u8)>)>) {
    std::thread::spawn(move || {
        for (path, tags) in writes {
            if let Err(e) = rf_mac::tags::write(&path, &tags) {
                log::debug!("finder tags: {}: {e}", path.display());
            }
        }
    });
}

/// Syncs the Finder tags of `paths` into the in-memory cache (both additions and removals
/// made in Finder). Capped: a menu on a thousand files stays quick.
pub fn import_finder(cx: &mut App, paths: &[std::path::PathBuf]) {
    let paths: Vec<_> = paths.iter().take(200).cloned().collect();
    let work = cx.background_spawn(async move {
        paths.into_iter().map(|p| {
            let tags = rf_mac::tags::read(&p);
            (p, tags)
        }).collect::<Vec<_>>()
    });
    cx.spawn(async move |cx| {
        let records = work.await;
        let _ = cx.update(|cx| {
            let mut changed = false;
            cx.update_global::<Tags, _>(|t, _| {
                for (p, tags) in records {
                    let mut live_ids = Vec::with_capacity(tags.len());
                    for (name, index) in tags {
                        let id = t.0.defs.iter().find(|d| d.name.eq_ignore_ascii_case(&name))
                            .map(|d| d.id).unwrap_or_else(|| t.0.add(&name, finder_color(index)));
                        live_ids.push(id);
                        if !t.0.has(&p, id) {
                            t.0.toggle(std::slice::from_ref(&p), id);
                            changed = true;
                        }
                    }
                    // Remove tags that were cleared externally in Finder.
                    let stale: Vec<u32> = t.0.tags_of(&p).iter().copied().filter(|id| !live_ids.contains(id)).collect();
                    for id in stale {
                        t.0.toggle(std::slice::from_ref(&p), id);
                        changed = true;
                    }
                }
            });
            if changed {
                cx.refresh_windows();
            }
        });
    }).detach();
}

pub fn color(c: u32) -> Hsla {
    rgb(c).into()
}

/// How a tag joins the result of a tag query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    /// Items that have this tag too.
    And,
    /// Also the items that have this tag.
    Or,
    /// Without the items that have this tag.
    Not,
}

/// The tags of a query like `kırmızı AND iş`, `kırmızı OR mavi NOT bitti` (after `tag:`), in
/// order. Operators are AND / OR / NOT, VE / VEYA / DEĞİL (any case) or `&`, `|`, `!`; a tag
/// name may have spaces. The first tag joins with OR unless the query starts with NOT.
/// `text` is case-folded already.
pub fn parse_query(text: &str) -> Vec<(Join, String)> {
    let mut out: Vec<(Join, String)> = Vec::new();
    let mut join = Join::Or;
    let mut name = String::new();
    let flush = |join: Join, name: &mut String, out: &mut Vec<(Join, String)>| {
        if !name.is_empty() {
            out.push((join, std::mem::take(name)));
        }
    };
    for word in text.split_whitespace() {
        let op = match word {
            "and" | "ve" | "&" | "&&" => Some(Join::And),
            "or" | "veya" | "|" | "||" => Some(Join::Or),
            "not" | "değil" | "degil" | "!" => Some(Join::Not),
            _ => None,
        };
        match op {
            Some(op) => {
                flush(join, &mut name, &mut out);
                join = op;
            }
            None => {
                if !name.is_empty() {
                    name.push(' ');
                }
                name.push_str(word);
            }
        }
    }
    flush(join, &mut name, &mut out);
    out
}

/// The paths a tag query gives: the terms are applied left to right (no brackets). `with`
/// gives the paths of a tag by its (case-folded) name, empty for a name no tag has; `all` is
/// every tagged path (what a query starting with NOT takes from).
pub fn eval_query(terms: &[(Join, String)], with: &dyn Fn(&str) -> Vec<PathBuf>, all: &dyn Fn() -> Vec<PathBuf>) -> Vec<PathBuf> {
    use std::collections::BTreeSet;
    let mut set: BTreeSet<PathBuf> = BTreeSet::new();
    for (i, (join, name)) in terms.iter().enumerate() {
        let tagged: BTreeSet<PathBuf> = with(name).into_iter().collect();
        match join {
            Join::Or => set.extend(tagged),
            Join::And => set.retain(|p| tagged.contains(p)),
            Join::Not => {
                if i == 0 {
                    set = all().into_iter().collect();
                }
                set.retain(|p| !tagged.contains(p));
            }
        }
    }
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::{Join, eval_query, parse_query};
    use std::path::PathBuf;

    #[test]
    fn tag_queries_with_and_or_not() {
        assert_eq!(parse_query("kırmızı"), vec![(Join::Or, "kırmızı".into())]);
        assert_eq!(parse_query("kırmızı and iş dosyası"), vec![(Join::Or, "kırmızı".into()), (Join::And, "iş dosyası".into())]);
        assert_eq!(parse_query("kırmızı veya mavi değil bitti"), vec![(Join::Or, "kırmızı".into()), (Join::Or, "mavi".into()), (Join::Not, "bitti".into())]);
        assert_eq!(parse_query("not bitti"), vec![(Join::Not, "bitti".into())]);
        assert_eq!(parse_query("  "), vec![]);

        let p = |s: &str| PathBuf::from(s);
        let with = |name: &str| -> Vec<PathBuf> {
            match name {
                "kırmızı" => vec![p("a"), p("b")],
                "mavi" => vec![p("b"), p("c")],
                "bitti" => vec![p("c")],
                _ => Vec::new(),
            }
        };
        let all = || vec![p("a"), p("b"), p("c")];
        let run = |q: &str| eval_query(&parse_query(q), &with, &all);
        assert_eq!(run("kırmızı"), vec![p("a"), p("b")]);
        assert_eq!(run("kırmızı and mavi"), vec![p("b")]);
        assert_eq!(run("kırmızı or mavi"), vec![p("a"), p("b"), p("c")]);
        assert_eq!(run("kırmızı or mavi not bitti"), vec![p("a"), p("b")]);
        assert_eq!(run("not kırmızı"), vec![p("c")]);
        // a name no tag has: nothing with AND, no change with OR / NOT
        assert!(run("kırmızı and yok").is_empty());
        assert_eq!(run("kırmızı or yok"), vec![p("a"), p("b")]);
    }
}
