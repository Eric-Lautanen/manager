// Copied from Eric-Lautanen/editor at commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae.
// Manager-specific fixes are recorded in docs/EDITOR_FINDINGS.md.
//! Every key binding the app has, in one place.
//!
//! Three things read this table and nothing keeps its own copy: the F1 overlay
//! ([`super::help`]) paints it, the README's shortcut table is pasted from
//! [`markdown_table`] (a test in this file refuses a stale paste), and
//! `every_probed_chord_changes_something` fires each chord at a real [`App`]
//! to prove the dispatcher in `app::on_key` still does what the row claims.
//!
//! So a binding that works but is missing here is undocumented, and a row
//! whose chord stops working fails `cargo test` instead of quietly lying.
//!
//! The probe test lives in `app::tests` rather than here: it reads the live
//! window state (`zoom`, `help_open`, the find bar), which is private to
//! `app`.

use super::event::{Key, Modifiers};

const NONE: Modifiers = Modifiers {
    ctrl: false,
    alt: false,
    shift: false,
};
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    alt: false,
    shift: false,
};

/// One row of the legend: a chord (or a gesture, written as prose) and what it
/// does.
pub struct Binding {
    /// What the user presses. Gestures that are not keys ("drag & drop",
    /// "click a link") are prose here and carry no probe.
    pub keys: &'static str,
    /// What it does, one line, lowercase like the rest of the legend.
    pub what: &'static str,
    /// The key event a test fires to exercise this row, when a fresh window
    /// can exercise it. `None` for gestures, and for chords that need context
    /// to do anything — a selection, a clipboard, an undo history, a dirty
    /// buffer, or a file dialog — since a probe there could only prove the
    /// no-op path.
    ///
    /// Read by the test suite and nothing else, but it lives here on purpose:
    /// a probe kept next to the row it exercises is a probe that gets updated
    /// when the row is, and a probe in a separate test file is one that
    /// quietly stops matching.
    ///
    /// `cfg(test)`, not a dead-code allow: the field genuinely does not exist
    /// in a shipped build, where the table is documentation and the F1 legend
    /// and nothing dispatches from it. The constructor keeps the third
    /// argument in both builds so the rows read the same either way.
    #[cfg(test)]
    pub probe: Option<(Key, Modifiers)>,
}

impl Binding {
    const fn key(keys: &'static str, what: &'static str, probe: Option<(Key, Modifiers)>) -> Self {
        // The probe is dropped at compile time in a release build (`cfg(test)`
        // above); naming it keeps the parameter used rather than silently
        // accepted, and keeps one constructor for both shapes.
        #[cfg(not(test))]
        let _ = probe;
        Binding {
            keys,
            what,
            #[cfg(test)]
            probe,
        }
    }

    /// A gesture or a context-dependent chord: documented, not probed.
    const fn prose(keys: &'static str, what: &'static str) -> Self {
        Binding::key(keys, what, None)
    }
}

const fn ctrl(c: char) -> Option<(Key, Modifiers)> {
    Some((Key::Char(c), CTRL))
}

const fn plain(key: Key) -> Option<(Key, Modifiers)> {
    Some((key, NONE))
}

pub struct Section {
    pub title: &'static str,
    pub items: &'static [Binding],
}

/// Sections in paint order. The overlay numbers its rows by position in this
/// array, so reordering is free but inserting a section is what the help
/// layout tests count.
pub const SECTIONS: &[Section] = &[
    Section {
        title: "Processes",
        items: &[
            Binding::key("/", "focus the filter box", plain(Key::Char('/'))),
            Binding::prose("arrows", "move the selection"),
            Binding::key("Space", "pause / resume updates", plain(Key::Char(' '))),
            Binding::prose("hold Ctrl", "freeze updates while aiming at a row"),
            Binding::key("Enter / i", "toggle the detail pane", plain(Key::Enter)),
            Binding::key("w", "why is this running?", plain(Key::Char('w'))),
            Binding::key("s", "suspend / resume", plain(Key::Char('s'))),
            Binding::key("p", "lower / restore priority", plain(Key::Char('p'))),
            Binding::prose("Delete", "end task (confirmation required)"),
            Binding::prose("Shift+Delete", "force kill (confirmation required)"),
            Binding::prose(
                "click a column header",
                "sort by that column (click again to reverse)",
            ),
            Binding::key(
                "] / [",
                "next / previous sort column",
                plain(Key::Char(']')),
            ),
            Binding::key("r", "reverse the current sort", plain(Key::Char('r'))),
            Binding::key("t", "cycle flat / tree / apps view", plain(Key::Char('t'))),
        ],
    },
    Section {
        title: "Views",
        items: &[
            Binding::prose(
                "Ctrl+1..7",
                "processes / performance / connections / users / startup / services / alerts",
            ),
            Binding::key("Ctrl+T", "cycle light / medium / dark theme", ctrl('t')),
            Binding::prose("wheel", "scroll the process list"),
        ],
    },
    Section {
        title: "App",
        items: &[
            Binding::prose("Ctrl+K / Ctrl+P", "command palette"),
            Binding::prose("Ctrl+G", "go to PID or listening port"),
            Binding::key("F1", "this help", plain(Key::F(1))),
            Binding::prose("F2", "about: source, capabilities, sampler cost"),
            Binding::key("F5", "refresh now", plain(Key::F(5))),
            Binding::prose("Esc", "close an overlay"),
            Binding::key("Ctrl+Q", "quit", ctrl('q')),
        ],
    },
];

/// Actions that `keys.cfg` may bind. Keeping the list here makes a typo a load error rather
/// than a silent no-op.
pub const ACTIONS: &[&str] = &[
    "theme",
    "palette",
    "help",
    "quit",
    "pause",
    "next_sort",
    "view_flat",
    "view_tree",
    "view_apps",
    "refresh",
];

/// Parse `keys.cfg`: `action = key` lines. A key bound twice is a conflict and fails to load.
pub fn parse_keys_cfg(
    text: &str,
) -> std::result::Result<std::collections::BTreeMap<String, String>, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut used = std::collections::BTreeMap::new();
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((action, key)) = line.split_once('=') else {
            return Err(format!(
                "keys.cfg line {}: expected action = key",
                line_no + 1
            ));
        };
        let (action, key) = (action.trim(), key.trim());
        if !ACTIONS.contains(&action) {
            return Err(format!(
                "keys.cfg line {}: unknown action '{action}'",
                line_no + 1
            ));
        }
        if let Some(previous) = used.insert(key.to_owned(), action.to_owned()) {
            return Err(format!(
                "keys.cfg line {}: '{key}' is bound to both '{previous}' and '{action}'",
                line_no + 1
            ));
        }
        out.insert(action.to_owned(), key.to_owned());
    }
    Ok(out)
}

/// Marker lines around the generated table in `README.md`.
#[cfg(test)]
pub const README_START: &str = "<!-- keymap:start -->";
#[cfg(test)]
pub const README_END: &str = "<!-- keymap:end -->";

/// The README table, as the text that sits between the markers above.
#[cfg(test)]
pub fn markdown_table() -> String {
    let mut out = String::from("| Keys | Action |\n|---|---|\n");
    for section in SECTIONS {
        for item in section.items {
            out.push_str(&format!("| `{}` | {} |\n", item.keys, item.what));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_cfg_parses_and_rejects_conflicts() {
        let cfg = parse_keys_cfg("# bindings\ntheme = Ctrl+T\npalette = Ctrl+K\n").unwrap();
        assert_eq!(cfg["theme"], "Ctrl+T");
        assert!(parse_keys_cfg("theme = Ctrl+T\nhelp = Ctrl+T\n").is_err());
        assert!(parse_keys_cfg("bogus = X\n").is_err());
        assert!(parse_keys_cfg("no equals sign\n").is_err());
    }

    /// The keymap doc table is a paste of [`markdown_table`], between the markers.
    #[test]
    fn keymap_doc_table_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/KEYMAP.md");
        let doc = std::fs::read_to_string(&path).expect("docs/KEYMAP.md");
        let start = doc
            .find(README_START)
            .expect("KEYMAP doc lacks the keymap start marker");
        let rest = &doc[start + README_START.len()..];
        let end = rest
            .find(README_END)
            .expect("KEYMAP doc lacks the keymap end marker");
        // A Windows checkout is CRLF; the table is generated with bare
        // newlines, and that difference is not drift.
        let pasted = rest[..end].replace("\r\n", "\n");
        let pasted = pasted.trim_matches('\n');
        assert_eq!(
            pasted,
            markdown_table().trim_matches('\n'),
            "KEYMAP doc's shortcut table is stale; it is a paste of keymap::markdown_table()"
        );
    }

    /// Same keys doing two different things is how a legend starts lying.
    #[test]
    fn no_chord_is_documented_twice() {
        let mut seen = std::collections::BTreeSet::new();
        for section in SECTIONS {
            assert!(!section.items.is_empty(), "{} is empty", section.title);
            for item in section.items {
                assert!(
                    seen.insert(item.keys),
                    "\"{}\" is documented twice",
                    item.keys
                );
            }
        }
    }

    /// A gesture cannot be fired as one key event, so it must not claim a
    /// probe: the test would fail on the no-op path and the table would get
    /// blamed for a key that is fine.
    #[test]
    fn gestures_are_not_probed() {
        for section in SECTIONS {
            for item in section.items {
                let gesture = item.keys.starts_with("click")
                    || item.keys.starts_with("drag")
                    || item.keys.starts_with("right-click")
                    || item.keys.starts_with("wheel")
                    || item.keys.starts_with("mouse")
                    || item.keys == "type";
                if gesture {
                    assert!(
                        item.probe.is_none(),
                        "\"{}\" is a gesture but claims a probe",
                        item.keys
                    );
                }
            }
        }
    }
}
