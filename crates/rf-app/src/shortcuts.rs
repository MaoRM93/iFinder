//! The shortcut text shown beside menu rows, in the command palette and in tooltips.

/// Expand localized shortcut hints once, when loading each translation table.
pub(crate) fn localized(id: u32, text: String) -> &'static str {
    let keys = match id {
        0x4128b274 | 0xece6b9c5 => "⌘I",
        0x1118faae | 0x111d0c58 => "⇧⌘N",
        0x418f73a0 | 0x2db765e2 => "⌘V",
        0x4b735b94 => "⌥⌘C",
        0xb64e19d4 | 0xe4c346b8 | 0x00e6022a => "⌥⌘P",
        0x0d6d61fe | 0xb42de89c => "⌘T",
        0x0da9cb25 => "⌘W",
        0xf3007ad4 => "⇧⌘T",
        0x39193ccb => "⌘[",
        0x25717758 => "⌘]",
        0xdc4d8d01 => "⌘↑",
        0x7b53557c => "⇧⌘.",
        0xa0e1944a => "⌘2",
        0xc87c42e5 => "⌘1",
        0x181a8848 => "⌘3",
        0xaef0f44e => "⌥⌘D",
        0xc569998c | 0x416fcfcb => "⇧⌘S",
        0x3120359f => "⌘X",
        0x181419ba => "⌘C",
        0xfa709f5a => "⇧⌘P",
        0xf282591a => "⌘F",
        0xe699c8e6 => "⌘↩",
        0x2e8dc7af | 0x093a3e6a => "⌘Z",
        0x8f96afe7 => "⌥L",
        0x7d969391 => "⌥Z",
        0xdfb11c63 => "⇧⌘`",
        0x59761217 => "⌘L",
        _ => return Box::leak(text.into_boxed_str()),
    };
    Box::leak(text.replace("{shortcut}", keys).into_boxed_str())
}

/// `text` with its shortcut words in this platform's form.
pub fn hint(text: &str) -> String {
    mac(text)
}

fn mac(text: &str) -> String {
    let mut s = text.to_string();
    // Keys whose macOS binding differs from the Explorer one (or which macOS itself owns).
    for (from, to) in [
        ("Alt+Enter", "⌘I"),
        ("F2", "↩"),
        ("Shift+Del", "⇧⌦"),
        ("Ctrl+Shift+D", "⌥⌘D"),
        ("Ctrl+Shift+C", "⌥⌘C"),
        ("Ctrl+Alt+C", "⇧⌘C"),
        ("Alt+Home", "⇧⌘H"),
        // Ctrl+Tab stays Control: Command+Tab belongs to the app switcher.
        ("Ctrl+Shift+Tab", "⌃⇧⇥"),
        ("Ctrl+Tab", "⌃⇥"),
        ("Ctrl+Space", "⌃Space"),
        // Hidden items are Command+Shift+Period on macOS (Command+H hides the app).
        ("Ctrl+H", "⇧⌘."),
        // Views are Command+1…5 (Command+Shift+3/4 are system screenshots).
        ("Ctrl+Shift+1", "⌘2"),
        ("Ctrl+Shift+2", "⌘1"),
        ("Ctrl+Shift+3", "⌘3"),
        ("Ctrl+Shift+4", "⌘4"),
        ("Ctrl+Shift+5", "⌘5"),
    ] {
        s = s.replace(from, to);
    }
    // Everything else follows the Command/Option bindings installed alongside the Ctrl ones.
    s = s.replace("Ctrl+", "⌘").replace("Cmd+", "⌘").replace("Alt+", "⌥").replace("Option+", "⌥").replace("Shift+", "⇧");
    s = s.replace("(Del)", "(⌘⌫)");
    if s == "Del" { "⌘⌫".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::mac;

    #[test]
    fn menu_hints_take_the_mac_keys() {
        assert_eq!(mac("Ctrl+N"), "⌘N");
        assert_eq!(mac("Ctrl+Shift+N"), "⌘⇧N");
        assert_eq!(mac("Shift+Del"), "⇧⌦");
        assert_eq!(mac("Alt+Enter"), "⌘I");
        assert_eq!(mac("F2"), "↩");
        assert_eq!(mac("Del"), "⌘⌫");
        assert_eq!(mac("Delete  (Del)"), "Delete  (⌘⌫)");
        assert_eq!(mac("Cmd+Alt+V"), "⌘⌥V");
        assert_eq!(mac("Ctrl+Shift+1"), "⌘2");
        assert_eq!(mac("Ctrl+Shift+2"), "⌘1");
    }

    #[test]
    fn the_keys_macos_owns_keep_their_real_bindings() {
        assert_eq!(mac("Ctrl+Tab"), "⌃⇥");
        assert_eq!(mac("Ctrl+H"), "⇧⌘.");
        assert_eq!(mac("Ctrl+Shift+3"), "⌘3");
        assert_eq!(mac("Gizli öğeleri göster/gizle  (Ctrl+H)"), "Gizli öğeleri göster/gizle  (⇧⌘.)");
    }
}
