//! The config folder's files: what the first start writes, what every start
//! refreshes, `rsb types` and `rsb eject`. Nothing here ever overwrites a
//! file the user may have edited; the one exception is `types/rsb.d.luau`,
//! which belongs to this build (stale types after an upgrade would mislead
//! luau-lsp).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use rsb_core::config::BUILTIN_PRESETS;
use rsb_core::paths::{LUAURC, PRESETS_DIR, TYPES_FILE, VSCODE_SETTINGS, WIDGETS_DIR};
use rsb_script::types;

use crate::assets;

/// Writes `text` to `path` only when the file does not exist yet.
/// `Ok(true)` = written, `Ok(false)` = it was already there.
fn create_new(path: &Path, text: &str) -> std::io::Result<bool> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut f) => {
            f.write_all(text.as_bytes())?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Rewrites `types/rsb.d.luau` when it differs from this build's. Returns
/// whether it wrote.
pub fn refresh_types(dir: &Path) -> std::io::Result<bool> {
    let path = dir.join(TYPES_FILE);
    let want = types::generate();
    if fs::read_to_string(&path).is_ok_and(|have| have == want) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, want)?;
    Ok(true)
}

/// `rsb types`: the type file always, `.luaurc` and the VS Code settings
/// only when missing (people edit those).
pub fn write_types(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut wrote = Vec::new();
    if refresh_types(dir)? {
        wrote.push(TYPES_FILE.to_string());
    }
    if create_new(&dir.join(LUAURC), types::luaurc())? {
        wrote.push(LUAURC.to_string());
    }
    if create_new(&dir.join(VSCODE_SETTINGS), types::vscode_settings())? {
        wrote.push(VSCODE_SETTINGS.to_string());
    }
    Ok(wrote)
}

/// What a start did to the config folder.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Prepared {
    /// `bar.toml` and `style.css` were both missing: this is a new setup,
    /// whether or not the folder itself existed (`rsb types` and `rsb eject`
    /// make it before the first start).
    pub first_run: bool,
    pub types_written: bool,
}

/// Every start: write what is missing and never touch what is there.
/// `bar.toml` and `style.css` (the templates), an empty `widgets\`, the
/// editor files (`.luaurc`, `.vscode\settings.json`), and the type file,
/// which is refreshed when this build's differs. An `Err` is for the caller
/// to turn into "the config folder is not writable".
pub fn prepare(dir: &Path) -> Result<Prepared, String> {
    let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
    fs::create_dir_all(dir).map_err(|e| io("cannot create the config folder", e))?;
    let mut wrote_template = [false; 2];
    for (i, (name, asset)) in [("bar.toml", "config/bar.toml"), ("style.css", "config/style.css")].iter().enumerate() {
        let text = assets::file(asset).unwrap_or("");
        wrote_template[i] = create_new(&dir.join(name), text).map_err(|e| io(&format!("cannot write {name}"), e))?;
    }
    fs::create_dir_all(dir.join(WIDGETS_DIR)).map_err(|e| io("cannot create widgets", e))?;
    let types_written = match write_types(dir) {
        Ok(wrote) => wrote.iter().any(|w| w == TYPES_FILE),
        Err(e) => {
            // The bar runs without editor files; only a first setup treats this as fatal.
            if wrote_template.iter().all(|w| *w) {
                return Err(io("cannot write the type files", e));
            }
            log::warn!("the editor files could not be written: {e}");
            false
        }
    };
    Ok(Prepared { first_run: wrote_template.iter().all(|w| *w), types_written })
}

/// The result of `rsb eject`, for the CLI to print.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Ejected {
    pub copied: Vec<String>,
    /// Helper files that were already in the folder and were left alone.
    pub kept: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EjectError {
    /// Not a built-in widget name; carries the list for the message.
    Unknown(String, Vec<String>),
    /// Not a built-in preset name.
    UnknownPreset(String),
    /// `presets\custom.toml` or `custom.css` is already there.
    PresetExists,
    /// `widgets\<name>.luau` is already there.
    Exists(String),
    Io(String),
}

impl std::fmt::Display for EjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EjectError::Unknown(name, list) => {
                write!(f, "'{name}' is not a built-in widget (built-in widgets: {})", list.join(", "))
            }
            EjectError::PresetExists => write!(
                f,
                "presets\\custom.toml or custom.css is already there: edit them, or delete both to start again"
            ),
            EjectError::UnknownPreset(name) => {
                write!(f, "'{name}' is not a built-in preset (built-in presets: {})", BUILTIN_PRESETS.join(", "))
            }
            EjectError::Exists(path) => write!(f, "{path} already exists: edit it, or delete it to start again"),
            EjectError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Copies a built-in widget and the helper modules it requires into
/// `widgets\`. The name must be exactly one of the built-ins, so no path
/// can be smuggled in; nothing is overwritten.
pub fn eject(dir: &Path, widget: &str) -> Result<Ejected, EjectError> {
    let names = assets::builtin_widget_names();
    if !names.iter().any(|n| n == widget) {
        return Err(EjectError::Unknown(widget.to_string(), names));
    }
    let io = |e: std::io::Error| EjectError::Io(format!("cannot write into the widgets folder: {e}"));
    let main = format!("widgets/{widget}.luau");
    let text = assets::file(&main).unwrap_or("");
    if !create_new(&dir.join(&main), text).map_err(io)? {
        return Err(EjectError::Exists(main.replace('/', "\\")));
    }
    let mut out = Ejected { copied: vec![main], kept: Vec::new() };
    for lib in assets::lib_modules_of(widget) {
        let text = assets::file(&lib).unwrap_or("");
        if create_new(&dir.join(&lib), text).map_err(io)? {
            out.copied.push(lib);
        } else {
            out.kept.push(lib);
        }
    }
    Ok(out)
}

/// The preset `rsb eject --preset` makes: `presets\custom.toml` and `.css`.
pub const CUSTOM_PRESET: &str = "custom";

/// Copies a built-in preset into `presets\custom.toml` and `custom.css`, to
/// change everything about it; its `[about]` title becomes "Custom". The name
/// must be exactly a built-in one, and nothing is overwritten.
pub fn eject_preset(dir: &Path, preset: &str) -> Result<Ejected, EjectError> {
    let (Some(toml), Some(css), Ok(about)) =
        (assets::preset_toml(preset), assets::preset_css(preset), assets::preset_about(preset))
    else {
        return Err(EjectError::UnknownPreset(preset.to_string()));
    };
    let io = |e: std::io::Error| EjectError::Io(format!("cannot write into the presets folder: {e}"));
    let from = about.title;
    let toml = format!(
        "# Your own preset, a copy of {from}: change anything in this file and in\n\
         # custom.css, save, and the bar changes at once. {from} itself stays as shipped.\n\n{}",
        own_about(toml, &from)
    );
    let css = format!("/* Your own preset's look, a copy of {from}'s. */\n\n{css}");
    let (rel_toml, rel_css) =
        (format!("{PRESETS_DIR}/{CUSTOM_PRESET}.toml"), format!("{PRESETS_DIR}/{CUSTOM_PRESET}.css"));
    // A copy is the pair: one file left from an earlier copy would mix two presets.
    if dir.join(&rel_toml).exists() || dir.join(&rel_css).exists() {
        return Err(EjectError::PresetExists);
    }
    if !create_new(&dir.join(&rel_toml), &toml).map_err(io)? {
        return Err(EjectError::PresetExists);
    }
    let mut out = Ejected { copied: vec![rel_toml], kept: Vec::new() };
    if create_new(&dir.join(&rel_css), &css).map_err(io)? {
        out.copied.push(rel_css);
    } else {
        out.kept.push(rel_css);
    }
    Ok(out)
}

/// A preset's TOML with the title and description of its `[about]` made the copy's own.
fn own_about(toml: &str, from: &str) -> String {
    let mut in_about = false;
    let mut out = String::new();
    for line in toml.lines() {
        if line.starts_with('[') {
            in_about = line.trim() == "[about]";
        }
        let line = match line {
            l if in_about && l.starts_with("title = ") => "title = \"Custom\"".to_string(),
            l if in_about && l.starts_with("description = ") => format!("description = \"Your own copy of {from}.\""),
            l => l.to_string(),
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn the_first_run_writes_everything_and_later_runs_only_refresh_the_types() {
        let root = TempDir::new("first");
        let dir = root.path().join("cfg");
        let p = prepare(&dir).unwrap();
        assert_eq!(p, Prepared { first_run: true, types_written: true });
        for f in ["bar.toml", "style.css", "types/rsb.d.luau", ".luaurc", ".vscode/settings.json"] {
            assert!(dir.join(f).is_file(), "{f}");
        }
        assert!(dir.join("widgets").is_dir());
        fs::write(dir.join("bar.toml"), "mine").unwrap();
        fs::write(dir.join("types/rsb.d.luau"), "stale").unwrap();
        fs::write(dir.join(".luaurc"), "mine").unwrap();
        let p = prepare(&dir).unwrap();
        assert_eq!(p, Prepared { first_run: false, types_written: true });
        assert_eq!(fs::read_to_string(dir.join("bar.toml")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(dir.join(".luaurc")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(dir.join("types/rsb.d.luau")).unwrap(), types::generate());
        assert!(!prepare(&dir).unwrap().types_written, "unchanged types are not rewritten");
    }

    #[test]
    fn an_existing_empty_folder_gets_the_first_run_files() {
        let root = TempDir::new("empty");
        let p = prepare(root.path()).unwrap();
        assert_eq!(p, Prepared { first_run: true, types_written: true });
        for f in ["bar.toml", "style.css", "types/rsb.d.luau", ".luaurc", ".vscode/settings.json"] {
            assert!(root.path().join(f).is_file(), "{f}");
        }
        assert!(root.path().join("widgets").is_dir());
    }

    #[test]
    fn a_folder_made_by_rsb_types_or_eject_still_gets_its_templates() {
        // `rsb types` first (the guide's editor setup), then the first start.
        let root = TempDir::new("after-types");
        write_types(root.path()).unwrap();
        assert!(!root.path().join("bar.toml").exists());
        let p = prepare(root.path()).unwrap();
        assert!(p.first_run && !p.types_written, "{p:?}");
        assert!(root.path().join("bar.toml").is_file() && root.path().join("style.css").is_file());
        // `rsb eject` first: widgets\ exists, the templates do not.
        let root = TempDir::new("after-eject");
        eject(root.path(), "clock").unwrap();
        assert!(prepare(root.path()).unwrap().first_run);
        assert!(root.path().join("bar.toml").is_file());
        assert!(root.path().join("widgets/clock.luau").is_file(), "the ejected file is untouched");
    }

    #[test]
    fn missing_editor_files_come_back_but_existing_ones_stay() {
        let root = TempDir::new("editor");
        prepare(root.path()).unwrap();
        fs::remove_file(root.path().join(".luaurc")).unwrap();
        fs::write(root.path().join(".vscode/settings.json"), "mine").unwrap();
        let p = prepare(root.path()).unwrap();
        assert!(!p.first_run);
        assert!(root.path().join(".luaurc").is_file());
        assert_eq!(fs::read_to_string(root.path().join(".vscode/settings.json")).unwrap(), "mine");
    }

    #[test]
    fn rsb_types_keeps_user_edited_files() {
        let root = TempDir::new("types");
        fs::create_dir_all(root.path().join(".vscode")).unwrap();
        fs::write(root.path().join(".vscode/settings.json"), "{}").unwrap();
        let wrote = write_types(root.path()).unwrap();
        assert_eq!(wrote, ["types/rsb.d.luau", ".luaurc"]);
        assert_eq!(fs::read_to_string(root.path().join(".vscode/settings.json")).unwrap(), "{}");
        assert!(write_types(root.path()).unwrap().is_empty());
    }

    #[test]
    fn eject_copies_the_widget_and_its_helpers_and_never_overwrites() {
        let root = TempDir::new("eject");
        let out = eject(root.path(), "text").unwrap();
        assert_eq!(out.copied[0], "widgets/text.luau");
        assert!(out.copied.iter().any(|c| c == "widgets/lib/cmdline.luau"), "{out:?}");
        assert_eq!(
            fs::read_to_string(root.path().join("widgets/text.luau")).unwrap(),
            assets::file("widgets/text.luau").unwrap()
        );
        // A second eject refuses and says so; a helper someone else already
        // ejected is kept, not replaced.
        assert!(matches!(eject(root.path(), "text"), Err(EjectError::Exists(p)) if p == "widgets\\text.luau"));
        fs::remove_file(root.path().join("widgets/text.luau")).unwrap();
        fs::write(root.path().join("widgets/lib/cmdline.luau"), "mine").unwrap();
        let again = eject(root.path(), "text").unwrap();
        assert!(again.kept.iter().any(|k| k == "widgets/lib/cmdline.luau"), "{again:?}");
        assert_eq!(fs::read_to_string(root.path().join("widgets/lib/cmdline.luau")).unwrap(), "mine");
    }

    #[test]
    fn eject_names_are_validated_against_the_builtins() {
        let root = TempDir::new("eject-names");
        for bad in ["", "nope", "../clock", "clock.luau", "lib/format", "format", "C:\\x", "clock/../clock"] {
            match eject(root.path(), bad) {
                Err(EjectError::Unknown(_, list)) => assert!(list.iter().any(|n| n == "clock")),
                other => panic!("{bad:?}: {other:?}"),
            }
        }
        assert!(!root.path().join("widgets").exists(), "a refused name writes nothing");
        let msg = eject(root.path(), "x").unwrap_err().to_string();
        assert!(msg.contains("built-in widgets: ") && msg.contains("clock"), "{msg}");
    }

    #[test]
    fn a_preset_is_copied_as_custom_loads_as_it_and_is_never_overwritten() {
        for preset in BUILTIN_PRESETS {
            let root = TempDir::new("eject-preset");
            let done = eject_preset(root.path(), preset).unwrap();
            assert_eq!(done.copied, ["presets/custom.toml", "presets/custom.css"]);
            let toml = assets::preset_toml_in(root.path(), CUSTOM_PRESET).unwrap();
            let about = rsb_core::preset::parse_about(&toml, "presets/custom.toml").unwrap();
            assert_eq!(about.title, "Custom", "{preset}");
            // Picked, it draws as the preset it came from: same bars, no warning.
            std::fs::write(root.path().join("bar.toml"), "preset = \"custom\"\n").unwrap();
            let built = crate::cfgload::build(root.path(), None, "default");
            let (mine, shipped) = (built.config.unwrap(), crate::cfgload::build(root.path(), Some(preset), "default"));
            let look = |c: &rsb_core::config::Config| -> Vec<_> {
                let names = |z: &[rsb_core::config::ZoneItem]| -> Vec<String> {
                    z.iter().map(|i| format!("{:?}", i.widget)).collect()
                };
                c.bars
                    .iter()
                    .map(|b| (b.height, b.floating, names(&b.left), names(&b.center), names(&b.right)))
                    .collect()
            };
            assert_eq!(mine.preset, "custom");
            assert_eq!(look(&mine), look(&shipped.config.unwrap()), "{preset}");
            assert!(built.diagnostics.is_empty(), "{preset}: {:?}", built.diagnostics);
            // A second copy refuses and leaves the first alone.
            std::fs::write(root.path().join("presets/custom.css"), "mine").unwrap();
            assert_eq!(eject_preset(root.path(), "glass"), Err(EjectError::PresetExists));
            assert_eq!(std::fs::read_to_string(root.path().join("presets/custom.css")).unwrap(), "mine");
            // Half of an earlier copy left: still refused, never mixed with a new one.
            std::fs::remove_file(root.path().join("presets/custom.toml")).unwrap();
            assert_eq!(eject_preset(root.path(), "glass"), Err(EjectError::PresetExists));
            assert!(!root.path().join("presets/custom.toml").exists());
        }
        let root = TempDir::new("eject-preset-names");
        for bad in ["", "nope", "Glass", "../glass", "glass.toml", "custom"] {
            assert_eq!(eject_preset(root.path(), bad), Err(EjectError::UnknownPreset(bad.into())), "{bad:?}");
        }
        assert!(!root.path().join("presets").exists(), "a refused name writes nothing");
        assert!(eject_preset(root.path(), "x").unwrap_err().to_string().contains("built-in presets: default"));
    }
}
