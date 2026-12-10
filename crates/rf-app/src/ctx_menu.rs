//! The file-list context menu (Files style): quick action buttons, our own commands, and the
//! shell's items loaded in the background into "Open with", "New" and "Show more options".
//! Shift+right-click still opens the classic Explorer menu.

use std::path::PathBuf;
use std::rc::Rc;

use futures::channel::oneshot;
use gpui_kit::assets::IconName as L;
use gpui_kit::*;
use rf_core::{Location, SortDir, SortKey};
use rf_mac::ctxmenu::{MenuOutcome, ShellItem, ShellTarget};
use rf_mac::fileops::Transfer;

use crate::fluent_menu::{self, Item, Menu, MenuIcon, Pending, Quick, Sub};
use crate::folder_view::{FolderEvent, FolderView, GroupBy, ViewMode};
use crate::t;

/// Shell verbs we show as our own commands (or that make no sense here), hidden from
/// "Show more options" — the same idea as Files' filter list.
const HIDDEN_VERBS: &[&str] = &[
    "open",
    "opennewwindow",
    "opennewtab",
    "opennewprocess",
    "explore",
    "cut",
    "copy",
    "paste",
    "pastelink",
    "delete",
    "rename",
    "properties",
    "link",
    "copyaspath",
    "pintohome",
    "pintohomefile",
    "windows.modernshare",
    "windows.share",
    "openas",
    "newfolder",
    // Windows Terminal's "Open in Terminal" (we have our own)
    "{9f156763-7844-4dc4-b2b1-901f640f5155}",
];

type Me = WeakEntity<FolderView>;

/// A menu action that runs on the folder view.
fn act(me: &Me, f: impl Fn(&mut FolderView, &mut Window, &mut Context<FolderView>) + 'static) -> impl Fn(&mut Window, &mut App) + 'static {
    let me = me.clone();
    move |w, cx| {
        let _ = me.update(cx, |v, cx| f(v, w, cx));
    }
}

fn icon(l: L) -> MenuIcon {
    MenuIcon::Lucide(l)
}

fn cursor() -> (i32, i32) {
    rf_mac::input::cursor_pos()
}

fn push_group(out: &mut Vec<Item>, group: Vec<Item>) {
    if group.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push(Item::Separator);
    }
    out.extend(group);
}

impl FolderView {
    /// Opens our context menu for the selection (or the folder background) at the mouse.
    pub fn show_context_menu(&mut self, background: bool, window: &mut Window, cx: &mut Context<Self>) {
        crate::tags::import_finder(cx, &self.selection_paths());
        let Some(dir) = self.current_dir() else { return };
        let items = if background { Vec::new() } else { self.selection_paths() };
        let background = background || items.is_empty();
        let me = cx.entity().downgrade();
        let menu = if background { self.background_menu(&me, &dir, cx) } else { self.items_menu(&me, &dir, &items, cx) };
        let menu_view = fluent_menu::show(menu, window.mouse_position(), window, cx);

        let target = if background { ShellTarget::Background(dir.clone()) } else { ShellTarget::Items(items.clone()) };
        let menu_weak = menu_view.downgrade();
        self.populate_shell_menu(menu_weak, target, background, me, cx);
    }

    /// Context menu for a row in Home's "最近访问" (Recent) list.
    pub fn show_recent_context_menu(&mut self, target: PathBuf, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        crate::tags::import_finder(cx, std::slice::from_ref(&target));
        let me = cx.entity().downgrade();
        let prefs = cx.global::<crate::settings::Settings>();
        let mp = prefs.menu.clone();
        let mut quick = Vec::new();
        {
            let p = target.clone();
            quick.push(Quick::new(L::Scissors, t!("Kes"), true, move |_, _| {
                let p = p.clone();
                rf_mac::sta::run(move |owner| {
                    let _ = rf_mac::clipboard::set_files(owner, &[p], Transfer::Move);
                });
            }));
        }
        {
            let p = target.clone();
            quick.push(Quick::new(L::Copy, t!("Kopyala"), true, move |_, _| {
                let p = p.clone();
                rf_mac::sta::run(move |owner| {
                    let _ = rf_mac::clipboard::set_files(owner, &[p], Transfer::Copy);
                });
            }));
        }
        {
            let p = target.clone();
            quick.push(Quick::new(L::Share, t!("Paylaş"), true, move |w, cx| {
                let hwnd = crate::look::window::hwnd_of(w);
                crate::share::open(hwnd, vec![p.clone()], cx);
            }));
        }
        {
            let p = target.clone();
            quick.push(Quick::new(L::Trash, t!("Sil"), true, act(&me, move |v, w, cx| {
                v.delete_paths(vec![p.clone()], false, w, cx);
            })));
        }

        let mut items: Vec<Item> = Vec::new();
        let p_open = target.clone();
        items.push(Item::action(t!("Aç"), icon(L::SquareArrowOutUpRight), act(&me, move |v, _, cx| {
            if is_dir {
                v.navigate(Location::Path(p_open.clone()), cx);
            } else {
                crate::folder_view::open_in_background(p_open.clone(), cx);
            }
        })));
        if !is_dir {
            items.push(Item::Sub { label: t!("Şununla aç").into(), icon: icon(L::LayoutGrid), items: Sub::Pending { key: "openwith", fallback: None } });
        }
        if let (Some(parent), Some(name)) = (target.parent(), target.file_name()) {
            let parent = parent.to_path_buf();
            let name = name.to_string_lossy().into_owned();
            let parent2 = parent.clone();
            items.push(Item::action(t!("Dosya konumunu aç"), icon(L::FolderOpen), act(&me, move |v, _, cx| {
                v.set_reselect(name.clone());
                v.navigate(Location::Path(parent.clone()), cx);
            })));
            items.push(Item::action(t!("Yeni sekmede aç"), icon(L::SquarePlus), act(&me, move |_, _, cx| {
                cx.emit(FolderEvent::OpenInNewTab(Location::Path(parent2.clone())));
            })));
        }
        {
            let p = target.clone();
            items.push(Item::action(t!("Finder'da Göster"), icon(L::FolderSearch), move |_, _| {
                let p = p.clone();
                std::thread::spawn(move || {
                    if let Err(e) = rf_mac::shell::reveal(&p) {
                        log::warn!("reveal {p:?}: {e:#}");
                    }
                });
            }));
        }
        items.push(Item::Separator);
        if mp.copy_path {
            let p = target.clone();
            items.push(Item::action(t!("Öğe yolunu kopyala"), icon(L::ClipboardCopy), move |_, cx| {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(p.to_string_lossy().into_owned()));
            }));
        }
        if mp.tags {
            items.push(Item::sub(t!("Etiketler"), icon(L::Tag), tag_items(&me, std::slice::from_ref(&target), cx)));
        }
        items.push(Item::Separator);
        {
            let p = target.clone();
            items.push(Item::action(t!("Özellikler"), icon(L::Info), act(&me, move |_, _, _| {
                let p = p.clone();
                std::thread::spawn(move || {
                    if let Err(e) = rf_mac::shell::show_info(&[p]) {
                        log::warn!("show_info: {e:#}");
                    }
                });
            })));
        }

        if let (Some(parent), Some(name)) = (target.parent(), target.file_name()) {
            let parent = parent.to_path_buf();
            let name = name.to_string_lossy().into_owned();
            items.push(Item::action(t!("Yeniden adlandır"), icon(L::TextCursorInput), act(&me, move |v, _, cx| {
                v.navigate(Location::Path(parent.clone()), cx);
                v.expect_new_item(Some(name.clone()), cx);
            })));
        }
        let hidden = target.clone();
        items.push(Item::action(crate::i18n::tx("不再出现在最近访问中", "Remove from Recent"), icon(L::X), act(&me, move |_, _, cx| {
            crate::settings::update(cx, |s| {
                if !s.recent_hidden.contains(&hidden) {
                    s.recent_hidden.push(hidden.clone());
                }
            });
            cx.notify();
        })));
        let menu_view = fluent_menu::show(Menu { quick, items }, window.mouse_position(), window, cx);
        if !is_dir {
            let menu_weak = menu_view.downgrade();
            self.populate_shell_menu(menu_weak, ShellTarget::Items(vec![target]), false, me, cx);
        }
    }

    fn populate_shell_menu(
        &self,
        menu_weak: gpui_kit::WeakEntity<fluent_menu::MenuView>,
        target: ShellTarget,
        background: bool,
        me: Me,
        cx: &mut Context<Self>,
    ) {
        let items = match &target {
            ShellTarget::Items(v) => v.clone(),
            ShellTarget::One(p) => vec![p.clone()],
            ShellTarget::Background(_) => Vec::new(),
        };
        let (tx, rx) = oneshot::channel();
        rf_mac::sta::run(move |owner| {
            let open_icon: Option<rf_mac::thumbs::Bgra> = if !background {
                items
                    .iter()
                    .find(|p| p.is_file())
                    .and_then(|file| {
                        let app_path = rf_mac::shell::default_application_for_document(file);
                        app_path.and_then(|app| {
                            rf_mac::thumbs::get_image(&app, 32, rf_mac::thumbs::Kind::Icon).ok()
                        })
                    })
            } else {
                None
            };
            let apps = if background { Vec::new() } else { rf_mac::shell::applications_for_documents(&items) };
            let own: Vec<SystemProgram> = apps.into_iter()
                .map(|app| app.to_string_lossy().into_owned())
                .map(|program| {
                    let icon = rf_mac::thumbs::get_image(std::path::Path::new(&program), 32, rf_mac::thumbs::Kind::Icon).ok();
                    (program, icon)
                })
                .collect();
            let _ = tx.send((rf_mac::ctxmenu::build(owner, &target, false).map_err(|e| format!("{e:#}")), own, open_icon));
        });
        cx.spawn(async move |_, cx| {
            let (result, own, open_icon) = rx.await.unwrap_or_else(|_| (Err("cancelled".into()), Vec::new(), None));
            let _ = cx.update(|cx| {
                let (more, open_with, new) = match result {
                    Ok((session, shell)) => split_shell_items(&me, session, shell, background, cx),
                    Err(e) => {
                        log::warn!("shell menu: {e}");
                        (Pending::Failed, Pending::Failed, Pending::Failed)
                    }
                };
                let open_with = with_system_programs(&me, own, open_with);
                let inline = !cx.global::<crate::settings::Settings>().menu.shell_submenu;
                if let Some(m) = menu_weak.upgrade() {
                    m.update(cx, |m, cx| {
                        if let Some(img) = open_icon.as_ref().and_then(crate::image_cache::to_render_image) {
                            m.set_action_icon(t!("Aç"), MenuIcon::Image(img), cx);
                        }
                        m.set_pending("more", more, cx);
                        m.set_pending("openwith", open_with, cx);
                        m.set_pending("new", new, cx);
                        // Settings: shell extensions listed in the menu itself, not in a submenu
                        if inline {
                            m.inline_pending("more", cx);
                        }
                    });
                }
            });
        })
        .detach();
    }

    fn clipboard_menu_items(&self, me: &Me, with_items: bool) -> Vec<Item> {
        let paste_ok = rf_mac::clipboard::can_paste();
        if !with_items {
            return vec![
                Item::action(t!("Yapıştır"), icon(L::ClipboardPaste), act(me, |v, w, cx| v.paste(w, cx))).enabled(paste_ok),
            ];
        }
        vec![
            Item::action(t!("Kes"), icon(L::Scissors), act(me, |v, w, cx| v.copy_to_clipboard(Transfer::Move, w, cx))),
            Item::action(t!("Kopyala"), icon(L::Copy), act(me, |v, w, cx| v.copy_to_clipboard(Transfer::Copy, w, cx))),
            Item::action(
                t!("Yapıştır"),
                icon(L::ClipboardPaste),
                act(me, |v, w, cx| if v.selected_is_single_dir() { v.paste_into_selected(w, cx) } else { v.paste(w, cx) }),
            ).enabled(paste_ok),
            Item::action(t!("Yeniden adlandır"), icon(L::TextCursorInput), act(me, |v, w, cx| v.rename_selection(w, cx))),
            Item::action(t!("Sil"), icon(L::Trash), act(me, |v, w, cx| v.delete_selected(false, w, cx))),
        ]
    }

    fn items_menu(&self, me: &Me, dir: &std::path::Path, items: &[PathBuf], cx: &mut Context<Self>) -> Menu {
        let single_dir = items.len() == 1 && self.selected_is_single_dir();
        // a macOS package (.app, .bundle, .framework…) is a single item, not a folder to browse
        let single_package = items.len() == 1 && self.selected_is_single_package();
        let folder_dir = single_dir && !single_package;
        let all_packages = self.selected_all_packages();
        let has_files = !self.selected_is_single_dir() || single_package || items.len() > 1;
        let target_dir = if single_dir { items[0].clone() } else { dir.to_path_buf() };
        let prefs = cx.global::<crate::settings::Settings>();
        let (mp, show_flatten) = (prefs.menu.clone(), prefs.show_flatten);
        let paste_ok = rf_mac::clipboard::can_paste();
        let mut out: Vec<Item> = Vec::new();

        // Group 1 (top): open & locate
        let mut g2: Vec<Item> = Vec::new();
        g2.push(Item::action(t!("Aç"), icon(L::SquareArrowOutUpRight), act(me, |v, _, cx| v.open_selected(cx))).hint("Enter"));
        if single_package {
            // Finder's own verb: opens the bundle folder itself, so what is inside can be browsed.
            let p = target_dir.clone();
            g2.push(Item::action(t!("Paket İçeriğini Göster"), icon(L::FolderOpen), act(me, move |v, _, cx| {
                if cx.global::<crate::settings::Settings>().open_folders_in_new_tab {
                    cx.emit(FolderEvent::OpenInNewTab(Location::Path(p.clone())));
                } else {
                    v.navigate(Location::Path(p.clone()), cx);
                }
            })));
        }
        if folder_dir {
            let (a, b) = (target_dir.clone(), target_dir.clone());
            if mp.open_in_new_tab {
                g2.push(Item::action(t!("Yeni sekmede aç"), icon(L::SquarePlus), act(me, move |_, _, cx| {
                    cx.emit(FolderEvent::OpenInNewTab(Location::Path(a.clone())))
                })));
            }
            if mp.open_in_new_window {
                g2.push(Item::action(t!("Yeni pencerede aç"), icon(L::AppWindow), act(me, move |_, _, cx| {
                    cx.emit(FolderEvent::OpenInNewWindow(Location::Path(b.clone())))
                })));
            }
            if self.dual {
                let c = target_dir.clone();
                g2.push(Item::action(t!("Diğer panelde aç"), icon(L::Columns2), act(me, move |_, _, cx| {
                    cx.emit(FolderEvent::OpenInOtherPane(Location::Path(c.clone())))
                })));
            }
        }
        if has_files {
            g2.push(Item::Sub { label: t!("Şununla aç").into(), icon: icon(L::LayoutGrid), items: Sub::Pending { key: "openwith", fallback: None } });
        }
        if self.is_search() && items.len() == 1 {
            let p = items[0].clone();
            g2.push(Item::action(t!("Dosya konumunu aç"), icon(L::FolderOpen), act(me, move |v, _, cx| {
                if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
                    v.set_reselect(name.to_string_lossy().into_owned());
                    v.navigate(Location::Path(parent.to_path_buf()), cx);
                }
            })));
        }
        // Finder's own "Show in Finder": the selection is revealed and selected in a Finder window.
        if !items.is_empty() {
            let paths = items.to_vec();
            g2.push(Item::action(t!("Finder'da Göster"), icon(L::FolderSearch), move |_, _| {
                let paths = paths.clone();
                std::thread::spawn(move || {
                    for p in &paths {
                        if let Err(e) = rf_mac::shell::reveal(p) {
                            log::warn!("reveal {p:?}: {e:#}");
                        }
                    }
                });
            }));
        }
        push_group(&mut out, g2);

        // Group 2: basic editing
        let mut g1: Vec<Item> = Vec::new();
        g1.push(Item::action(t!("Kes"), icon(L::Scissors), act(me, |v, w, cx| v.copy_to_clipboard(Transfer::Move, w, cx))));
        g1.push(Item::action(t!("Kopyala"), icon(L::Copy), act(me, |v, w, cx| v.copy_to_clipboard(Transfer::Copy, w, cx))));
        if mp.copy_path {
            g1.push(Item::action(t!("Öğe yolunu kopyala"), icon(L::ClipboardCopy), act(me, |v, _, cx| v.copy_path(cx))).hint("Ctrl+Shift+C"));
        }
        g1.push(
            Item::action(
                t!("Yapıştır"),
                icon(L::ClipboardPaste),
                act(me, |v, w, cx| if v.selected_is_single_dir() { v.paste_into_selected(w, cx) } else { v.paste(w, cx) }),
            )
            .enabled(paste_ok),
        );
        if !items.is_empty() {
            g1.push(Item::action(t!("Çoğalt"), icon(L::Copy), act(me, |v, _, cx| v.duplicate_items(cx))).hint("Cmd+D"));
        }
        g1.push(Item::action(t!("Yeniden adlandır"), icon(L::TextCursorInput), act(me, |v, w, cx| v.rename_selection(w, cx))));
        if items.len() > 1 && !self.is_search() {
            let b = items.to_vec();
            g1.push(Item::action(t!("Toplu yeniden adlandır…"), icon(L::PencilLine), act(me, move |_, _, cx| cx.emit(FolderEvent::BulkRename(b.clone())))).hint("F2"));
        }
        g1.push(Item::action(t!("Sil"), icon(L::Trash), act(me, |v, w, cx| v.delete_selected(false, w, cx))));
        push_group(&mut out, g1);

        // Group 3: file processing
        let mut g3: Vec<Item> = Vec::new();
        if mp.create_shortcut {
            let link_items = items.to_vec();
            g3.push(Item::action(t!("Kısayol oluştur"), icon(L::Link), move |_, _| send_shortcuts_to_desktop(link_items.clone())));
        }
        if !self.is_search() && !all_packages {
            let sel = items.to_vec();
            g3.push(Item::action(t!("Seçimle klasör oluştur"), icon(L::FolderInput), act(me, move |v, _, cx| v.folder_with_selection(sel.clone(), cx))));
        }
        if folder_dir && show_flatten {
            let d = target_dir.clone();
            g3.push(Item::action(t!("Klasörü düzleştir"), icon(L::FolderTree), act(me, move |v, w, cx| v.flatten_folder(d.clone(), w, cx))));
        }
        if self.dual {
            let (c, m) = (items.to_vec(), items.to_vec());
            g3.push(Item::action(t!("Diğer panele kopyala"), icon(L::CopyPlus), act(me, move |_, _, cx| cx.emit(FolderEvent::ToOtherPane(Transfer::Copy, c.clone())))));
            g3.push(Item::action(t!("Diğer panele taşı"), icon(L::MoveRight), act(me, move |_, _, cx| cx.emit(FolderEvent::ToOtherPane(Transfer::Move, m.clone())))));
        }
        if mp.compress && !items.is_empty() {
            let sources = items.to_vec();
            let current = self.current_dir().filter(|dir| dir.is_absolute());
            g3.push(Item::action(t!("Sıkıştır"), icon(L::Archive), move |w, cx| {
                create_archive_dialog(sources.clone(), current.clone(), w, cx)
            }));
        }
        if mp.compress && !items.is_empty() && items.iter().all(|p| rf_archive::is_supported(p)) {
            use crate::status_center::ExtractTo;
            let list = items.to_vec();
            let act = |label: String, ic: L, to: ExtractTo| {
                let list = list.clone();
                Item::action(label, icon(ic), move |_, cx| crate::status_center::extract_to(cx, list.clone(), to.clone()))
            };
            let named = if items.len() > 1 {
                t!("Her birini kendi klasörüne çıkar").to_string()
            } else {
                format!("{} {}/", t!("Klasöre çıkar:"), crate::ops::archive_stem(&items[0]))
            };
            let pick = list.clone();
            g3.push(Item::sub(
                t!("Çıkar"),
                icon(L::FolderOutput),
                vec![
                    act(t!("Buraya çıkar").to_string(), L::FolderDown, ExtractTo::Here),
                    act(t!("Akıllı çıkar").to_string(), L::Zap, ExtractTo::Smart),
                    act(named, L::FolderInput, ExtractTo::Named),
                    Item::action(t!("Şuraya çıkar…"), icon(L::FolderSearch), move |_, cx| crate::status_center::extract_pick(cx, pick.clone())),
                ],
            ));
        }
        if !items.is_empty() && items.iter().all(|p| rf_mac::rotate::can_rotate(p) && crate::archive_view::split(p).is_none()) {
            g3.push(Item::action(t!("Sağa döndür"), icon(L::RotateCw), act(me, |v, w, cx| v.rotate_selection(true, w, cx))));
            g3.push(Item::action(t!("Sola döndür"), icon(L::RotateCcw), act(me, |v, w, cx| v.rotate_selection(false, w, cx))));
        }
        if items.len() == 1 {
            let p = items[0].clone();
            if rf_mac::fileactions::is_image(&p) {
                g3.push(Item::action(t!("Masaüstü arka planı yap"), icon(L::Monitor), move |_, _| {
                    let p = p.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = rf_mac::fileactions::set_wallpaper(&p) {
                            log::warn!("wallpaper: {e:#}");
                        }
                    });
                }));
            }
        }
        if !items.is_empty() && items.iter().all(|p| rf_mac::fileactions::is_font(p)) {
            let fonts = items.to_vec();
            g3.push(Item::action(t!("Yazı tipini yükle"), icon(L::Type), move |w, cx| {
                let fonts = fonts.clone();
                let title = format!("{} {}", t!("Yazı tipi yükleniyor:"), crate::i18n::items(fonts.len()));
                crate::status_center::start_with(cx, title, move |_| {
                    for f in &fonts {
                        rf_mac::fileactions::install_font_for_user(f)?;
                    }
                    Ok(true)
                }, None);
                let _ = w;
            }));
        }
        if !items.is_empty() && items.iter().all(|p| {
            rf_mac::fileactions::is_image(p) && crate::archive_view::split(p).is_none() && p.is_file()
        }) {
            let qa_paths = items.to_vec();
            let qa_png = qa_paths.clone();
            let qa_jpg = qa_paths.clone();
            let qa_items = vec![
                Item::action(crate::i18n::tx("PNG'ye Dönüştür", "Convert to PNG"), MenuIcon::None, move |_, _| {
                    let qa_png = qa_png.clone();
                    std::thread::spawn(move || {
                        for p in &qa_png {
                            if let Err(e) = rf_mac::quick_actions::convert_image(p, "png") {
                                log::warn!("convert_image png {p:?}: {e:#}");
                            }
                        }
                    });
                }),
                Item::action(crate::i18n::tx("JPEG'e Dönüştür", "Convert to JPEG"), MenuIcon::None, move |_, _| {
                    let qa_jpg = qa_jpg.clone();
                    std::thread::spawn(move || {
                        for p in &qa_jpg {
                            if let Err(e) = rf_mac::quick_actions::convert_image(p, "jpeg") {
                                log::warn!("convert_image jpeg {p:?}: {e:#}");
                            }
                        }
                    });
                }),
            ];
            g3.push(Item::sub(
                crate::i18n::tx("Hızlı İşlemler", "Quick Actions"),
                icon(L::Sparkles),
                qa_items,
            ));
        }
        push_group(&mut out, g3);

        // Group 4: classification & organization
        let mut g4: Vec<Item> = Vec::new();
        if mp.tags {
            g4.push(Item::sub(t!("Etiketler"), icon(L::Tag), tag_items(me, items, cx)));
        }
        if mp.shelf && !all_packages {
            let shelf_items = items.to_vec();
            g4.push(Item::action(t!("Rafa ekle"), icon(L::Inbox), act(me, move |_, _, cx| cx.emit(FolderEvent::AddToShelf(shelf_items.clone())))).hint("Ctrl+Shift+S"));
        }
        if folder_dir && mp.pin {
            let d = target_dir.clone();
            g4.push(Item::action(t!("Kenar çubuğuna sabitle"), icon(L::Pin), act(me, move |v, _, cx| v.pin(d.clone(), cx))));
            let quick_path = target_dir.clone();
            let in_quick_access = cx.global::<crate::settings::Settings>().quick_access.as_ref().is_some_and(|v| v.contains(&quick_path));
            let label = if in_quick_access {
                crate::i18n::tx("从主页快速访问移除", "Remove from Home Quick Access")
            } else {
                crate::i18n::tx("添加到主页快速访问", "Add to Home Quick Access")
            };
            g4.push(Item::action(label, icon(L::Pin), move |_, cx| {
                crate::settings::update(cx, |s| {
                    let list = s.quick_access.get_or_insert_with(Vec::new);
                    if list.contains(&quick_path) { list.retain(|p| p != &quick_path); }
                    else { list.push(quick_path.clone()); }
                });
            }));
        }
        push_group(&mut out, g4);

        // Group 5: sharing & transfer
        let mut g5: Vec<Item> = Vec::new();
        if !items.is_empty() {
            let ad_paths = items.to_vec();
            g5.push(Item::action(crate::i18n::tx("隔空投送", "AirDrop"), icon(L::Radio), move |_, _| {
                if let Err(e) = rf_mac::share::send_airdrop(&ad_paths) {
                    log::warn!("airdrop: {e:#}");
                }
            }));
            g5.push(Item::action(t!("Paylaş"), icon(L::Share2), act(me, |v, w, cx| v.share(w, cx))));
        }
        push_group(&mut out, g5);

        // Group 6: info & advanced
        let mut g6: Vec<Item> = Vec::new();
        if folder_dir && crate::archive_view::split(&target_dir).is_none() && !rf_mac::ftp::is_ftp(&target_dir) {
            let d = target_dir.clone();
            g6.push(Item::action(t!("Disk kullanımını göster"), icon(L::ChartPie), act(me, move |_, _, cx| {
                cx.emit(FolderEvent::OpenInNewTab(Location::DiskUsage(d.clone())))
            })));
        }
        if folder_dir && mp.terminal {
            let d = target_dir.clone();
            g6.push(Item::action(t!("Terminalde aç"), icon(L::SquareTerminal), move |_, _| open_terminal(d.clone())).hint("Ctrl+Shift+`"));
        }
        g6.push(Item::action(t!("Özellikler"), icon(L::Info), act(me, |v, _, cx| v.properties(cx))).hint("Cmd+I"));
        push_group(&mut out, g6);

        Menu { quick: Vec::new(), items: out }
    }

    fn background_menu(&self, me: &Me, dir: &std::path::Path, cx: &mut Context<Self>) -> Menu {
        let mode = self.view_mode;
        let sort = self.sort;
        let group = self.group;
        let mut v: Vec<Item> = Vec::new();
        v.push(Item::sub(t!("Sayfa düzeni"), icon(L::LayoutGrid), layout_items(me, mode, self.grid_style)));
        v.push(Item::sub(t!("Sırala"), icon(L::ArrowUpDown), sort_items(me, sort, self.sort_offers(cx))));
        let mut group_menu = group_items(me, group);
        group_menu.extend(self.property_group_items(me, cx));
        v.push(Item::sub(t!("Gruplandır"), icon(L::ListTree), group_menu));
        // The folder's current view/sort/group can become the default for folders that have no
        // remembered layout of their own (Files' "Set as default" in the layout menu).
        if matches!(self.location(), rf_core::Location::Path(_)) {
            v.push(Item::action(t!("Tüm klasörler için varsayılan yap"), icon(L::CopyCheck), act(me, |v, _, cx| v.make_layout_default(cx))));
        }
        v.push(Item::action(t!("Yenile"), icon(L::RotateCw), act(me, |v, _, cx| v.refresh(cx))).hint("Ctrl+R"));
        v.push(Item::Separator);
        // what Ctrl+Z and Ctrl+Y would do, when there is something (issue 55: Explorer's "Undo Delete")
        let (undo, redo) = crate::undo::next_labels();
        if undo.is_some() {
            v.push(Item::action(undo_text(undo), icon(L::Undo2), |_, cx| crate::undo::undo(cx)).hint("Ctrl+Z"));
        }
        if redo.is_some() {
            v.push(Item::action(redo_text(redo), icon(L::Redo2), |_, cx| crate::undo::redo(cx)).hint("Ctrl+Y"));
        }
        let fallback = Rc::new(own_new_items(me));
        v.push(Item::Sub { label: t!("Yeni").into(), icon: icon(L::CirclePlus), items: Sub::Pending { key: "new", fallback: Some(fallback) } });
        v.push(Item::action(t!("Kısayol yapıştır"), icon(L::ClipboardPaste), act(me, |v, w, cx| v.paste_shortcuts(w, cx))).enabled(rf_mac::clipboard::has_files()));
        let d = dir.to_path_buf();
        v.push(Item::action(t!("Kenar çubuğuna sabitle"), icon(L::Pin), act(me, move |v, _, cx| v.pin(d.clone(), cx))));
            let quick_path = dir.to_path_buf();
            let in_quick_access = cx.global::<crate::settings::Settings>().quick_access.as_ref().is_some_and(|v| v.contains(&quick_path));
            let label = if in_quick_access {
                crate::i18n::tx("从主页快速访问移除", "Remove from Home Quick Access")
            } else {
                crate::i18n::tx("添加到主页快速访问", "Add to Home Quick Access")
            };
            v.push(Item::action(label, icon(L::Pin), move |_, cx| {
                crate::settings::update(cx, |s| {
                    let list = s.quick_access.get_or_insert_with(Vec::new);
                    if list.contains(&quick_path) { list.retain(|p| p != &quick_path); }
                    else { list.push(quick_path.clone()); }
                });
            }));
        v.push(Item::action(t!("Yolu kopyala"), icon(L::ClipboardCopy), act(me, |v, _, cx| v.copy_path(cx))));
        if !self.is_search() && !crate::archive_view::is_browsable_path(dir) && !rf_mac::ftp::is_ftp(dir) {
            let d = dir.to_path_buf();
            v.push(Item::action(t!("Disk kullanımını göster"), icon(L::ChartPie), act(me, move |_, _, cx| {
                cx.emit(FolderEvent::OpenInNewTab(Location::DiskUsage(d.clone())))
            })));
        }
        let show_hidden = self.filter.show_hidden;
        v.push(Item::action(t!("Gizli öğeleri göster"), icon(L::Eye), act(me, |v, _, cx| v.toggle_hidden(cx))).checked(show_hidden).hint("Ctrl+H"));
        v.push(Item::Separator);
        let d = dir.to_path_buf();
        v.push(Item::action(t!("Terminalde aç"), icon(L::SquareTerminal), move |_, _| open_terminal(d.clone())).hint("Ctrl+Shift+`"));
        // Git (Files: initialize / clone from the folder background)
        if !self.is_search() && !crate::archive_view::is_browsable_path(dir) {
            let mut git_items = Vec::new();
            if self.git.is_none() {
                let (m, d) = (me.clone(), dir.to_path_buf());
                git_items.push(Item::action(t!("Git deposu başlat"), icon(L::GitBranchPlus), move |_, cx| crate::git_ui::init_repo(m.clone(), d.clone(), cx)));
            }
            let (m, d) = (me.clone(), dir.to_path_buf());
            git_items.push(Item::action(t!("Depoyu klonla…"), icon(L::GitFork), move |w, cx| crate::git_ui::clone_dialog(m.clone(), d.clone(), w, cx)));
            v.push(Item::sub("Git", icon(L::GitBranch), git_items));
        }
        v.push(Item::action(t!("Özellikler"), icon(L::Info), act(me, |v, _, cx| v.folder_properties(cx))).hint("Cmd+I"));
        {
            let mut actions = self.clipboard_menu_items(me, false);
            actions.push(Item::Separator);
            actions.extend(v);
            Menu { quick: Vec::new(), items: actions }
        }
    }

    /// F2 from the menu: bulk rename for several items, inline for one.
    pub(crate) fn rename_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_paths().len() > 1 {
            cx.emit(FolderEvent::BulkRename(self.selection_paths()));
        } else {
            self.begin_rename(window, cx);
        }
    }

    /// The native share sheet for the selection, over its owning window.
    pub(crate) fn share(&self, window: &Window, cx: &mut App) {
        let hwnd = crate::look::window::hwnd_of(window);
        crate::share::open(hwnd, self.selection_paths(), cx);
    }

    /// System Get Info of the current folder (background menu).
    pub(crate) fn folder_properties(&self, _cx: &mut App) {
        let Some(dir) = self.current_dir() else { return };
        std::thread::spawn(move || {
            if let Err(e) = rf_mac::shell::show_info(&[dir]) {
                log::warn!("show_info: {e:#}");
            }
        });
    }
}

/// "Geri al: Silme", or plain "Geri al" when there is nothing to undo.
fn undo_text(what: Option<&str>) -> String {
    match what {
        Some(w) => format!("{}: {w}", t!("Geri al")),
        None => t!("Geri al").to_string(),
    }
}

fn redo_text(what: Option<&str>) -> String {
    match what {
        Some(w) => format!("{}: {w}", t!("Yinele")),
        None => t!("Yinele").to_string(),
    }
}

fn layout_items(me: &Me, mode: ViewMode, style: crate::folder_view::GridStyle) -> Vec<Item> {
    use crate::folder_view::GridStyle;
    let layout = |label: &str, l: L, m: ViewMode, st: GridStyle, hint: &str| {
        let on = mode == m && (m != ViewMode::Grid || style == st);
        Item::action(label.to_string(), icon(l), act(me, move |v, _, cx| v.set_layout(m, st, cx))).checked(on).hint(hint.to_string())
    };
    vec![
        layout(t!("Ayrıntılar"), L::List, ViewMode::Details, GridStyle::Tiles, "Ctrl+Shift+1"),
        layout(t!("Liste"), L::TextAlignJustify, ViewMode::Grid, GridStyle::List, "Ctrl+Shift+5"),
        layout(t!("Kartlar"), L::LayoutList, ViewMode::Grid, GridStyle::Cards, "Ctrl+Shift+4"),
        layout(t!("Izgara"), L::LayoutGrid, ViewMode::Grid, GridStyle::Tiles, "Ctrl+Shift+2"),
        layout(t!("Sütunlar"), L::Columns3, ViewMode::Columns, GridStyle::Tiles, "Ctrl+Shift+3"),
    ]
}

fn sort_items(me: &Me, sort: rf_core::SortSpec, offers: crate::folder_view::sort_ext::SortOffers) -> Vec<Item> {
    let by = |label: &str, k: SortKey| {
        Item::action(label.to_string(), MenuIcon::None, act(me, move |v, _, cx| {
            let mut s = v.sort;
            s.key = k;
            v.set_sort_spec(s, cx)
        }))
        .checked(sort.key == k)
    };
    let dir_item = |label: &str, d: SortDir| {
        Item::action(label.to_string(), MenuIcon::None, act(me, move |v, _, cx| {
            let mut s = v.sort;
            s.dir = d;
            v.set_sort_spec(s, cx)
        }))
        .checked(sort.dir == d)
    };
    let mut v = vec![
        by(t!("Ad"), SortKey::Name),
        by(t!("Değiştirme tarihi"), SortKey::Modified),
        by(t!("Oluşturma tarihi"), SortKey::Created),
        by(t!("Tür"), SortKey::Type),
        by(t!("Boyut"), SortKey::Size),
    ];
    // the keys that need more than the entry: tag, the folder (results from several folders), sync state
    if offers.tag {
        v.push(by(t!("Etiket"), SortKey::Tag));
    }
    if offers.path {
        v.push(by(t!("Konum"), SortKey::Path));
    }
    if offers.sync {
        v.push(by(t!("Eşitleme durumu"), SortKey::Sync));
    }
    v.push(Item::Separator);
    v.push(dir_item(t!("Artan"), SortDir::Asc));
    v.push(dir_item(t!("Azalan"), SortDir::Desc));
    v
}

/// Folders first / files first / mixed (Files' three radio items under Sort and Group).
fn order_items(me: &Me, sort: rf_core::SortSpec) -> Vec<Item> {
    let order = |label: &str, dirs: bool, files: bool| {
        Item::action(label.to_string(), MenuIcon::None, act(me, move |v, _, cx| {
            let mut s = v.sort;
            s.dirs_first = dirs;
            s.files_first = files;
            v.set_sort_spec(s, cx)
        }))
        .checked(sort.dirs_first == dirs && (dirs || sort.files_first == files))
    };
    vec![
        order(t!("Önce klasörleri sırala"), true, false),
        order(t!("Önce dosyaları sırala"), false, true),
        order(t!("Dosyaları ve klasörleri birlikte sırala"), false, false),
    ]
}

fn group_items(me: &Me, group: GroupBy) -> Vec<Item> {
    let grp = |label: &str, g: GroupBy| Item::action(label.to_string(), MenuIcon::None, act(me, move |v, _, cx| v.set_group(g, cx))).checked(group == g);
    vec![
        grp(t!("Yok"), GroupBy::None),
        grp(t!("Ad"), GroupBy::Name),
        grp(t!("Tür"), GroupBy::Type),
        grp(t!("Değiştirme tarihi"), GroupBy::Modified),
        grp(t!("Yıl"), GroupBy::Year),
        grp(t!("Ay"), GroupBy::Month),
        grp(t!("Gün"), GroupBy::Day),
        grp(t!("Oluşturma tarihi"), GroupBy::Created),
        grp(t!("Boyut"), GroupBy::Size),
        grp(t!("Etiket"), GroupBy::Tag),
        grp(t!("Klasör"), GroupBy::Folder),
    ]
}

/// Drop-down menus of the command bar.
pub enum BarMenu {
    New,
    Sort,
    /// The "…" button: undo and redo, the selection commands, the folder's properties, Settings (issue 55: as Explorer's "See more"
    /// menu has them).
    More,
    /// Layout + view toggles; the flags are workspace state shown as check marks.
    View { dual: bool, shelf: bool },
}

impl FolderView {
    pub fn show_bar_menu(&mut self, which: BarMenu, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let items = match which {
            BarMenu::New => {
                let Some(dir) = self.current_dir() else { return };
                let view = fluent_menu::show(Menu { quick: Vec::new(), items: own_new_items(&me) }, pos, window, cx);
                // the shell's templates (Word, Excel…) join as soon as the shell answers
                let (tx, rx) = oneshot::channel();
                rf_mac::sta::run(move |owner| {
                    let _ = tx.send(rf_mac::ctxmenu::build(owner, &ShellTarget::Background(dir), false).ok());
                });
                let weak = view.downgrade();
                cx.spawn(async move |_, cx| {
                    let Ok(Some((session, shell))) = rx.await else { return };
                    let _ = cx.update(|cx| {
                        if let (_, _, Pending::Ready(items)) = split_shell_items(&me, session, shell, true, cx) {
                            if let Some(m) = weak.upgrade() {
                                m.update(cx, |m, cx| m.set_root((*items).clone(), cx));
                            }
                        }
                    });
                })
                .detach();
                return;
            }
            BarMenu::More => {
                let (undo, redo) = crate::undo::next_labels();
                let none = self.selected.is_empty();
                let checkboxes = cx.global::<crate::settings::Settings>().show_checkboxes;
                vec![
                    Item::action(undo_text(undo), icon(L::Undo2), move |_, cx| crate::undo::undo(cx)).hint("Ctrl+Z").enabled(undo.is_some()),
                    Item::action(redo_text(redo), icon(L::Redo2), move |_, cx| crate::undo::redo(cx)).hint("Ctrl+Y").enabled(redo.is_some()),
                    Item::Separator,
                    Item::action(t!("Tümünü seç"), icon(L::SquareCheck), act(&me, |v, _, cx| v.select_all_items(cx))).hint("Ctrl+A"),
                    Item::action(t!("Hiçbirini seçme"), icon(L::Square), act(&me, |v, _, cx| v.select_no_items(cx))).enabled(!none),
                    Item::action(t!("Seçimi tersine çevir"), icon(L::ArrowLeftRight), act(&me, |v, _, cx| v.invert_selected_items(cx))),
                    Item::action(
                        crate::i18n::tx("Seçerken onay kutularını göster", "Show checkboxes"),
                        icon(L::SquareCheck),
                        |_, cx| crate::settings::update(cx, |s| s.show_checkboxes = !s.show_checkboxes),
                    )
                    .checked(checkboxes),
                    Item::Separator,
                    Item::action(t!("Özellikler"), icon(L::Info), act(&me, |v, _, cx| v.folder_properties(cx))),
                    Item::action(t!("Ayarlar"), icon(L::Settings), |w, cx| w.dispatch_action(Box::new(crate::actions::GoSettings), cx)).hint("Ctrl+,"),
                ]
            }
            BarMenu::Sort => {
                // Files' layout: Sort ▸ / Group ▸, then the folder/file order; these apply to
                // this folder only (each folder remembers its own) unless "sync" is on
                let mut v = vec![
                    Item::sub(t!("Sırala"), icon(L::ArrowUpDown), sort_items(&me, self.sort, self.sort_offers(cx))),
                    Item::sub(t!("Gruplandır"), icon(L::ListTree), {
                        // (the chosen property columns follow the fixed keys; none chosen: nothing is added)
                        let mut g = group_items(&me, self.group);
                        g.extend(self.property_group_items(&me, cx));
                        g
                    }),
                    Item::Separator,
                ];
                v.extend(order_items(&me, self.sort));
                if matches!(self.location(), Location::Path(_)) {
                    v.push(Item::Separator);
                    v.push(Item::action(t!("Tüm klasörler için varsayılan yap"), icon(L::CopyCheck), act(&me, |v, _, cx| v.make_layout_default(cx))));
                }
                v
            }
            BarMenu::View { dual, shelf } if std::env::var_os("RF_INWINDOW_MENU").is_none() => {
                // Files' layout flyout (tiles, size slider, switches)
                // opened after this update: its first frame reads this view
                window.defer(cx, move |window, cx| crate::layout_panel::open(me, dual, shelf, pos, window, cx));
                return;
            }
            BarMenu::View { dual, shelf } => {
                let mut v = layout_items(&me, self.view_mode, self.grid_style);
                v.push(Item::Separator);
                v.push(
                    Item::action(t!("Gizli öğeleri göster"), icon(L::Eye), act(&me, |v, _, cx| v.toggle_hidden(cx)))
                        .checked(self.filter.show_hidden)
                        .hint("Ctrl+H"),
                );
                v.push(
                    Item::action(t!("Çift panel"), icon(L::Columns2), |w, cx| w.dispatch_action(Box::new(crate::actions::ToggleDualPane), cx))
                        .checked(dual)
                        .hint("Ctrl+Shift+D"),
                );
                v.push(Item::action(t!("Raf"), icon(L::Inbox), |w, cx| w.dispatch_action(Box::new(crate::actions::ToggleShelf), cx)).checked(shelf));
                v
            }
        };
        fluent_menu::show(Menu { quick: Vec::new(), items }, pos, window, cx);
    }
}

fn own_new_items(me: &Me) -> Vec<Item> {
    use crate::ops::NewFileKind;
    let folder_icon = crate::folder_view::win11_icon("folder")
        .map(MenuIcon::Image)
        .unwrap_or_else(|| MenuIcon::Tinted(L::Folder, crate::theme::kind_color(crate::icons::Category::Folder, true)));
    let ext_icon = |ext: &'static str, fallback: L| {
        crate::folder_view::file_ext_icon(ext)
            .map(MenuIcon::Image)
            .unwrap_or_else(|| icon(fallback))
    };
    vec![
        Item::action(t!("Klasör"), folder_icon, act(me, |v, _, cx| v.create_new(true, cx)))
            .hint("Ctrl+Shift+N"),
        Item::Separator,
        Item::action(t!("Metin belgesi"), ext_icon("txt", L::FileText), act(me, |v, _, cx| v.create_new_file(NewFileKind::Txt, cx))),
        Item::action(crate::i18n::tx("", "Markdown document"), ext_icon("md", L::FileText), act(me, |v, _, cx| v.create_new_file(NewFileKind::Md, cx))),
        Item::action(crate::i18n::tx("", "JSON file"), ext_icon("json", L::FileCode), act(me, |v, _, cx| v.create_new_file(NewFileKind::Json, cx))),
        Item::action(crate::i18n::tx("", "Word document"), ext_icon("docx", L::FileText), act(me, |v, _, cx| v.create_new_file(NewFileKind::Docx, cx))),
        Item::action(crate::i18n::tx("", "PowerPoint presentation"), ext_icon("pptx", L::File), act(me, |v, _, cx| v.create_new_file(NewFileKind::Pptx, cx))),
        Item::action(crate::i18n::tx("", "Excel workbook"), ext_icon("xlsx", L::FileSpreadsheet), act(me, |v, _, cx| v.create_new_file(NewFileKind::Xlsx, cx))),
    ]
}

fn tag_items(me: &Me, items: &[PathBuf], cx: &App) -> Vec<Item> {
    let store = &cx.global::<crate::tags::Tags>().0;
    store
        .defs
        .iter()
        .map(|d| {
            let all = items.iter().all(|p| store.has(p, d.id));
            let (paths, id) = (items.to_vec(), d.id);
            let color = crate::tags::color(d.color);
            Item::action(crate::i18n::td(&d.name), MenuIcon::Dot(color), act(me, move |_, _, cx| {
                crate::tags::update(cx, |t| t.toggle(&paths, id));
                cx.notify();
            }))
            .checked(all)
        })
        .collect()
}

/// Default archive name for `items`: the item's name (one) or the folder's name (several).
fn archive_stem(items: &[PathBuf]) -> Option<(PathBuf, String)> {
    let first = items.first()?;
    let dir = first.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let stem = if items.len() == 1 {
        if first.is_dir() {
            first.file_name().map(|s| s.to_string_lossy().into_owned())
        } else {
            first.file_stem().map(|s| s.to_string_lossy().into_owned())
        }
        .unwrap_or_else(|| "Arşiv".into())
    } else {
        crate::i18n::tx("", "{first} and others ({count} files)")
            .replace("{count}", &items.len().to_string())
            .replace("{first}", &rf_core::history::display_name(first))
    };
    Some((dir, stem))
}

/// Files' "Create archive" dialog: name, format and compression level.
pub(crate) fn create_archive_dialog(items: Vec<PathBuf>, directory: Option<PathBuf>, window: &mut Window, cx: &mut App) {
    use crate::prompt::{Button, Choice, Kind};
    let Some((dir, stem)) = archive_stem(&items) else { return };
    let format = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let level = std::rc::Rc::new(std::cell::Cell::new(1usize));
    let protect = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let split = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let threads = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let destination = Rc::new(std::cell::RefCell::new(directory.unwrap_or(dir)));
    let chosen_destination = destination.clone();
    let formats = [
        ("ZIP", rf_archive::Format::Zip),
        ("7z", rf_archive::Format::SevenZ),
        ("tar.zst", rf_archive::Format::TarZst),
        ("tar.gz", rf_archive::Format::TarGz),
        ("tar.xz", rf_archive::Format::TarXz),
        ("tar.bz2", rf_archive::Format::TarBz2),
        ("tar", rf_archive::Format::Tar),
    ];
    let choices = vec![
        Choice { label: t!("Biçim").into(), options: formats.iter().map(|(n, _)| SharedString::from(*n)).collect(), selected: format.clone() },
        Choice {
            label: crate::i18n::tx("", "Compression level").into(),
            options: vec![t!("Hızlı").into(), crate::i18n::tx("", "Balanced").into(), crate::i18n::tx("", "Maximum").into()],
            selected: level.clone(),
        },
        // ZIP: AES-256; 7z: AES-256 with encrypted names
        Choice { label: crate::i18n::tx("", "Encryption").into(), options: vec![t!("Yok").into(), "AES-256".into()], selected: protect.clone() },
        // (parts as 7-Zip names them: name.zip.001, .002, ...)
        Choice {
            label: t!("Parçalara böl").into(),
            options: std::iter::once(SharedString::from(t!("Yok"))).chain(SPLIT_SIZES.iter().map(|(n, _)| SharedString::from(*n))).collect(),
            selected: split.clone(),
        },
        Choice {
            label: crate::i18n::tx("", "Compression threads").into(),
            options: ["自动", "1", "4", "8"].into_iter().map(SharedString::from).collect(),
            selected: threads.clone(),
        },
    ];
    let format_for_rows = format.clone();
    let protection_for_rows = protect.clone();
    let available = move |row| {
        let fmt = formats[format_for_rows.get()].1;
        match row {
            1 => fmt != rf_archive::Format::Tar,
            2 | 3 => fmt.encrypts(),
            4 => match fmt {
                rf_archive::Format::Zip => protection_for_rows.get() == 0,
                rf_archive::Format::SevenZ | rf_archive::Format::TarZst => true,
                _ => false,
            },
            _ => true,
        }
    };
    let available_for_submit = available.clone();
    let create = Button::new(crate::i18n::tx("", "OK"), Kind::Primary, move |name, window, cx| {
        let name = name.unwrap_or_default();
        let name = name.trim();
        if name.is_empty() {
            return Err(t!("Bir ad girin").into());
        }
        if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            return Err(t!("Ad şu karakterleri içeremez: \\ / : * ? \" < > |").into());
        }
        let lvl = [1, 5, 9][level.get().min(2)];
        let fmt = formats.get(format.get()).map(|f| f.1).unwrap_or(rf_archive::Format::Zip);
        let volume_size = if available_for_submit(3) {
            split.get().checked_sub(1).and_then(|i| SPLIT_SIZES.get(i)).map(|s| s.1)
        } else {
            None
        };
        let dest = chosen_destination.borrow().join(format!("{name}.{}", fmt.extension()));
        let settings = cx.global::<crate::settings::Settings>();
        let opts = rf_archive::CompressOptions {
            volume_size,
            threads: if available_for_submit(4) { [None, Some(1), Some(4), Some(8)][threads.get()] } else { None },
            windows_names: settings.archive_windows_names,
            skip_macos_metadata: settings.archive_skip_macos_metadata,
            ..Default::default()
        };
        if available_for_submit(2) && protect.get() == 1 {
            // asked after this dialog closes (one dialog at a time)
            let items = items.clone();
            let d = dest.clone();
            let finish: Finish = Rc::new(move |cx, pw| {
                let opts = rf_archive::CompressOptions { password: Some(pw), ..opts.clone() };
                crate::status_center::compress_opts(cx, items.clone(), dest.clone(), fmt, lvl, opts)
            });
            window.defer(cx, move |window, cx| archive_password(d, finish, None, window, cx));
            return Ok(());
        }
        crate::status_center::compress_opts(cx, items.clone(), dest, fmt, lvl, opts);
        Ok(())
    });
    crate::prompt::show_with(
        t!("Sıkıştır"),
        None,
        Some((stem, crate::i18n::tx("", "File name").to_string())),
        choices,
        vec![Button::cancel(), create],
        window,
        cx,
    );
    crate::prompt::archive_fields(crate::i18n::tx("", "File name"), 2, window, cx);
    crate::prompt::archive_destination(destination, window, cx);
    crate::prompt::archive_choice_availability(available, window, cx);
}

/// "Split into parts" sizes: e-mail attachments, a CD, FAT32's file limit (4 GB less 1 MB).
const SPLIT_SIZES: &[(&str, u64)] = &[("100 MB", 100 << 20), ("1 GB", 1 << 30), ("4 GB", (4 << 30) - (1 << 20))];

type Finish = Rc<dyn Fn(&mut App, String)>;

/// "Create archive" with a password: typed twice (`first` = the first entry), then `finish`.
fn archive_password(dest: PathBuf, finish: Finish, first: Option<String>, window: &mut Window, cx: &mut App) {
    use crate::prompt::{Button, Kind};
    let again = first.is_some();
    let title = if again { t!("Parolayı tekrar girin") } else { t!("Arşiv parolası") };
    let msg = format!("{} — {}", rf_core::history::display_name(&dest), t!("Parolayı unutursanız arşiv açılamaz."));
    let label = if again { t!("Oluştur") } else { t!("Devam") };
    crate::prompt::show_secret(
        title,
        Some(msg),
        t!("Parola").to_string(),
        vec![
            Button::new(label, Kind::Primary, move |text, window, cx| {
                let pw = text.unwrap_or_default();
                if pw.is_empty() {
                    return Err(t!("Parola boş olamaz").into());
                }
                match &first {
                    None => {
                        let (d, f) = (dest.clone(), finish.clone());
                        window.defer(cx, move |window, cx| archive_password(d, f, Some(pw), window, cx));
                    }
                    Some(p) if *p == pw => finish(cx, pw),
                    Some(_) => return Err(t!("Parolalar eşleşmiyor").into()),
                }
                Ok(())
            }),
            Button::cancel(),
        ],
        window,
        cx,
    );
}

fn open_terminal(d: PathBuf) {
    std::thread::spawn(move || {
        let _ = rf_mac::shell::open_terminal(&d);
    });
}

/// Creates Finder aliases on the Desktop using the original item names.
fn send_shortcuts_to_desktop(items: Vec<PathBuf>) {
    static DESKTOP_ALIASES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    std::thread::spawn(move || {
        let Some(desktop) = dirs::desktop_dir() else {
            log::warn!("shortcut: Desktop directory unavailable");
            return;
        };
        let _guard = DESKTOP_ALIASES.lock().unwrap_or_else(|e| e.into_inner());
        for target in items {
            let Some(name) = target.file_name() else { continue };
            let link = rf_mac::fileops::unique_name(&desktop, &name.to_string_lossy(), "");
            if let Err(e) = rf_mac::shortcut::create(&link, &target) {
                log::warn!("shortcut: {e:#}");
            }
        }
    });
}

/// An application offered by macOS and its optional icon.
type SystemProgram = (String, Option<rf_mac::thumbs::Bgra>);

fn with_system_programs(me: &Me, own: Vec<SystemProgram>, rest: Pending) -> Pending {
    if own.is_empty() {
        return rest;
    }
    let mut items: Vec<Item> = own
        .into_iter()
        .map(|(program, picture)| {
            let picture = picture.as_ref().and_then(crate::image_cache::to_render_image).map(MenuIcon::Image).unwrap_or_else(|| icon(L::AppWindow));
            let label = std::path::Path::new(&program).file_stem().and_then(|s| s.to_str()).unwrap_or(&program).to_owned();
            Item::action(label, picture, act(me, move |v, window, cx| v.open_selection_in(program.clone(), window, cx)))
        })
        .collect();
    if let Pending::Ready(more) = &rest
        && !more.is_empty()
    {
        items.push(Item::Separator);
        items.extend(more.iter().cloned());
    }
    Pending::Ready(Rc::new(items))
}

/// Turns the shell menu into our three lazy lists: "Show more options" (what is left after
/// hiding our own commands), "Open with" and "New".
fn split_shell_items(me: &Me, session: u64, shell: Vec<ShellItem>, background: bool, cx: &mut App) -> (Pending, Pending, Pending) {
    let is_hidden = |it: &ShellItem| !it.verb.is_empty() && HIDDEN_VERBS.contains(&it.verb.to_ascii_lowercase().as_str());
    let has_child_verb = |it: &ShellItem, verb: &str| it.children.iter().any(|c| c.verb.eq_ignore_ascii_case(verb));

    let mut more_src = Vec::new();
    let mut open_with: Option<Vec<ShellItem>> = None;
    let mut new: Option<Vec<ShellItem>> = None;
    for it in shell {
        if !it.children.is_empty() && has_child_verb(&it, "openas") {
            open_with = Some(it.children.clone());
            continue;
        }
        if !it.children.is_empty() && has_child_verb(&it, "NewFolder") {
            new = Some(it.children.clone());
            continue;
        }
        if it.verb.eq_ignore_ascii_case("openas") && open_with.is_none() {
            // a single "Open with…" entry: say what it does
            open_with = Some(vec![ShellItem { label: t!("Başka bir uygulama seç").into(), ..it.clone() }]);
        }
        if is_hidden(&it) {
            continue;
        }
        more_src.push(it);
    }
    let more = to_items(me, session, &tidy(more_src), cx);

    let open_with = match open_with {
        Some(v) => Pending::Ready(Rc::new(to_items(me, session, &tidy(v), cx))),
        None => Pending::Ready(Rc::new(vec![Item::action(t!("Başka bir uygulama seç"), icon(L::LayoutGrid), act(me, |v, _, _| v.open_with()))])),
    };
    let new = match new.filter(|_| background) {
        Some(v) => {
            // ours for Folder and Text (inline rename), the shell for every other template
            let rest: Vec<ShellItem> = v
                .into_iter()
                .filter(|c| !c.verb.eq_ignore_ascii_case("NewFolder") && !c.verb.eq_ignore_ascii_case(".txt"))
                .collect();
            let mut items = own_new_items(me);
            let rest = to_items(me, session, &tidy(rest), cx);
            if !rest.is_empty() {
                items.push(Item::Separator);
                items.extend(rest);
            }
            Pending::Ready(Rc::new(items))
        }
        None => Pending::Failed,
    };
    (Pending::Ready(Rc::new(more)), open_with, new)
}

/// No leading/trailing/double separators.
fn tidy(items: Vec<ShellItem>) -> Vec<ShellItem> {
    let mut out: Vec<ShellItem> = Vec::with_capacity(items.len());
    for it in items {
        if it.separator && out.last().is_none_or(|l| l.separator) {
            continue;
        }
        out.push(it);
    }
    while out.last().is_some_and(|l| l.separator) {
        out.pop();
    }
    out
}

/// Fills the "more" submenu of an open menu with the shell's items for `target` (sidebar,
/// drives…); `me` receives "Rename" if the shell asks for it.
pub fn load_shell_more(menu: WeakEntity<fluent_menu::MenuView>, target: ShellTarget, me: Me, cx: &mut App) {
    let (tx, rx) = oneshot::channel();
    rf_mac::sta::run(move |owner| {
        let _ = tx.send(rf_mac::ctxmenu::build(owner, &target, false).map_err(|e| format!("{e:#}")));
    });
    cx.spawn(async move |cx| {
        let r = rx.await.unwrap_or_else(|_| Err("cancelled".into()));
        let _ = cx.update(|cx| {
            let pending = match r {
                Ok((session, shell)) => {
                    let is_hidden = |it: &ShellItem| !it.verb.is_empty() && HIDDEN_VERBS.contains(&it.verb.to_ascii_lowercase().as_str());
                    let keep: Vec<ShellItem> = shell.into_iter().filter(|it| !is_hidden(it)).collect();
                    Pending::Ready(Rc::new(to_items(&me, session, &tidy(keep), cx)))
                }
                Err(e) => {
                    log::warn!("shell menu: {e}");
                    Pending::Failed
                }
            };
            if let Some(m) = menu.upgrade() {
                m.update(cx, |m, cx| m.set_pending("more", pending, cx));
            }
        });
    })
    .detach();
}

fn to_items(me: &Me, session: u64, items: &[ShellItem], cx: &mut App) -> Vec<Item> {
    items
        .iter()
        .map(|it| {
            if it.separator {
                return Item::Separator;
            }
            let icon = it.icon.as_ref().and_then(|i| fluent_menu::shell_icon(i, cx)).map(MenuIcon::Image).unwrap_or(MenuIcon::None);
            if !it.children.is_empty() {
                return Item::Sub { label: it.label.clone().into(), icon, items: Sub::Items(Rc::new(to_items(me, session, &tidy(it.children.clone()), cx))) };
            }
            let (id, me) = (it.id, me.clone());
            let mut item = Item::action(it.label.clone(), icon, move |_, cx| invoke_shell(&me, session, id, cx)).enabled(it.enabled);
            if let Some(h) = &it.hint {
                item = item.hint(h.clone());
            }
            item
        })
        .collect()
}

fn invoke_shell(me: &Me, session: u64, id: u32, cx: &mut App) {
    let (tx, rx) = oneshot::channel();
    rf_mac::sta::run(move |owner| {
        let r = rf_mac::ctxmenu::invoke(owner, session, id, cursor());
        if let Err(e) = &r {
            log::warn!("shell command: {e:#}");
        }
        let _ = tx.send(r.ok());
    });
    let me = me.clone();
    cx.spawn(async move |cx| {
        let outcome = rx.await;
        let _ = me.update(cx, |v, cx| {
            let shell_folder = matches!(v.location(), Location::Shell { .. });
            match outcome {
                // a phone's folder has no inline rename here
                Ok(Some(MenuOutcome::Rename)) if !shell_folder => {
                    v.request_rename();
                    cx.notify();
                }
                // what the shell did on a device (a deletion, a new folder) isn't watched: list again
                Ok(Some(MenuOutcome::Invoked(_) | MenuOutcome::Rename)) if shell_folder => v.refresh(cx),
                _ => {}
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{Item, MenuIcon, push_group};

    #[test]
    fn push_group_skips_empty_groups_without_extra_separators() {
        let mut out = Vec::new();
        push_group(&mut out, Vec::new());
        assert!(out.is_empty());

        push_group(&mut out, vec![Item::action("a", MenuIcon::None, |_, _| {})]);
        push_group(&mut out, Vec::new());
        push_group(&mut out, Vec::new());
        push_group(&mut out, vec![Item::action("b", MenuIcon::None, |_, _| {})]);
        push_group(&mut out, Vec::new());

        assert_eq!(out.len(), 3);
        assert!(!matches!(out[0], Item::Separator));
        assert!(matches!(out[1], Item::Separator));
        assert!(!matches!(out[2], Item::Separator));
    }
}
