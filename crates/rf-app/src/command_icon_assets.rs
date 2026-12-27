use gpui_kit::assets::IconName as L;

pub(super) fn source(icon: L, menu: bool, theme: usize, state: usize) -> Option<&'static str> {
    let icon = match (menu, icon) {
        (true, L::Share) => L::Share2,
        (true, L::FolderDown) => L::FolderInput,
        _ => icon,
    };
    let variants = match (menu, icon) {
        (false, L::CirclePlus) => [
            [include_str!("../assets/command-icons/bar-01-0-0.svg"), include_str!("../assets/command-icons/bar-01-0-1.svg"), include_str!("../assets/command-icons/bar-01-0-2.svg"), include_str!("../assets/command-icons/bar-01-0-3.svg"), include_str!("../assets/command-icons/bar-01-0-4.svg")],
            [include_str!("../assets/command-icons/bar-01-1-0.svg"), include_str!("../assets/command-icons/bar-01-1-1.svg"), include_str!("../assets/command-icons/bar-01-1-2.svg"), include_str!("../assets/command-icons/bar-01-1-3.svg"), include_str!("../assets/command-icons/bar-01-1-4.svg")],
            [include_str!("../assets/command-icons/bar-01-2-0.svg"), include_str!("../assets/command-icons/bar-01-2-1.svg"), include_str!("../assets/command-icons/bar-01-2-2.svg"), include_str!("../assets/command-icons/bar-01-2-3.svg"), include_str!("../assets/command-icons/bar-01-2-4.svg")],
            [include_str!("../assets/command-icons/bar-01-3-0.svg"), include_str!("../assets/command-icons/bar-01-3-1.svg"), include_str!("../assets/command-icons/bar-01-3-2.svg"), include_str!("../assets/command-icons/bar-01-3-3.svg"), include_str!("../assets/command-icons/bar-01-3-4.svg")],
        ],
        (false, L::Scissors) => [
            [include_str!("../assets/command-icons/bar-02-0-0.svg"), include_str!("../assets/command-icons/bar-02-0-1.svg"), include_str!("../assets/command-icons/bar-02-0-0.svg"), include_str!("../assets/command-icons/bar-02-0-3.svg"), include_str!("../assets/command-icons/bar-02-0-4.svg")],
            [include_str!("../assets/command-icons/bar-02-1-0.svg"), include_str!("../assets/command-icons/bar-02-1-1.svg"), include_str!("../assets/command-icons/bar-02-1-0.svg"), include_str!("../assets/command-icons/bar-02-1-3.svg"), include_str!("../assets/command-icons/bar-02-1-4.svg")],
            [include_str!("../assets/command-icons/bar-02-2-0.svg"), include_str!("../assets/command-icons/bar-02-2-1.svg"), include_str!("../assets/command-icons/bar-02-2-0.svg"), include_str!("../assets/command-icons/bar-02-2-3.svg"), include_str!("../assets/command-icons/bar-02-2-4.svg")],
            [include_str!("../assets/command-icons/bar-02-3-0.svg"), include_str!("../assets/command-icons/bar-02-3-1.svg"), include_str!("../assets/command-icons/bar-02-3-0.svg"), include_str!("../assets/command-icons/bar-02-3-3.svg"), include_str!("../assets/command-icons/bar-02-3-4.svg")],
        ],
        (false, L::Copy) => [
            [include_str!("../assets/command-icons/bar-03-0-0.svg"), include_str!("../assets/command-icons/bar-03-0-1.svg"), include_str!("../assets/command-icons/bar-03-0-0.svg"), include_str!("../assets/command-icons/bar-03-0-3.svg"), include_str!("../assets/command-icons/bar-03-0-4.svg")],
            [include_str!("../assets/command-icons/bar-03-1-0.svg"), include_str!("../assets/command-icons/bar-03-1-1.svg"), include_str!("../assets/command-icons/bar-03-1-0.svg"), include_str!("../assets/command-icons/bar-03-1-3.svg"), include_str!("../assets/command-icons/bar-03-1-4.svg")],
            [include_str!("../assets/command-icons/bar-03-2-0.svg"), include_str!("../assets/command-icons/bar-03-2-1.svg"), include_str!("../assets/command-icons/bar-03-2-0.svg"), include_str!("../assets/command-icons/bar-03-2-3.svg"), include_str!("../assets/command-icons/bar-03-2-4.svg")],
            [include_str!("../assets/command-icons/bar-03-3-0.svg"), include_str!("../assets/command-icons/bar-03-3-1.svg"), include_str!("../assets/command-icons/bar-03-3-0.svg"), include_str!("../assets/command-icons/bar-03-3-3.svg"), include_str!("../assets/command-icons/bar-03-3-4.svg")],
        ],
        (false, L::ClipboardPaste) => [
            [include_str!("../assets/command-icons/bar-04-0-0.svg"), include_str!("../assets/command-icons/bar-04-0-1.svg"), include_str!("../assets/command-icons/bar-04-0-0.svg"), include_str!("../assets/command-icons/bar-04-0-3.svg"), include_str!("../assets/command-icons/bar-04-0-4.svg")],
            [include_str!("../assets/command-icons/bar-04-1-0.svg"), include_str!("../assets/command-icons/bar-04-1-1.svg"), include_str!("../assets/command-icons/bar-04-1-0.svg"), include_str!("../assets/command-icons/bar-04-1-3.svg"), include_str!("../assets/command-icons/bar-04-1-4.svg")],
            [include_str!("../assets/command-icons/bar-04-2-0.svg"), include_str!("../assets/command-icons/bar-04-2-1.svg"), include_str!("../assets/command-icons/bar-04-2-0.svg"), include_str!("../assets/command-icons/bar-04-2-3.svg"), include_str!("../assets/command-icons/bar-04-2-4.svg")],
            [include_str!("../assets/command-icons/bar-04-3-0.svg"), include_str!("../assets/command-icons/bar-04-3-1.svg"), include_str!("../assets/command-icons/bar-04-3-0.svg"), include_str!("../assets/command-icons/bar-04-3-3.svg"), include_str!("../assets/command-icons/bar-04-3-4.svg")],
        ],
        (false, L::TextCursorInput) => [
            [include_str!("../assets/command-icons/bar-05-0-0.svg"), include_str!("../assets/command-icons/bar-05-0-1.svg"), include_str!("../assets/command-icons/bar-05-0-0.svg"), include_str!("../assets/command-icons/bar-05-0-3.svg"), include_str!("../assets/command-icons/bar-05-0-4.svg")],
            [include_str!("../assets/command-icons/bar-05-1-0.svg"), include_str!("../assets/command-icons/bar-05-1-1.svg"), include_str!("../assets/command-icons/bar-05-1-0.svg"), include_str!("../assets/command-icons/bar-05-1-3.svg"), include_str!("../assets/command-icons/bar-05-1-4.svg")],
            [include_str!("../assets/command-icons/bar-05-2-0.svg"), include_str!("../assets/command-icons/bar-05-2-1.svg"), include_str!("../assets/command-icons/bar-05-2-0.svg"), include_str!("../assets/command-icons/bar-05-2-3.svg"), include_str!("../assets/command-icons/bar-05-2-4.svg")],
            [include_str!("../assets/command-icons/bar-05-3-0.svg"), include_str!("../assets/command-icons/bar-05-3-1.svg"), include_str!("../assets/command-icons/bar-05-3-0.svg"), include_str!("../assets/command-icons/bar-05-3-3.svg"), include_str!("../assets/command-icons/bar-05-3-4.svg")],
        ],
        (false, L::Share2) => [
            [include_str!("../assets/command-icons/bar-06-0-0.svg"), include_str!("../assets/command-icons/bar-06-0-1.svg"), include_str!("../assets/command-icons/bar-06-0-0.svg"), include_str!("../assets/command-icons/bar-06-0-3.svg"), include_str!("../assets/command-icons/bar-06-0-4.svg")],
            [include_str!("../assets/command-icons/bar-06-1-0.svg"), include_str!("../assets/command-icons/bar-06-1-1.svg"), include_str!("../assets/command-icons/bar-06-1-0.svg"), include_str!("../assets/command-icons/bar-06-1-3.svg"), include_str!("../assets/command-icons/bar-06-1-4.svg")],
            [include_str!("../assets/command-icons/bar-06-2-0.svg"), include_str!("../assets/command-icons/bar-06-2-1.svg"), include_str!("../assets/command-icons/bar-06-2-0.svg"), include_str!("../assets/command-icons/bar-06-2-3.svg"), include_str!("../assets/command-icons/bar-06-2-4.svg")],
            [include_str!("../assets/command-icons/bar-06-3-0.svg"), include_str!("../assets/command-icons/bar-06-3-1.svg"), include_str!("../assets/command-icons/bar-06-3-0.svg"), include_str!("../assets/command-icons/bar-06-3-3.svg"), include_str!("../assets/command-icons/bar-06-3-4.svg")],
        ],
        (false, L::Trash) => [
            [include_str!("../assets/command-icons/bar-07-0-0.svg"), include_str!("../assets/command-icons/bar-07-0-1.svg"), include_str!("../assets/command-icons/bar-07-0-0.svg"), include_str!("../assets/command-icons/bar-07-0-3.svg"), include_str!("../assets/command-icons/bar-07-0-4.svg")],
            [include_str!("../assets/command-icons/bar-07-1-0.svg"), include_str!("../assets/command-icons/bar-07-1-1.svg"), include_str!("../assets/command-icons/bar-07-1-0.svg"), include_str!("../assets/command-icons/bar-07-1-3.svg"), include_str!("../assets/command-icons/bar-07-1-4.svg")],
            [include_str!("../assets/command-icons/bar-07-2-0.svg"), include_str!("../assets/command-icons/bar-07-2-1.svg"), include_str!("../assets/command-icons/bar-07-2-0.svg"), include_str!("../assets/command-icons/bar-07-2-3.svg"), include_str!("../assets/command-icons/bar-07-2-4.svg")],
            [include_str!("../assets/command-icons/bar-07-3-0.svg"), include_str!("../assets/command-icons/bar-07-3-1.svg"), include_str!("../assets/command-icons/bar-07-3-0.svg"), include_str!("../assets/command-icons/bar-07-3-3.svg"), include_str!("../assets/command-icons/bar-07-3-4.svg")],
        ],
        (false, L::ArrowUpDown) => [
            [include_str!("../assets/command-icons/bar-08-0-0.svg"), include_str!("../assets/command-icons/bar-08-0-1.svg"), include_str!("../assets/command-icons/bar-08-0-2.svg"), include_str!("../assets/command-icons/bar-08-0-3.svg"), include_str!("../assets/command-icons/bar-08-0-4.svg")],
            [include_str!("../assets/command-icons/bar-08-1-0.svg"), include_str!("../assets/command-icons/bar-08-1-1.svg"), include_str!("../assets/command-icons/bar-08-1-2.svg"), include_str!("../assets/command-icons/bar-08-1-3.svg"), include_str!("../assets/command-icons/bar-08-1-4.svg")],
            [include_str!("../assets/command-icons/bar-08-2-0.svg"), include_str!("../assets/command-icons/bar-08-2-1.svg"), include_str!("../assets/command-icons/bar-08-2-2.svg"), include_str!("../assets/command-icons/bar-08-2-3.svg"), include_str!("../assets/command-icons/bar-08-2-4.svg")],
            [include_str!("../assets/command-icons/bar-08-3-0.svg"), include_str!("../assets/command-icons/bar-08-3-1.svg"), include_str!("../assets/command-icons/bar-08-3-2.svg"), include_str!("../assets/command-icons/bar-08-3-3.svg"), include_str!("../assets/command-icons/bar-08-3-4.svg")],
        ],
        (false, L::LayoutGrid) => [
            [include_str!("../assets/command-icons/bar-09-0-0.svg"), include_str!("../assets/command-icons/bar-09-0-1.svg"), include_str!("../assets/command-icons/bar-09-0-2.svg"), include_str!("../assets/command-icons/bar-09-0-3.svg"), include_str!("../assets/command-icons/bar-09-0-4.svg")],
            [include_str!("../assets/command-icons/bar-09-1-0.svg"), include_str!("../assets/command-icons/bar-09-1-1.svg"), include_str!("../assets/command-icons/bar-09-1-2.svg"), include_str!("../assets/command-icons/bar-09-1-3.svg"), include_str!("../assets/command-icons/bar-09-1-4.svg")],
            [include_str!("../assets/command-icons/bar-09-2-0.svg"), include_str!("../assets/command-icons/bar-09-2-1.svg"), include_str!("../assets/command-icons/bar-09-2-2.svg"), include_str!("../assets/command-icons/bar-09-2-3.svg"), include_str!("../assets/command-icons/bar-09-2-4.svg")],
            [include_str!("../assets/command-icons/bar-09-3-0.svg"), include_str!("../assets/command-icons/bar-09-3-1.svg"), include_str!("../assets/command-icons/bar-09-3-2.svg"), include_str!("../assets/command-icons/bar-09-3-3.svg"), include_str!("../assets/command-icons/bar-09-3-4.svg")],
        ],
        (false, L::Ellipsis) => [
            [include_str!("../assets/command-icons/bar-10-0-0.svg"), include_str!("../assets/command-icons/bar-10-0-1.svg"), include_str!("../assets/command-icons/bar-10-0-2.svg"), include_str!("../assets/command-icons/bar-10-0-3.svg"), include_str!("../assets/command-icons/bar-10-0-4.svg")],
            [include_str!("../assets/command-icons/bar-10-1-0.svg"), include_str!("../assets/command-icons/bar-10-1-1.svg"), include_str!("../assets/command-icons/bar-10-1-2.svg"), include_str!("../assets/command-icons/bar-10-1-3.svg"), include_str!("../assets/command-icons/bar-10-1-4.svg")],
            [include_str!("../assets/command-icons/bar-10-2-0.svg"), include_str!("../assets/command-icons/bar-10-2-1.svg"), include_str!("../assets/command-icons/bar-10-2-2.svg"), include_str!("../assets/command-icons/bar-10-2-3.svg"), include_str!("../assets/command-icons/bar-10-2-4.svg")],
            [include_str!("../assets/command-icons/bar-10-3-0.svg"), include_str!("../assets/command-icons/bar-10-3-1.svg"), include_str!("../assets/command-icons/bar-10-3-2.svg"), include_str!("../assets/command-icons/bar-10-3-3.svg"), include_str!("../assets/command-icons/bar-10-3-4.svg")],
        ],
        (false, L::Info) => [
            [include_str!("../assets/command-icons/bar-11-0-0.svg"), include_str!("../assets/command-icons/bar-11-0-1.svg"), include_str!("../assets/command-icons/bar-11-0-2.svg"), include_str!("../assets/command-icons/bar-11-0-3.svg"), include_str!("../assets/command-icons/bar-11-0-4.svg")],
            [include_str!("../assets/command-icons/bar-11-1-0.svg"), include_str!("../assets/command-icons/bar-11-1-1.svg"), include_str!("../assets/command-icons/bar-11-1-2.svg"), include_str!("../assets/command-icons/bar-11-1-3.svg"), include_str!("../assets/command-icons/bar-11-1-4.svg")],
            [include_str!("../assets/command-icons/bar-11-2-0.svg"), include_str!("../assets/command-icons/bar-11-2-1.svg"), include_str!("../assets/command-icons/bar-11-2-2.svg"), include_str!("../assets/command-icons/bar-11-2-3.svg"), include_str!("../assets/command-icons/bar-11-2-4.svg")],
            [include_str!("../assets/command-icons/bar-11-3-0.svg"), include_str!("../assets/command-icons/bar-11-3-1.svg"), include_str!("../assets/command-icons/bar-11-3-2.svg"), include_str!("../assets/command-icons/bar-11-3-3.svg"), include_str!("../assets/command-icons/bar-11-3-4.svg")],
        ],
        (false, L::ChevronDown) => [
            [include_str!("../assets/command-icons/bar-12-0-0.svg"), include_str!("../assets/command-icons/bar-12-0-1.svg"), include_str!("../assets/command-icons/bar-12-0-0.svg"), include_str!("../assets/command-icons/bar-12-0-3.svg"), include_str!("../assets/command-icons/bar-12-0-4.svg")],
            [include_str!("../assets/command-icons/bar-12-1-0.svg"), include_str!("../assets/command-icons/bar-12-1-1.svg"), include_str!("../assets/command-icons/bar-12-1-0.svg"), include_str!("../assets/command-icons/bar-12-1-3.svg"), include_str!("../assets/command-icons/bar-12-1-4.svg")],
            [include_str!("../assets/command-icons/bar-12-2-0.svg"), include_str!("../assets/command-icons/bar-12-2-1.svg"), include_str!("../assets/command-icons/bar-12-2-0.svg"), include_str!("../assets/command-icons/bar-12-2-3.svg"), include_str!("../assets/command-icons/bar-12-2-4.svg")],
            [include_str!("../assets/command-icons/bar-12-3-0.svg"), include_str!("../assets/command-icons/bar-12-3-1.svg"), include_str!("../assets/command-icons/bar-12-3-0.svg"), include_str!("../assets/command-icons/bar-12-3-3.svg"), include_str!("../assets/command-icons/bar-12-3-4.svg")],
        ],
        (true, L::FolderPlus) => [
            [include_str!("../assets/command-icons/menu-newfolder-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-newfolder-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-newfolder-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-newfolder-3.svg"); 5],
        ],
        (true, L::Scissors) => [
            [include_str!("../assets/command-icons/menu-windows.cut-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.cut-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.cut-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.cut-3.svg"); 5],
        ],
        (true, L::Copy) => [
            [include_str!("../assets/command-icons/menu-windows.copy-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.copy-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.copy-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.copy-3.svg"); 5],
        ],
        (true, L::ClipboardPaste) => [
            [include_str!("../assets/command-icons/menu-windows.paste-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.paste-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.paste-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.paste-3.svg"); 5],
        ],
        (true, L::TextCursorInput) => [
            [include_str!("../assets/command-icons/menu-windows.rename-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rename-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rename-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rename-3.svg"); 5],
        ],
        (true, L::Share2) => [
            [include_str!("../assets/command-icons/menu-Windows.ModernShare-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.ModernShare-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.ModernShare-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.ModernShare-3.svg"); 5],
        ],
        (true, L::Trash) => [
            [include_str!("../assets/command-icons/menu-windows.ribbondelete-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.ribbondelete-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.ribbondelete-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.ribbondelete-3.svg"); 5],
        ],
        (true, L::Info) => [
            [include_str!("../assets/command-icons/menu-windows.properties-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.properties-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.properties-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.properties-3.svg"); 5],
        ],
        (true, L::LayoutGrid) => [
            [include_str!("../assets/command-icons/menu-View-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-View-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-View-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-View-3.svg"); 5],
        ],
        (true, L::ArrowUpDown) => [
            [include_str!("../assets/command-icons/menu-SortBy-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-SortBy-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-SortBy-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-SortBy-3.svg"); 5],
        ],
        (true, L::ClipboardCopy) => [
            [include_str!("../assets/command-icons/menu-windows.copyaspath-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.copyaspath-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.copyaspath-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.copyaspath-3.svg"); 5],
        ],
        (true, L::Link) => [
            [include_str!("../assets/command-icons/menu-link-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-link-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-link-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-link-3.svg"); 5],
        ],
        (true, L::FolderInput) => [
            [include_str!("../assets/command-icons/menu-windows.compressedfile.extract-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.compressedfile.extract-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.compressedfile.extract-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.compressedfile.extract-3.svg"); 5],
        ],
        (true, L::Archive) => [
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-3.svg"); 5],
        ],
        (true, L::FileArchive) => [
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-Windows.Zip.Action-3.svg"); 5],
        ],
        (true, L::FolderOpen) => [
            [include_str!("../assets/command-icons/menu-windows.openfolder-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.openfolder-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.openfolder-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.openfolder-3.svg"); 5],
        ],
        (true, L::SquarePlus) => [
            [include_str!("../assets/command-icons/menu-windows.opennewtab-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.opennewtab-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.opennewtab-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.opennewtab-3.svg"); 5],
        ],
        (true, L::AppWindow) => [
            [include_str!("../assets/command-icons/menu-windows.opennewwindow-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.opennewwindow-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.opennewwindow-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.opennewwindow-3.svg"); 5],
        ],
        (true, L::Pin) => [
            [include_str!("../assets/command-icons/menu-windows.pintohome-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.pintohome-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.pintohome-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.pintohome-3.svg"); 5],
        ],
        (true, L::RotateCw) => [
            [include_str!("../assets/command-icons/menu-windows.rotate90-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rotate90-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rotate90-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rotate90-3.svg"); 5],
        ],
        (true, L::RotateCcw) => [
            [include_str!("../assets/command-icons/menu-windows.rotate270-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rotate270-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rotate270-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.rotate270-3.svg"); 5],
        ],
        (true, L::ListFilter) => [
            [include_str!("../assets/command-icons/menu-windows.ribbonfiltercommand-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.ribbonfiltercommand-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.ribbonfiltercommand-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.ribbonfiltercommand-3.svg"); 5],
        ],
        (true, L::Monitor) => [
            [include_str!("../assets/command-icons/menu-DisplaySettings-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-DisplaySettings-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-DisplaySettings-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-DisplaySettings-3.svg"); 5],
        ],
        (true, L::ShieldCheck) => [
            [include_str!("../assets/command-icons/menu-RunAsAdmin-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-RunAsAdmin-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-RunAsAdmin-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-RunAsAdmin-3.svg"); 5],
        ],
        (true, L::PanelRight) => [
            [include_str!("../assets/command-icons/menu-windows.previewpane-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.previewpane-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.previewpane-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.previewpane-3.svg"); 5],
        ],
        (true, L::PanelLeft) => [
            [include_str!("../assets/command-icons/menu-windows.navpane-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.navpane-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.navpane-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.navpane-3.svg"); 5],
        ],
        (true, L::Eject) => [
            [include_str!("../assets/command-icons/menu-windows.eject-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.eject-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.eject-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.eject-3.svg"); 5],
        ],
        (true, L::Undo2) => [
            [include_str!("../assets/command-icons/menu-windows.undo-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.undo-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.undo-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.undo-3.svg"); 5],
        ],
        (true, L::Redo2) => [
            [include_str!("../assets/command-icons/menu-windows.redo-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.redo-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.redo-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.redo-3.svg"); 5],
        ],
        (true, L::RefreshCw) => [
            [include_str!("../assets/command-icons/menu-windows.refresh-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.refresh-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.refresh-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.refresh-3.svg"); 5],
        ],
        (true, L::X) => [
            [include_str!("../assets/command-icons/menu-windows.close-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.close-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.close-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.close-3.svg"); 5],
        ],
        (true, L::List) => [
            [include_str!("../assets/command-icons/menu-windows.iconsize.list-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.iconsize.list-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.iconsize.list-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.iconsize.list-3.svg"); 5],
        ],
        (true, L::Eye) => [
            [include_str!("../assets/command-icons/menu-windows.showhiddenfiles-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.showhiddenfiles-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.showhiddenfiles-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.showhiddenfiles-3.svg"); 5],
        ],
        (true, L::LayoutList) => [
            [include_str!("../assets/command-icons/menu-windows.iconsize.content-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.iconsize.content-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.iconsize.content-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.iconsize.content-3.svg"); 5],
        ],
        (true, L::SquareCheck) => [
            [include_str!("../assets/command-icons/menu-windows.selectall-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.selectall-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.selectall-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.selectall-3.svg"); 5],
        ],
        (true, L::CopyCheck) => [
            [include_str!("../assets/command-icons/menu-windows.selectall-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.selectall-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.selectall-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.selectall-3.svg"); 5],
        ],
        (true, L::Folder) => [
            [include_str!("../assets/command-icons/menu-windows.openfolder-0.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.openfolder-1.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.openfolder-2.svg"); 5],
            [include_str!("../assets/command-icons/menu-windows.openfolder-3.svg"); 5],
        ],
        _ => return None,
    };
    Some(variants[theme][state])
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_supplied_icon_renders_visible_pixels() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/command-icons");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("svg") { continue; }
            let svg = std::fs::read_to_string(&path).unwrap();
            let image = rf_mac::thumbs::render_svg_to_bgra(&svg, 48)
                .unwrap_or_else(|| panic!("invalid icon: {}", path.display()));
            assert!(image.data.chunks_exact(4).any(|pixel| pixel[3] != 0), "blank icon: {}", path.display());
        }
    }
}
