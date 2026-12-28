//! Installed looks (`.rsblook`): the marker line `rsb install` appends to
//! every file it writes, and the manifest's view of one widget.
//!
//! The marker says whose a file is, the manifest what it may do. A marked
//! `.luau` file gets only what was approved in `<config>\installed.json`, and
//! nothing when no look lists it. Deleting the marker line makes a file the
//! user's own, whatever the manifest says: it is then trusted like a
//! hand-made widget, and Update and Remove leave it alone. A look's own files
//! may not hold a marker line, so only `install` ever writes one.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::config::is_user_preset_name;
use crate::contract::FileHash;
use crate::look;

/// The manifest's file name, at the root of the config folder.
pub const MANIFEST_FILE: &str = "installed.json";

/// The manifest format this build writes and reads.
pub const MANIFEST_VERSION: u32 = 1;

/// The marker line of an installed `.luau` file. It says what deleting it
/// does, so a README cannot pass deleting it off as a fix.
pub const MARKER: &str = "-- rsblook: installed by Astur Settings. Deleting this line gives this file everything it asks for, like your own widgets.";

const MARKER_TOML: &str = "# rsblook: installed by Astur Settings.";
const MARKER_CSS: &str = "/* rsblook: installed by Astur Settings. */";
const MARKER_SVG: &str = "<!-- rsblook: installed by Astur Settings. -->";

/// How each file type's marker line starts. A look whose files hold a line
/// starting with any of these is refused.
pub const MARKER_PREFIXES: [&str; 4] = ["-- rsblook:", "# rsblook:", "/* rsblook:", "<!-- rsblook:"];

/// The manifest's view of one installed file. One look only: no file is
/// shared between looks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledWidget {
    /// The look's id; empty for a marked file no look lists.
    pub look: String,
    /// Ids of the items the user approved (`Permissions::approved_only`).
    pub approved: BTreeSet<String>,
    /// Those of them approved only because developer mode was on.
    pub developer: BTreeSet<String>,
}

/// A `.luau` marker on any line: the file's run-time trust comes from the
/// manifest.
pub fn is_marked(src: &str) -> bool {
    src.lines().any(|l| l.starts_with(MARKER_PREFIXES[0]))
}

/// Any file type's marker on any line: the file is install's, not the
/// user's (conflicts, Update, Remove).
pub fn has_marker(src: &str) -> bool {
    src.lines().any(|l| MARKER_PREFIXES.iter().any(|p| l.starts_with(p)))
}

/// `bytes` with the marker line for `rel`'s file type appended (`.toml`,
/// `.css`, `.svg`; anything else gets the `.luau` line). Appending keeps
/// every line number the same.
pub fn mark(rel: &str, bytes: &[u8]) -> Vec<u8> {
    let ext = rel.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let line = match ext.as_str() {
        "toml" => MARKER_TOML,
        "css" => MARKER_CSS,
        "svg" => MARKER_SVG,
        _ => MARKER,
    };
    let mut out = bytes.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(line.as_bytes());
    out.push(b'\n');
    out
}

/// `<config>\installed.json`: every installed look, the files it wrote and
/// what the user approved for each of its widgets. Keys are lower case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub looks: BTreeMap<String, LookEntry>,
}

impl Default for Manifest {
    fn default() -> Manifest {
        Manifest { version: MANIFEST_VERSION, looks: BTreeMap::new() }
    }
}

/// One installed look.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LookEntry {
    pub title: String,
    pub author: String,
    /// The `.rsblook` file's own hash (`sha256:<64 hex digits>`), empty after an
    /// update that failed halfway.
    pub hash: String,
    /// `/` paths relative to the config folder, with the hash of the bytes
    /// as written (marker included).
    pub files: BTreeMap<String, FileHash>,
    /// By widget ref (`page011/nowplaying`).
    #[serde(default)]
    pub widgets: BTreeMap<String, WidgetEntry>,
}

/// What the user approved for one widget, by item id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WidgetEntry {
    pub approved: BTreeSet<String>,
    /// Those of them approved only because developer mode was on.
    #[serde(default)]
    pub developer: BTreeSet<String>,
}

/// Reads `installed.json`. A file that does not parse, or one a newer RSB
/// wrote, is an error that says what to do: the caller fails closed.
pub fn load(text: &str) -> Result<Manifest, String> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let damaged =
        |e: serde_json::Error| format!("installed.json is damaged ({e}). Delete it, then install your looks again.");
    let text = text.trim_start_matches('\u{feff}');
    // The version first: a newer file may have another shape, and deleting it would lose every approval.
    if serde_json::from_str::<Version>(text).map_err(damaged)?.version > MANIFEST_VERSION {
        return Err("installed.json is from a newer RSB. Update RSB.".into());
    }
    serde_json::from_str(text).map_err(damaged)
}

fn key(rel: &str) -> String {
    rel.replace('\\', "/").to_lowercase()
}

impl Manifest {
    /// The installed view of `rel`: the one look that lists it, with its
    /// widget's approvals (none for a file that is not a listed widget).
    /// None when no look lists it, or when two do (only a hand-edited
    /// manifest can).
    pub fn widget(&self, rel: &str) -> Option<InstalledWidget> {
        let rel = key(rel);
        let mut owners = self.looks.iter().filter(|(_, l)| l.files.contains_key(&rel));
        let (id, look) = owners.next()?;
        if owners.next().is_some() {
            return None;
        }
        let name = rel.strip_prefix("widgets/").and_then(|r| r.strip_suffix(".luau"));
        let entry = name.and_then(|r| look.widgets.get(r)).cloned().unwrap_or_default();
        Some(InstalledWidget { look: id.clone(), approved: entry.approved, developer: entry.developer })
    }

    /// The id of a look that lists `rel`.
    pub fn owner(&self, rel: &str) -> Option<&str> {
        let rel = key(rel);
        self.looks.iter().find(|(_, l)| l.files.contains_key(&rel)).map(|(id, _)| id.as_str())
    }

    /// Whether `presets\<id>.toml` is an installed look's.
    pub fn lists_preset(&self, id: &str) -> bool {
        self.owner(&format!("presets/{id}.toml")).is_some()
    }
}

/// Whether removing look `id` by `author` may delete `rel`: only
/// `presets/<id>.toml|.css` and `widgets/<author lower>/<name>.luau|.svg`
/// under the look's name rules. Any other path in an entry comes from a
/// tampered manifest and is left alone.
pub fn deletable(id: &str, author: &str, rel: &str) -> bool {
    if is_user_preset_name(id) && (rel == format!("presets/{id}.toml") || rel == format!("presets/{id}.css")) {
        return true;
    }
    look::author_problem(author).is_none()
        && matches!(look::widget_name(rel, &author.to_ascii_lowercase()), Ok(Some(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(rel: &str, src: &str) -> String {
        String::from_utf8(mark(rel, src.as_bytes())).unwrap()
    }

    #[test]
    fn marker_is_found_on_any_line() {
        assert!(is_marked(&format!("{MARKER}\nreturn 1\n")));
        assert!(is_marked(&format!("local a = 1\r\n{MARKER}\r\nreturn a")));
        assert!(is_marked(&text("widgets/a/b.luau", "return 1")));
        assert!(!is_marked("return 1\n"));
        // Only at the start of a line.
        assert!(!is_marked("local s = '-- rsblook: no'\n"));
        assert!(!is_marked(" -- rsblook: indented\n"));
    }

    #[test]
    fn mark_keeps_line_numbers_and_ends_with_a_newline() {
        for src in ["a\nb", "a\nb\n", "a\r\nb\r\n"] {
            let out = text("widgets/a/b.luau", src);
            assert!(out.ends_with('\n'));
            let lines: Vec<&str> = out.lines().collect();
            let before: Vec<&str> = src.lines().collect();
            assert_eq!(lines[..before.len()], before[..], "{src:?}");
            assert_eq!(lines[before.len()..], [MARKER]);
        }
    }

    #[test]
    fn mark_uses_each_files_comment_form() {
        assert!(text("widgets/a/b.luau", "").ends_with(&format!("{MARKER}\n")));
        assert!(text("presets/a-b.toml", "x = 1\n").ends_with("x = 1\n# rsblook: installed by Astur Settings.\n"));
        assert!(text("presets/a-b.css", "a{}\n").ends_with("a{}\n/* rsblook: installed by Astur Settings. */\n"));
        assert!(
            text("widgets/a/b.SVG", "<svg/>").ends_with("<svg/>\n<!-- rsblook: installed by Astur Settings. -->\n")
        );
    }

    #[test]
    fn has_marker_knows_every_prefix_but_is_marked_only_luau() {
        for rel in ["widgets/a/b.luau", "presets/a-b.toml", "presets/a-b.css", "widgets/a/b.svg"] {
            let out = text(rel, "body\n");
            assert!(has_marker(&out), "{rel}");
            assert_eq!(is_marked(&out), rel.ends_with(".luau"), "{rel}");
        }
        for p in MARKER_PREFIXES {
            assert!(has_marker(&format!("x\n{p} anything\nmore\n")), "{p}");
        }
        assert!(!has_marker("x\n# rsblook without the colon\n"));
    }

    fn manifest_with(looks: &[(&str, &[&str])]) -> Manifest {
        let mut m = Manifest::default();
        for (id, files) in looks {
            let entry = LookEntry {
                title: id.to_string(),
                author: "Page011".into(),
                files: files.iter().map(|f| (f.to_string(), FileHash::of(f.as_bytes()))).collect(),
                widgets: [("page011/np".to_string(), WidgetEntry { approved: approved(), ..WidgetEntry::default() })]
                    .into(),
                ..LookEntry::default()
            };
            m.looks.insert(id.to_string(), entry);
        }
        m
    }

    fn approved() -> BTreeSet<String> {
        ["read:media", r#"exec:["tasklist","/fo","csv"]"#].map(String::from).into()
    }

    #[test]
    fn manifest_round_trips_approvals() {
        let m = manifest_with(&[("page011-a", &["widgets/page011/np.luau"])]);
        let m = load(&serde_json::to_string(&m).unwrap()).unwrap();
        let w = m.widget("widgets/page011/np.luau").unwrap();
        assert_eq!((w.look.as_str(), w.approved), ("page011-a", approved()));
        assert_eq!(load("\u{feff}{\"version\":1,\"looks\":{}}").unwrap(), Manifest::default());
    }

    #[test]
    fn only_a_damaged_manifest_is_one_to_delete() {
        for newer in [r#"{"version":2,"looks":{}}"#, r#"{"version":2,"looks":["another shape"]}"#] {
            assert_eq!(load(newer).unwrap_err(), "installed.json is from a newer RSB. Update RSB.");
        }
        for damaged in ["{", r#"{"looks":{}}"#, r#"{"version":1,"looks":[]}"#] {
            let e = load(damaged).unwrap_err();
            assert!(e.starts_with("installed.json is damaged (") && e.contains("Delete it"), "{e}");
        }
    }

    #[test]
    fn manifest_lookup_ignores_case() {
        let m = manifest_with(&[("page011-a", &["widgets/page011/np.luau", "presets/page011-a.toml"])]);
        for rel in ["Widgets/Page011/NP.luau", "widgets\\page011\\np.LUAU", "widgets/page011/np.luau"] {
            let w = m.widget(rel).unwrap_or_else(|| panic!("{rel}"));
            assert_eq!(w.approved, approved(), "{rel}");
            assert_eq!(m.owner(rel), Some("page011-a"));
        }
        assert!(m.lists_preset("page011-a") && !m.lists_preset("page011-b"));
        // A listed file that is not a widget is the look's, with nothing approved.
        let preset = m.widget("Presets/Page011-A.toml").unwrap();
        assert_eq!((preset.look.as_str(), preset.approved), ("page011-a", BTreeSet::new()));
        assert_eq!(m.widget("widgets/page011/other.luau"), None);
    }

    #[test]
    fn manifest_lookup_counts_a_file_two_looks_list_as_none() {
        let both = "widgets/page011/np.luau";
        let m = manifest_with(&[("page011-a", &[both]), ("page011-b", &[both])]);
        assert_eq!(m.widget(both), None);
        assert!(m.owner(both).is_some(), "still somebody's: installing over it conflicts");
    }

    #[test]
    fn deletable_takes_only_the_looks_own_paths() {
        for rel in [
            "presets/page011-studio.toml",
            "presets/page011-studio.css",
            "widgets/page011/np.luau",
            "widgets/page011/np_2.svg",
        ] {
            assert!(deletable("page011-studio", "Page011", rel), "{rel}");
        }
        for rel in [
            "bar.toml",
            "style.css",
            "presets/page011-other.toml",
            "presets/page011-studio.luau",
            "widgets/np.luau",
            "widgets/other/np.luau",
            "widgets/page011/sub/np.luau",
            "widgets/page011/../../bar.luau",
            "widgets/page011/init.luau",
            "widgets/page011/lib.luau",
            "widgets/page011/con.luau",
            "widgets/page011/np.txt",
            "widgets/page011/np.luau.bak",
            "widgets/page011/NP.luau",
        ] {
            assert!(!deletable("page011-studio", "Page011", rel), "{rel}");
        }
        assert!(!deletable("default", "x", "presets/default.toml"), "never a built-in preset");
        assert!(!deletable("a-b", "..", "widgets/../bar.luau"));
        assert!(!deletable("lib-a", "lib", "widgets/lib/a.luau"));
    }
}
